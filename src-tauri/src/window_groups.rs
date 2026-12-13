//! Desktop adapter for application-drawn project tabs. Each member retains its WebView and services.
use crate::{
    state::AppState,
    windows::{self, WindowsState},
};
use ide_core::{IdeError, IdeEvent, IdeResult};
use ide_workspace::window_groups::{
    PlannedGroup, SavedGroup, WindowGroup, groups_to_save, merged_restore_plan, restore_plan,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use tauri::{AppHandle, Manager, WebviewWindow};

#[cfg(not(target_os = "macos"))]
mod frames;

type Group = WindowGroup;

fn is_project_window(app: &AppHandle, label: &str) -> bool {
    let state = app.state::<AppState>();
    state.remote_dev.get(label).is_some() || state.project(label).is_ok_and(|p| !p.light)
}

fn is_project_or_opening_window(app: &AppHandle, label: &str) -> bool {
    is_project_window(app, label)
        || app
            .try_state::<WindowsState>()
            .and_then(|s| s.pending(label))
            .is_some_and(|l| l.project.is_some() || l.remote.is_some())
}

pub fn open_in_tab_enabled(app: &AppHandle) -> bool {
    app.try_state::<AppState>().is_some_and(|s| s.global_settings.effective().general.open_project_in == "tab")
}

pub fn in_same_group(app: &AppHandle, a: &str, b: &str) -> bool {
    app.try_state::<WindowsState>().is_some_and(|s| s.groups.lock().in_same_group(a, b))
}

/// Existing project window a new or ungrouped project window should join when
/// `general.openProjectIn == "tab"`.
pub fn merge_anchor(app: &AppHandle, exclude: Option<&str>) -> Option<WebviewWindow> {
    let windows = app.webview_windows();
    let focused = windows
        .values()
        .find(|w| w.is_focused().unwrap_or(false))
        .map(|w| w.label().to_owned())
        .or_else(|| app.try_state::<WindowsState>().and_then(|s| s.last_focused()));
    let preferred = focused.as_deref().map(|label| windows::auxiliary_parent(label).unwrap_or(label));
    let all = windows::project_window_labels(app);
    let anchor = ide_workspace::window_groups::merge_anchor(&all, preferred, exclude, |label| {
        is_project_or_opening_window(app, label)
    })?;
    windows.get(&anchor).cloned()
}

/// Merges `label` into an existing project window's tab group when `general.openProjectIn == "tab"`
/// (for example, a Welcome window that just opened a project). The subject `label` is
/// already open (`is_project_window`), while the chosen anchor may still be opening its launch
/// (`is_project_or_opening_window`) so rapid parallel opens still merge together.
pub fn ensure_merged_into_existing(app: &AppHandle, label: &str) -> IdeResult<bool> {
    if !open_in_tab_enabled(app) || !is_project_window(app, label) {
        return Ok(false);
    }
    let Some(anchor) = merge_anchor(app, Some(label)) else {
        return Ok(false);
    };
    if in_same_group(app, anchor.label(), label) {
        return Ok(false);
    }
    join(app, anchor.label(), label)?;
    Ok(true)
}

/// Merges every open project window into one tab group when `general.openProjectIn` is set to
/// `"tab"`, if at least two project windows are open and not already in a single group.
pub async fn merge_all_if_needed(app: &AppHandle, preferred: Option<&str>) -> IdeResult<()> {
    if !open_in_tab_enabled(app) {
        return Ok(());
    }
    let all = windows::project_window_labels(app);
    let projects: Vec<String> = all.into_iter().filter(|label| is_project_window(app, label)).collect();
    if projects.len() < 2 {
        return Ok(());
    }
    let caller = preferred
        .map(|label| windows::auxiliary_parent(label).unwrap_or(label))
        .filter(|label| projects.iter().any(|p| p == label))
        .map(str::to_owned)
        .or_else(|| merge_anchor(app, None).map(|w| w.label().to_owned()))
        .unwrap_or_else(|| projects[0].clone());
    let Some(windows_state) = app.try_state::<WindowsState>() else {
        return Ok(());
    };
    let already_merged = windows_state
        .groups
        .lock()
        .group(&caller)
        .is_some_and(|group| projects.iter().all(|label| group.members.iter().any(|member| member == label)));
    if already_merged {
        return Ok(());
    }
    merge(app, &caller).await?;
    persist(app).await
}

#[derive(Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WindowTab {
    pub label: String,
    pub name: String,
    pub root: Option<ide_core::IpcPath>,
    pub current: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_host: Option<String>,
}

pub fn current(app: &AppHandle, caller: &str) -> Vec<WindowTab> {
    let state = app.state::<WindowsState>();
    let Some(group) = state.groups.lock().group(caller).cloned() else { return Vec::new() };
    let host = app.state::<AppState>();
    group
        .members
        .iter()
        .filter_map(|label| {
            let window = app.get_webview_window(label)?;
            let (name, root, remote_host) = if let Some(c) = host.remote_dev.get(label) {
                let loc = crate::remote_dev::remote_location(&c.target, &c.root);
                (c.display_name.clone(), Some(PathBuf::from(loc).into()), Some(c.host.clone()))
            } else if let Ok(p) = host.project(label) {
                (ide_host::ops::project::info(&p).display_name, Some(p.root.clone().into()), None)
            } else if let Some(launch) = state.pending(label) {
                if let Some(remote) = launch.remote {
                    let loc = crate::remote_dev::remote_location(&remote.target, &remote.path);
                    let name = remote
                        .path
                        .trim_end_matches('/')
                        .rsplit('/')
                        .next()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| window.title().unwrap_or_default());
                    (name, Some(PathBuf::from(loc).into()), None)
                } else {
                    let name = launch
                        .project
                        .as_ref()
                        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                        .unwrap_or_else(|| window.title().unwrap_or_default());
                    (name, launch.project, None)
                }
            } else {
                (window.title().unwrap_or_default(), None, None)
            };
            Some(WindowTab { label: label.clone(), name, root, current: label == caller, remote_host })
        })
        .collect()
}

pub(crate) fn notify_changed(app: &AppHandle) {
    changed(app);
}

fn changed(app: &AppHandle) {
    app.state::<AppState>().sink.emit(IdeEvent::WindowGroupsChanged);
}

/// macOS, main thread, `label` focused: when AppKit showed its tab without `select` (the Window
/// menu), the group's selection follows, as it is saved and decides which tab a close hides.
#[cfg(target_os = "macos")]
pub fn focused(app: &AppHandle, label: &str) {
    let state = app.state::<WindowsState>();
    if state.quitting() {
        return;
    }
    // Held from reading the members to the update, so a merge cannot change the group in between.
    let mut groups = state.groups.lock();
    let Some(members) = groups.group(label).map(|g| g.members.clone()) else { return };
    let members: Vec<_> = members.iter().filter_map(|m| app.get_webview_window(m)).collect();
    // A late focus of a tab `select` has already left is not the shown one; during a merge or
    // join the native group does not hold every member yet, and `select` still has to anchor it.
    if !app.get_webview_window(label).is_some_and(|w| crate::macos::shown_tab(&w, &members)) {
        return;
    }
    let shown = groups.shown(label);
    drop(groups);
    if shown {
        changed(app);
        app.state::<AppState>().sink.emit(IdeEvent::WindowFullscreenChanged);
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let _ = persist(&app).await;
        });
    }
}

/// A presented group window moved or resized. Native tabs (macOS) share one frame already.
pub fn frame_changed(app: &AppHandle, label: &str) {
    #[cfg(not(target_os = "macos"))]
    frames::frame_changed(app, label);
    #[cfg(target_os = "macos")]
    let _ = (app, label);
}

/// Fullscreen for `window`. On macOS a group is one native tab group, which AppKit takes into a
/// fullscreen Space as a whole.
pub fn toggle_fullscreen(window: &WebviewWindow) -> IdeResult<bool> {
    let err = |e: tauri::Error| IdeError::internal(e.to_string());
    let on = !window.is_fullscreen().map_err(err)?;
    window.set_fullscreen(on).map_err(err)?;
    Ok(on)
}

pub fn select(app: &AppHandle, caller: &str, target: &str) -> IdeResult<()> {
    let to = app.get_webview_window(target).ok_or_else(|| IdeError::not_found("Window closed"))?;
    let state = app.state::<WindowsState>();
    let previous = state.groups.lock().select(caller, target)?;
    #[cfg(target_os = "macos")]
    let result = native_select(app, &previous, &to);
    #[cfg(not(target_os = "macos"))]
    let result = frames::present(app, &previous, target, &to);
    if let Err(error) = &result {
        tracing::debug!(caller, target, error = %error.message, "window group select failed");
    } else {
        tracing::debug!(caller, target, "window group select succeeded");
    }
    if result.is_err() {
        let _ = state.groups.lock().select(caller, &previous.selected);
        #[cfg(target_os = "macos")]
        if let Some(window) = app.get_webview_window(&previous.selected) {
            let _ = native_select(app, &previous, &window);
        }
        #[cfg(not(target_os = "macos"))]
        frames::restore_selection(app, &previous);
    } else if !state.quitting() {
        #[cfg(not(target_os = "macos"))]
        frames::selected(app, target);
    }
    changed(app);
    // A tab shown in a fullscreen group is in full screen too; its title bar asks again.
    app.state::<AppState>().sink.emit(IdeEvent::WindowFullscreenChanged);
    result
}

/// Shows `to` as the selected tab of the group's native tab group.
#[cfg(target_os = "macos")]
fn native_select(app: &AppHandle, group: &Group, to: &WebviewWindow) -> IdeResult<()> {
    let members = group.members.iter().filter_map(|m| app.get_webview_window(m)).collect();
    let anchor = app.get_webview_window(&group.selected).unwrap_or_else(|| to.clone());
    to.unminimize().map_err(|e| IdeError::internal(e.to_string()))?;
    crate::macos::sync_tab_group(members, &anchor, to)
}

/// Waits until `members` can join `anchor`'s native tab group; checked before the model changes, so
/// a refusal leaves the groups as they were.
#[cfg(target_os = "macos")]
fn wait_until_tabbable(app: &AppHandle, members: &[String], anchor: &str) -> IdeResult<()> {
    let Some(anchor) = app.get_webview_window(anchor) else { return Ok(()) };
    let members = members.iter().filter_map(|m| app.get_webview_window(m)).collect();
    crate::macos::wait_until_tabbable(members, &anchor)
}

pub fn join(app: &AppHandle, anchor: &str, new_window: &str) -> IdeResult<()> {
    #[cfg(target_os = "macos")]
    wait_until_tabbable(app, &[new_window.to_owned()], anchor)?;
    let state = app.state::<WindowsState>();
    let rollback = {
        let mut groups = state.groups.lock();
        if app.get_webview_window(anchor).is_none() || app.get_webview_window(new_window).is_none() {
            tracing::debug!(anchor, new_window, "window group join failed: window closed");
            return Err(IdeError::not_found("Window closed"));
        }
        prepare_join(&mut groups, anchor, new_window)?
    };
    let result = select(app, anchor, new_window);
    let rolled_back = result.is_err() && rollback_join(&mut state.groups.lock(), anchor, new_window, &rollback);
    if rolled_back {
        changed(app);
    }
    if let Err(error) = &result {
        tracing::debug!(anchor, new_window, rolled_back, error = %error.message, "window group join failed");
    } else {
        tracing::debug!(anchor, new_window, "window group join succeeded");
    }
    result
}

struct JoinRollback {
    already_in_anchor_group: bool,
    previous_selected: Option<String>,
}

fn prepare_join(
    groups: &mut ide_workspace::window_groups::WindowGroups,
    anchor: &str,
    new_window: &str,
) -> IdeResult<JoinRollback> {
    let previous = groups.group(anchor).cloned();
    let already_in_anchor_group = previous.as_ref().is_some_and(|g| g.members.iter().any(|m| m == new_window));
    let previous_selected = previous.map(|g| g.selected);
    groups.join(anchor, new_window)?;
    Ok(JoinRollback { already_in_anchor_group, previous_selected })
}

fn rollback_join(
    groups: &mut ide_workspace::window_groups::WindowGroups,
    anchor: &str,
    member: &str,
    rollback: &JoinRollback,
) -> bool {
    let mut reverted = false;
    if !rollback.already_in_anchor_group {
        reverted |= groups.detach(member).is_some();
    }
    if let Some(selected) = &rollback.previous_selected
        && groups.group(anchor).is_some_and(|g| g.selected != *selected)
    {
        reverted |= groups.select(anchor, selected).is_ok();
    }
    reverted
}

pub async fn merge(app: &AppHandle, caller: &str) -> IdeResult<()> {
    let all_windows = windows::project_window_labels(app);
    let members =
        ide_workspace::window_groups::merge_candidates(&all_windows, caller, |label| is_project_window(app, label));
    if members.len() < 2 || !members.iter().any(|label| label == caller) {
        return Err(IdeError::invalid("Open at least two project windows to create a window group"));
    }
    // Windows in full screen, or already leaving it (another Merge All, the user): an `entered`
    // left over from a failed entry is neither, so it cannot hold Merge All up.
    #[cfg(target_os = "macos")]
    let leaving: Vec<_> = {
        let windows: Vec<_> = members.iter().filter_map(|label| app.get_webview_window(label)).collect();
        let states = crate::titlebar::fullscreen_states(&windows).map_err(|e| IdeError::internal(e.to_string()))?;
        windows
            .into_iter()
            .zip(states)
            .filter(|(w, (_, leaving))| *leaving || w.is_fullscreen().unwrap_or(false))
            .map(|(w, _)| w)
            .collect()
    };
    // Native fullscreen puts each window in a separate Space; leave it before grouping.
    for label in &members {
        if let Some(window) = app.get_webview_window(label) {
            window.set_fullscreen(false).map_err(|e| IdeError::internal(e.to_string()))?;
        }
    }
    // Leaving full screen animates after `set_fullscreen` returns, and moving tabs into a window
    // still leaving it raises an Objective-C exception that aborts the app.
    #[cfg(target_os = "macos")]
    if !leaving.is_empty() {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while crate::titlebar::fullscreen_states(&leaving)
            .map_err(|e| IdeError::internal(e.to_string()))?
            .iter()
            .any(|(entered, _)| *entered)
        {
            if std::time::Instant::now() >= deadline {
                return Err(IdeError::invalid("Project windows are still leaving full screen"));
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        // Project windows may have opened or closed while waiting.
        let now = windows::project_window_labels(app);
        let now = ide_workspace::window_groups::merge_candidates(&now, caller, |label| is_project_window(app, label));
        if now.iter().collect::<HashSet<_>>() != members.iter().collect::<HashSet<_>>() {
            return Err(IdeError::invalid("Project windows changed while leaving full screen"));
        }
    }
    // If a member is currently grouped with a window outside `members` (e.g. a non-project
    // window), separate it from that native/frame group before merging.
    let state = app.state::<WindowsState>();
    let member_set: HashSet<&str> = members.iter().map(String::as_str).collect();
    let (split_members, leftover_survivors): (Vec<String>, Vec<String>) = {
        let groups = state.groups.lock();
        let mut split = Vec::new();
        let mut survivors = Vec::new();
        for group in groups.groups() {
            let has_in = group.members.iter().any(|m| member_set.contains(m.as_str()));
            let has_out = group.members.iter().any(|m| !member_set.contains(m.as_str()));
            if has_in && has_out {
                for m in &group.members {
                    if member_set.contains(m.as_str()) {
                        split.push(m.clone());
                    }
                }
                if member_set.contains(group.selected.as_str())
                    && let Some(survivor) = group.members.iter().find(|m| !member_set.contains(m.as_str()))
                {
                    survivors.push(survivor.clone());
                }
            }
        }
        (split, survivors)
    };
    #[cfg(target_os = "macos")]
    {
        let _ = &leftover_survivors;
        for label in &split_members {
            if let Some(window) = app.get_webview_window(label) {
                crate::macos::move_tab_to_new_window(&window).map_err(|e| IdeError::internal(e.to_string()))?;
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = &split_members;
        for label in &leftover_survivors {
            if let Some(window) = app.get_webview_window(label) {
                let _ = window.show();
            }
        }
    }
    // Fork: `select` refuses a tab join for `SETTLE` after a window left full screen, later than the
    // wait above ends; wait for it before the model changes, as `join` does, so a refusal leaves no half-merged group.
    #[cfg(target_os = "macos")]
    wait_until_tabbable(app, &members, caller)?;
    state.groups.lock().merge(members, caller)?;
    select(app, caller, caller)
}

#[cfg(target_os = "macos")]
static DEFERRED_DETACH: parking_lot::Mutex<Vec<String>> = parking_lot::Mutex::new(Vec::new());

pub fn detach(app: &AppHandle, caller: &str) -> IdeResult<()> {
    let err = |e: tauri::Error| IdeError::internal(e.to_string());
    let state = app.state::<WindowsState>();
    #[cfg(target_os = "macos")]
    if state.groups.lock().group(caller).is_some()
        && app.get_webview_window(caller).is_some_and(|w| crate::macos::fullscreen_in_background(&w))
    {
        DEFERRED_DETACH.lock().push(caller.to_owned());
        return Ok(());
    }
    let Some(next) = state.groups.lock().detach(caller) else {
        changed(app);
        return Ok(());
    };
    let window = app.get_webview_window(caller);
    // A tab moved out of a fullscreen group stays fullscreen in a Space of its own.
    #[cfg(target_os = "macos")]
    if let Some(window) = &window {
        crate::macos::move_tab_to_new_window(window).map_err(err)?;
    }
    if let Some(next) = app.get_webview_window(&next) {
        #[cfg(target_os = "macos")]
        if state.groups.lock().group(next.label()).is_some() {
            select(app, next.label(), next.label())?;
        }
        #[cfg(not(target_os = "macos"))]
        next.show().map_err(err)?;
    }
    if let Some(window) = window {
        if !window.is_fullscreen().map_err(err)?
            && let Ok(position) = window.outer_position()
        {
            let _ = window.set_position(tauri::PhysicalPosition::new(position.x + 32, position.y + 32));
        }
        windows::focus(&window);
    }
    changed(app);
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn detach_deferred(app: &AppHandle) {
    let labels = std::mem::take(&mut *DEFERRED_DETACH.lock());
    for label in labels {
        let _ = detach(app, &label);
    }
}

pub fn destroyed(app: &AppHandle, caller: &str) {
    let Some(state) = app.try_state::<WindowsState>() else { return };
    let next = state.groups.lock().detach(caller);
    let batch_done_keep = {
        let mut batch = state.tab_closes.lock();
        if let Some(b) = batch.as_mut()
            && b.pending.remove(caller)
            && b.pending.is_empty()
        {
            Some(batch.take().unwrap().keep)
        } else {
            None
        }
    };
    let next_closing = next.as_deref().is_some_and(|label| state.is_closing(label));
    let more_closing = state.has_other_pending_closes(caller);
    if !state.quitting() {
        if let Some(keep) = batch_done_keep {
            if let Some(window) = app.get_webview_window(&keep)
                && !window.is_focused().unwrap_or(false)
            {
                windows::focus(&window);
            }
        } else if !next_closing && let Some(window) = next.as_deref().and_then(|label| app.get_webview_window(label)) {
            windows::focus(&window);
        }
        if !more_closing {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = persist(&app).await;
            });
        }
    }
    if !next_closing || !more_closing {
        changed(app);
    }
}

/// Tabs closing together in a batch (Close Other / Left / Right Tabs), keeping `keep`.
pub struct TabCloses {
    pub(crate) keep: String,
    pub(crate) pending: HashSet<String>,
}

impl TabCloses {
    pub(crate) fn contains(&self, label: &str) -> bool {
        self.pending.contains(label)
    }

    pub(crate) fn has_other(&self, exclude: &str) -> bool {
        self.pending.iter().any(|l| l != exclude)
    }
}

/// Closes `labels` in parallel without flipping tabs; any tab that needs a confirmation prompt
/// acquires the prompt turn and raises itself, and `keep` stays selected when the batch finishes.
pub fn close_tabs(app: &AppHandle, caller: &str, keep: &str, labels: Vec<String>) -> IdeResult<()> {
    let state = app.state::<WindowsState>();
    let members = state
        .groups
        .lock()
        .group(caller)
        .map(|g| g.members.clone())
        .ok_or_else(|| IdeError::not_found("This window is not grouped"))?;
    if !members.iter().any(|m| m == keep) {
        return Err(IdeError::invalid("The window is not in this group"));
    }
    let targets: Vec<String> = members.into_iter().filter(|m| m != keep && labels.contains(m)).collect();
    if targets.is_empty() {
        return Ok(());
    }
    let pending: HashSet<String> = targets.iter().cloned().collect();
    *state.tab_closes.lock() = Some(TabCloses { keep: keep.to_owned(), pending });
    // Pre-register every target before invoking `close()` so early responders see the full cohort.
    for label in &targets {
        state.close_requested(label);
    }
    let mut any_sent = false;
    for label in targets {
        if let Some(window) = app.get_webview_window(&label)
            && window.close().is_ok()
        {
            any_sent = true;
            continue;
        }
        if let Some(b) = state.tab_closes.lock().as_mut() {
            b.pending.remove(&label);
        }
        state.close_settled(&label);
    }
    if !any_sent {
        *state.tab_closes.lock() = None;
        if let Some(window) = app.get_webview_window(keep) {
            windows::focus(&window);
        }
    }
    Ok(())
}

/// The closing tab stayed open (either its prompt was cancelled or it returned to Welcome).
pub fn cancel_close(app: &AppHandle, caller: &str) {
    let state = app.state::<WindowsState>();
    let cancelled_batch = {
        let mut batch = state.tab_closes.lock();
        if batch.as_ref().is_some_and(|b| b.pending.contains(caller)) { batch.take() } else { None }
    };
    if let Some(batch) = cancelled_batch {
        // A vetoed Close Other/Left/Right Tabs leaves the remaining tabs open too.
        state.abort_batch(batch.pending.into_iter().filter(|l| l != caller));
        state.close_settled(caller);
        return;
    }
    state.close_settled(caller);
    if !state.has_other_pending_closes(caller) && !state.quitting() {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let _ = persist(&app).await;
        });
    }
}

/// Waits for the caller's interactive prompt turn in a parallel batch close and brings it forward.
/// Returns `false` if the batch was cancelled while waiting (the caller should stay open quietly).
pub async fn begin_prompt(app: &AppHandle, window: &WebviewWindow) -> bool {
    let label = window.label();
    let state = app.state::<WindowsState>();
    loop {
        let notified = state.close_notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        match state.try_acquire_prompt(label) {
            Ok(true) => {
                windows::focus(window);
                return true;
            }
            Ok(false) => {
                notified.await;
            }
            Err(()) => {
                state.take_aborted(label);
                return false;
            }
        }
    }
}

pub fn end_prompt(app: &AppHandle, caller: &str) {
    app.state::<WindowsState>().release_prompt(caller);
}

/// Coordinates the final hide/destroy step across windows closing together.
/// Returns `false` if the batch was cancelled while waiting (the caller must stay open).
pub async fn ready_to_close(app: &AppHandle, window: &WebviewWindow) -> bool {
    let label = window.label();
    let state = app.state::<WindowsState>();
    if !state.mark_ready(label) {
        return false;
    }

    const BARRIER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
    const POLL_STEP: std::time::Duration = std::time::Duration::from_millis(250);
    let mut waited_idle = std::time::Duration::ZERO;
    let mut last_tick = std::time::Instant::now();

    loop {
        let notified = state.close_notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        if state.take_aborted(label) {
            return false;
        }

        let (cohort, keep_label) = close_cohort(app, &state, label);
        let any_undecided =
            cohort.iter().any(|peer| peer != label && app.get_webview_window(peer).is_some() && !state.is_ready(peer));

        if !any_undecided {
            finish_cohort_visuals(app, &state, label, &cohort, keep_label.as_deref());
            state.close_notify.notify_waiters();
            return true;
        }

        match tokio::time::timeout(POLL_STEP, notified).await {
            Ok(()) => {
                waited_idle = std::time::Duration::ZERO;
                last_tick = std::time::Instant::now();
            }
            Err(_) => {
                // Never time out while another tab is waiting on the user's answer to a dialog.
                if state.has_prompt_holder() {
                    waited_idle = std::time::Duration::ZERO;
                } else {
                    waited_idle += last_tick.elapsed();
                    if waited_idle >= BARRIER_TIMEOUT {
                        let single = vec![label.to_owned()];
                        if !state.claim_hide(&single).is_empty() && state.groups.lock().group(label).is_none() {
                            windows::hide_windows(vec![window.clone()]);
                        }
                        return true;
                    }
                }
                last_tick = std::time::Instant::now();
            }
        }
    }
}

fn close_cohort(app: &AppHandle, state: &WindowsState, label: &str) -> (Vec<String>, Option<String>) {
    if state.quitting() {
        let pending = state.pending_closes();
        let mut cohort: Vec<String> = windows::project_window_labels(app)
            .into_iter()
            .filter(|l| l == label || pending.iter().any(|p| p == l))
            .collect();
        if !cohort.iter().any(|l| l == label) {
            cohort.push(label.to_owned());
        }
        return (cohort, None);
    }
    if let Some((keep, pending)) = state
        .tab_closes
        .lock()
        .as_ref()
        .filter(|b| b.pending.contains(label))
        .map(|b| (b.keep.clone(), b.pending.iter().cloned().collect::<Vec<_>>()))
    {
        return (pending, Some(keep));
    }
    let pending = state.pending_closes();
    let group_members = state.groups.lock().group(label).map(|g| g.members.clone());
    if let Some(members) = group_members {
        let mut cohort: Vec<String> =
            members.into_iter().filter(|m| m == label || pending.iter().any(|p| p == m)).collect();
        if !cohort.iter().any(|l| l == label) {
            cohort.push(label.to_owned());
        }
        return (cohort, None);
    }
    (vec![label.to_owned()], None)
}

/// Applies the visual transition once every peer in `cohort` is ready to close:
/// - Whole closing window or whole closing tab group (or quit): hide all of them in a single frame.
/// - Partial tab group close (Close Other Tabs, single tab close, or keeper returning to Welcome):
///   ensure a surviving tab is selected so the closing tabs tear down invisibly behind it.
fn finish_cohort_visuals(
    app: &AppHandle,
    state: &WindowsState,
    label: &str,
    cohort: &[String],
    keep_label: Option<&str>,
) {
    if state.quitting() {
        let to_hide = state.claim_hide(cohort);
        let windows: Vec<_> = to_hide.into_iter().filter_map(|l| app.get_webview_window(&l)).collect();
        windows::hide_windows(windows);
        return;
    }
    let group_snapshot = state.groups.lock().group(label).cloned();
    if let Some(group) = group_snapshot {
        let cohort_set: HashSet<&str> = cohort.iter().map(String::as_str).collect();
        let all_closing = group.members.iter().all(|m| cohort_set.contains(m.as_str()));
        if all_closing {
            let to_hide = state.claim_hide(&group.members);
            let windows: Vec<_> = to_hide.into_iter().filter_map(|l| app.get_webview_window(&l)).collect();
            windows::hide_windows(windows);
        } else {
            let survivor = keep_label
                .filter(|k| !cohort_set.contains(*k))
                .map(str::to_owned)
                .or_else(|| group.members.iter().find(|m| !cohort_set.contains(m.as_str())).cloned());
            // Only switch tabs if the currently visible tab is one of the closing ones.
            if cohort_set.contains(group.selected.as_str())
                && let Some(survivor) = survivor
                && !state.claim_hide(cohort).is_empty()
                && let Some(window) = app.get_webview_window(&survivor)
            {
                windows::focus(&window);
            }
        }
    } else {
        let to_hide = state.claim_hide(cohort);
        let windows: Vec<_> = to_hide.into_iter().filter_map(|l| app.get_webview_window(&l)).collect();
        windows::hide_windows(windows);
    }
}

/// macOS, main thread, before a quit closes any window: records `main`'s fullscreen state and the
/// window groups (once quitting, `persist` writes nothing).
#[cfg(target_os = "macos")]
pub fn save_before_quit(app: &AppHandle) {
    windows::save_main_fullscreen(app);
    if let Err(e) = tauri::async_runtime::block_on(persist(app)) {
        tracing::warn!("cannot save window groups: {}", e.message);
    }
}

/// Makes `members` one group, in that order, showing `selected`. `caller` anchors it: on macOS
/// the others join its native tab group, keeping its frame and fullscreen Space.
fn group_windows(app: &AppHandle, members: Vec<String>, caller: &str, selected: &str) -> IdeResult<()> {
    let members = open_members(members, caller, selected, |label| app.get_webview_window(label).is_some())?;
    // Elsewhere fullscreen puts each window in a separate Space; leave it before grouping.
    #[cfg(not(target_os = "macos"))]
    for label in &members {
        if let Some(window) = app.get_webview_window(label) {
            window.set_fullscreen(false).map_err(|e| IdeError::internal(e.to_string()))?;
        }
    }
    app.state::<WindowsState>().groups.lock().merge(members, caller)?;
    select(app, caller, selected)
}

/// `members` still open. A window reopened for a group can close while the restore waits on a
/// fullscreen transition; its label must not enter the model, where the next window given that
/// label would count as a member.
fn open_members(
    members: Vec<String>,
    caller: &str,
    selected: &str,
    open: impl Fn(&str) -> bool,
) -> IdeResult<Vec<String>> {
    let members: Vec<String> = members.into_iter().filter(|label| open(label)).collect();
    if members.len() < 2 || !members.iter().any(|m| m == caller) || !members.iter().any(|m| m == selected) {
        return Err(IdeError::not_found("A window of the group has closed"));
    }
    Ok(members)
}

const SAVED_GROUPS: &str = "window-groups.json";

fn read_saved(path: &Path) -> IdeResult<Vec<SavedGroup>> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| IdeError::invalid(e.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

/// The grouped windows in a fullscreen Space, by label. Read before taking the save lock: on macOS
/// this asks the main thread, which `save_before_quit` blocks while it saves.
fn fullscreen_members(app: &AppHandle, groups: &[WindowGroup]) -> HashSet<String> {
    let windows: Vec<_> =
        groups.iter().flat_map(|g| &g.members).filter_map(|label| app.get_webview_window(label)).collect();
    #[cfg(target_os = "macos")]
    let fullscreen = crate::macos::in_fullscreen_any_thread(windows.clone());
    #[cfg(not(target_os = "macos"))]
    let fullscreen: Vec<_> = windows.iter().map(|w| w.is_fullscreen().unwrap_or(false)).collect();
    windows.iter().zip(fullscreen).filter(|(_, on)| *on).map(|(w, _)| w.label().to_owned()).collect()
}

pub async fn persist(app: &AppHandle) -> IdeResult<()> {
    let state = app.state::<WindowsState>();
    let open = state.groups.lock().groups().to_vec();
    let fullscreen = fullscreen_members(app, &open);
    let _write = state.groups_persist.lock().await;
    if state.quitting() {
        return Ok(());
    }
    let groups = state.groups.lock().groups().to_vec();
    let host = app.state::<AppState>();
    let restored = state.groups_restore_done.load(Ordering::SeqCst)
        || !host.global_settings.effective().general.reopen_last_project;
    // Only a project that opened: one declined at its trust prompt stays launched but is not reopened.
    let opened: Vec<_> = windows::project_window_labels(app)
        .into_iter()
        .filter_map(|label| windows::window_project_path(app, &label).map(|project| (label, project)))
        .collect();
    // A restored member may still be opening its project, or have failed to: saved as launched.
    let current = snapshot(
        &groups,
        &opened,
        restored,
        |label| {
            // A remote window keeps its remote location; one still connecting, the one it launched with.
            let connecting = || {
                let remote = state.pending(label)?.remote?;
                Some(PathBuf::from(crate::remote_dev::remote_location(&remote.target, &remote.path)))
            };
            state.saved_project(label, windows::window_project_path(app, label).or_else(connecting))
        },
        &fullscreen,
    );
    let unrestored = state.groups_unrestored.lock().clone();
    let open_count = current.len();
    let path = host.config_dir.join(SAVED_GROUPS);
    let written = tauri::async_runtime::spawn_blocking(move || {
        let not_reopened = if restored {
            unrestored
        } else {
            match read_saved(&path) {
                // Plus the groups the restore running now failed to reopen so far.
                Ok(mut saved) => {
                    // An earlier save of this restore may have written them already.
                    let new: Vec<_> = unrestored.into_iter().filter(|g| !saved.contains(g)).collect();
                    saved.extend(new);
                    saved
                }
                // Saving now would drop the groups that could not be read.
                Err(e) => {
                    tracing::warn!("cannot read saved window groups: {}", e.message);
                    return Ok(None);
                }
            }
        };
        let groups = groups_to_save(current, not_reopened);
        let bytes = serde_json::to_vec(&groups).map_err(|e| IdeError::internal(e.to_string()))?;
        ide_vfs::write_atomic(&path, &bytes).map(|_| Some(groups))
    })
    .await
    .map_err(|e| IdeError::internal(e.to_string()))??;
    // Only the failed groups just kept stay: one whose project was opened in a group since is gone.
    if restored && let Some(mut written) = written {
        *state.groups_unrestored.lock() = written.split_off(open_count);
    }
    Ok(())
}

/// The open groups as saved, then, once the saved groups were `restored`, each `opened` window
/// (label, the project it holds) outside a group as a group of one. Before, `main` may hold a
/// project of a saved group not reopened yet: saving it alone would replace that group.
/// `resolve`: the project a member window holds or was launched with.
fn snapshot(
    groups: &[WindowGroup],
    opened: &[(String, PathBuf)],
    restored: bool,
    resolve: impl Fn(&str) -> Option<PathBuf>,
    fullscreen: &HashSet<String>,
) -> Vec<SavedGroup> {
    groups
        .iter()
        .filter_map(|group| {
            // Left out: a member holding no project and not launched with one.
            let kept: Vec<_> =
                group.members.iter().enumerate().filter_map(|(i, label)| Some((i, resolve(label)?))).collect();
            // One left reopens as a plain window, as when tabs leave a group.
            if kept.is_empty() {
                return None;
            }
            // A dropped shown tab passes to the next one, else the last, as `WindowGroups::detach`.
            let shown = group.members.iter().position(|l| l == &group.selected).unwrap_or(0);
            let selected = kept.iter().position(|(i, _)| *i >= shown).unwrap_or(kept.len() - 1);
            Some(SavedGroup {
                selected,
                // Every tab shares the group's Space, the dropped ones too.
                fullscreen: group.members.iter().any(|l| fullscreen.contains(l)),
                projects: kept.into_iter().map(|(_, project)| project).collect(),
            })
        })
        .chain(
            opened
                .iter()
                .filter(|(label, _)| restored && !groups.iter().any(|g| g.members.contains(label)))
                .map(|(_, project)| SavedGroup { projects: vec![project.clone()], selected: 0, fullscreen: false }),
        )
        .collect()
}

/// Reopens every saved window group once `main` knows its startup project: the group holding that
/// project around `main`, every other one in new windows. Also when `main` stays on welcome, as
/// IntelliJ reopens every project open at exit; later projects opened in `main` restore nothing.
pub async fn restore(app: &AppHandle, caller: &str) -> IdeResult<()> {
    if caller != "main" {
        return Ok(());
    }
    let state = app.state::<WindowsState>();
    let host = app.state::<AppState>();
    let project = host.project(caller).ok().filter(|p| !p.light);
    let reopen = match &project {
        Some(project) => project.settings.effective().general.reopen_last_project,
        None => host.global_settings.effective().general.reopen_last_project,
    };
    if restore_gate(&state, reopen) != RestoreGate::Restore {
        return Ok(());
    }
    // A remote `main` holds its remote location (`wsl://…`), the form `persist` saved it in.
    let root = windows::window_project_path(app, caller);
    // Unreadable saved groups: not done, so saving leaves them on disk.
    let failed = restore_groups(app, caller, root.as_deref()).await?;
    *state.groups_unrestored.lock() = failed;
    state.groups_restore_done.store(true, Ordering::SeqCst);
    // Saves made while reopening kept the groups not reopened yet; now the open ones are complete.
    if let Err(e) = persist(app).await {
        tracing::warn!("cannot save window groups: {}", e.message);
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum RestoreGate {
    /// The saved groups are reopened now.
    Restore,
    /// Reopening is off for this launch: saving may overwrite the saved groups.
    Off,
    /// An earlier call already decided.
    Decided,
}

/// Only `main`'s first call per launch decides, the setting as it is then included: `main` calls
/// again whenever its project changes.
fn restore_gate(state: &WindowsState, reopen: bool) -> RestoreGate {
    if state.groups_restored.swap(true, Ordering::SeqCst) {
        return RestoreGate::Decided;
    }
    if !reopen {
        state.groups_restore_done.store(true, Ordering::SeqCst);
        return RestoreGate::Off;
    }
    RestoreGate::Restore
}

/// Returns the groups that failed to reopen.
async fn restore_groups(app: &AppHandle, caller: &str, root: Option<&Path>) -> IdeResult<Vec<SavedGroup>> {
    let path = app.state::<AppState>().config_dir.join(SAVED_GROUPS);
    let saved = tauri::async_runtime::spawn_blocking(move || read_saved(&path))
        .await
        .map_err(|e| IdeError::internal(e.to_string()))??;
    let root = root.map(|root| saved_form(&saved, root));
    // A remote location reopens as a remote launch; a missing local folder is left out.
    let plan = restore_plan(&saved, root, |path| windows::saved_project_launch(path).is_some());
    if plan.is_empty() {
        return Ok(Vec::new());
    }
    // `general.openProjectIn == "tab"`: one group, as upstream's `plan_restore` merges them. Each
    // window would otherwise join `main`'s group as it loads, taking the shown tab out of its own.
    // Read once: the restore can wait on fullscreen transitions while the setting changes.
    let tab = open_in_tab_enabled(app);
    let merged = |plan, fullscreen| if tab { merged_restore_plan(plan, root, fullscreen) } else { plan };
    // `create_main_window` may have just started this window's fullscreen animation; tabs moved
    // into a window during one are lost.
    let (plan, main_fullscreen) = match app.get_webview_window(caller) {
        Some(window) => {
            wait_fullscreen_transition(app, &window).await;
            // `main`'s group takes its saved fullscreen state (`SavedGroup::fullscreen`), not the
            // one `main` reopened in (`main-window-fullscreen.json`): leave it before tabs move in.
            #[cfg(target_os = "macos")]
            let (now, kept) = (in_fullscreen(app, &window), true);
            #[cfg(not(target_os = "macos"))]
            let (now, kept) = (window.is_fullscreen().unwrap_or(false), false);
            let (plan, leave, main_fullscreen) = fullscreen_plan(plan, now, kept, merged);
            if leave {
                if let Err(e) = window.set_fullscreen(false) {
                    tracing::warn!("cannot reopen a window group out of full screen: {e}");
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                wait_fullscreen_transition(app, &window).await;
            }
            (plan, main_fullscreen)
        }
        None => (merged(plan, false), false),
    };
    // Every group is merged before any enters fullscreen, so no tab moves during a transition.
    let (mut fullscreen, mut failed) = (Vec::new(), Vec::new());
    for group in &plan {
        match restore_group(app, caller, root, group, tab, &mut failed).await {
            Ok(Some(selected)) if group.fullscreen_change(main_fullscreen) == Some(true) => fullscreen.push(selected),
            Ok(_) => {}
            Err(e) => {
                tracing::warn!("cannot reopen a window group: {}", e.message);
                failed.push(SavedGroup {
                    projects: group.projects.clone(),
                    selected: group.selected,
                    fullscreen: group.fullscreen,
                });
            }
        }
    }
    // A quit while the groups enter fullscreen saves the ones that failed too (`persist`).
    *app.state::<WindowsState>().groups_unrestored.lock() = failed.clone();
    for label in fullscreen {
        let Some(window) = app.get_webview_window(&label) else { continue };
        wait_fullscreen_transition(app, &window).await;
        if let Err(e) = window.set_fullscreen(true) {
            tracing::warn!("cannot reopen a window group in full screen: {e}");
            continue;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        wait_fullscreen_transition(app, &window).await;
    }
    Ok(failed)
}

/// `root` as `saved` holds it: a WSL share and the `wsl://` location of that folder are one project.
fn saved_form<'a>(saved: &'a [SavedGroup], root: &'a Path) -> &'a Path {
    saved.iter().flat_map(|g| &g.projects).find(|p| windows::same_saved_project(p, root)).map_or(root, PathBuf::as_path)
}

/// Opens `group`'s projects (`root` in `caller`) and tabs them together; returns the shown tab.
/// `skip_failed`: see [`open_each`]; the projects left out go to `failed`.
async fn restore_group(
    app: &AppHandle,
    caller: &str,
    root: Option<&Path>,
    group: &PlannedGroup,
    skip_failed: bool,
    failed: &mut Vec<SavedGroup>,
) -> IdeResult<Option<String>> {
    let (labels, group, left_out) = open_each(group, skip_failed, |path| {
        if group.main && root.is_some_and(|root| windows::same_saved_project(path, root)) {
            return Ok(caller.to_owned());
        }
        Ok(windows::reopen_saved_window(app, path)?
            .ok_or_else(|| IdeError::not_found(format!("{} no longer exists", path.display())))?
            .label()
            .to_owned())
    })?;
    failed.extend(left_out);
    // Saved from now on, though projects of this group open meanwhile (`persist`).
    *app.state::<WindowsState>().groups_unrestored.lock() = failed.clone();
    if !group.grouped() {
        return Ok(None);
    }
    let anchor = if group.main { caller.to_owned() } else { labels[0].clone() };
    let selected = labels[group.selected].clone();
    // macOS refuses to tab windows mid fullscreen transition. `main` can still be entering the
    // fullscreen it reopened in (slower than usual at a busy launch, #212), or start only now.
    wait_transitions(app, &labels).await;
    // A member shown straight from the desktop into the anchor's fullscreen Space keeps its windowed
    // frame there (#821); a tab switched to inside the group fills the Space. So show the anchor first.
    let shown = if app.get_webview_window(&anchor).is_some_and(|w| in_fullscreen(app, &w)) {
        anchor.clone()
    } else {
        selected.clone()
    };
    if let Err(e) = group_windows(app, labels.clone(), &anchor, &shown) {
        if !any_in_transition(app, &labels) {
            return Err(e);
        }
        wait_transitions(app, &labels).await;
        group_windows(app, labels, &anchor, &shown)?;
    }
    if shown != selected
        && let Err(e) = select(app, &anchor, &selected)
    {
        tracing::warn!("cannot show the saved tab of a reopened window group: {}", e.message);
    }
    Ok(Some(selected))
}

/// Opens each of `group`'s projects with `open`; returns their windows and `group` as opened.
/// `skip_failed` (`openProjectIn == "tab"`, every saved group reopened as one): a project that
/// fails is left out, the rest still open, and it is returned as a group of one so the next start
/// retries it. Otherwise the first failure fails the group, which stays saved as it was.
fn open_each(
    group: &PlannedGroup,
    skip_failed: bool,
    mut open: impl FnMut(&Path) -> IdeResult<String>,
) -> IdeResult<(Vec<String>, PlannedGroup, Vec<SavedGroup>)> {
    let (mut labels, mut kept, mut failed) = (Vec::new(), Vec::new(), Vec::new());
    for (i, path) in group.projects.iter().enumerate() {
        match open(path) {
            Ok(label) => {
                labels.push(label);
                kept.push(i);
            }
            Err(e) if skip_failed => {
                tracing::warn!("cannot reopen {} in the window group: {}", path.display(), e.message);
                failed.push(SavedGroup { projects: vec![path.clone()], selected: 0, fullscreen: false });
            }
            Err(e) => return Err(e),
        }
    }
    // A dropped shown tab passes to the next one, else the last, as in `snapshot`.
    let selected = kept.iter().position(|i| *i >= group.selected).unwrap_or(kept.len().saturating_sub(1));
    let projects = kept.iter().map(|i| group.projects[*i].clone()).collect();
    Ok((labels, PlannedGroup { projects, selected, ..group.clone() }, failed))
}

/// The plan, whether `main` leaves fullscreen before tabs move in, and whether its group is in
/// fullscreen once grouped. `now`: `main` is in fullscreen; `kept`: grouping keeps it there
/// (macOS; elsewhere `group_windows` leaves it, and the group enters it again after).
fn fullscreen_plan(
    plan: Vec<PlannedGroup>,
    now: bool,
    kept: bool,
    merged: impl FnOnce(Vec<PlannedGroup>, bool) -> Vec<PlannedGroup>,
) -> (Vec<PlannedGroup>, bool, bool) {
    // `main` saved on its own keeps the fullscreen it reopened in, which grouping may leave.
    let plan = merged(plan, now);
    let fullscreen = now && kept;
    let leave = plan.iter().any(|g| g.main && g.grouped() && g.fullscreen_change(fullscreen) == Some(false));
    (plan, leave, fullscreen && !leave)
}

async fn wait_transitions(app: &AppHandle, labels: &[String]) {
    for label in labels {
        if let Some(window) = app.get_webview_window(label) {
            wait_fullscreen_transition(app, &window).await;
        }
    }
}

fn any_in_transition(_app: &AppHandle, _labels: &[String]) -> bool {
    #[cfg(target_os = "macos")]
    return _labels
        .iter()
        .filter_map(|label| _app.get_webview_window(label))
        .any(|window| crate::macos::fullscreen_transition(&window));
    #[cfg(not(target_os = "macos"))]
    false
}

/// Whether `window`'s group is in fullscreen once grouped. Elsewhere than on macOS grouping leaves
/// fullscreen (`group_windows`).
fn in_fullscreen(_app: &AppHandle, _window: &tauri::WebviewWindow) -> bool {
    #[cfg(target_os = "macos")]
    return crate::macos::in_fullscreen_any_thread(vec![_window.clone()]).first().copied().unwrap_or(false);
    #[cfg(not(target_os = "macos"))]
    false
}

/// Waits for `window` to finish entering or leaving fullscreen: until the transition settles, or
/// is taken as stuck.
async fn wait_fullscreen_transition(_app: &AppHandle, _window: &tauri::WebviewWindow) {
    #[cfg(target_os = "macos")]
    for _ in 0..crate::macos::TRANSITION_WAIT.as_millis() / 100 {
        if !crate::macos::fullscreen_transition(_window) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_root_takes_the_saved_form_of_its_project() {
        let saved = [SavedGroup {
            projects: vec![PathBuf::from("/alpha"), PathBuf::from("wsl://Ubuntu/home/me/app")],
            selected: 0,
            fullscreen: false,
        }];
        assert_eq!(saved_form(&saved, Path::new("wsl://Ubuntu/home/me/app/")), Path::new("wsl://Ubuntu/home/me/app"));
        assert_eq!(saved_form(&saved, Path::new("/alpha")), Path::new("/alpha"));
        assert_eq!(saved_form(&saved, Path::new("/other")), Path::new("/other"));
    }

    #[test]
    fn grouping_leaves_out_windows_closed_meanwhile() {
        let labels = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let open = |closed: &'static [&'static str]| move |label: &str| !closed.contains(&label);
        assert_eq!(open_members(labels(&["a", "b", "c"]), "a", "c", open(&["b"])).unwrap(), labels(&["a", "c"]));
        assert!(open_members(labels(&["a", "b"]), "a", "a", open(&["b"])).is_err());
        assert!(open_members(labels(&["a", "b", "c"]), "a", "b", open(&["b"])).is_err());
        assert!(open_members(labels(&["a", "b", "c"]), "a", "b", open(&["a"])).is_err());
    }

    #[test]
    fn restore_gate_decides_once_per_launch() {
        let state = WindowsState::default();
        assert_eq!(restore_gate(&state, true), RestoreGate::Restore);
        assert_eq!(restore_gate(&state, true), RestoreGate::Decided);
    }

    // Turning the setting on later and opening a project in `main` must not pop every old group
    // up mid-session.
    #[test]
    fn restore_gate_off_at_startup_stays_off() {
        let state = WindowsState::default();
        assert_eq!(restore_gate(&state, false), RestoreGate::Off);
        assert!(state.groups_restore_done.load(Ordering::SeqCst));
        assert_eq!(restore_gate(&state, true), RestoreGate::Decided);
        assert_eq!(restore_gate(&state, false), RestoreGate::Decided);
    }

    fn group(members: &[&str], selected: &str) -> WindowGroup {
        WindowGroup { members: members.iter().map(|m| (*m).to_owned()).collect(), selected: selected.to_owned() }
    }

    fn saved(projects: &[&str], selected: usize, fullscreen: bool) -> SavedGroup {
        SavedGroup { projects: projects.iter().map(PathBuf::from).collect(), selected, fullscreen }
    }

    /// Member `x` holds project `/x`, except those in `failed`.
    fn resolver(failed: &[&str]) -> impl Fn(&str) -> Option<PathBuf> {
        let failed: Vec<String> = failed.iter().map(|f| (*f).to_owned()).collect();
        move |label| (!failed.iter().any(|f| f == label)).then(|| PathBuf::from(format!("/{label}")))
    }

    fn set(labels: &[&str]) -> HashSet<String> {
        labels.iter().map(|l| (*l).to_owned()).collect()
    }

    // A member holding no project and launched with none (a welcome window joined through the
    // system tab bar) leaves its group in the saved state; the rest is still saved, fullscreen
    // included.
    #[test]
    fn snapshot_drops_a_member_that_holds_no_project() {
        let groups = [group(&["a", "b", "c"], "a"), group(&["d", "e"], "e"), group(&["f", "g"], "f")];
        let current = snapshot(&groups, &[], true, resolver(&["b", "f"]), &set(&["a", "d"]));
        // `f`'s group keeps one project: reopened as a plain window, not a group.
        assert_eq!(current, [saved(&["/a", "/c"], 0, true), saved(&["/d", "/e"], 1, true), saved(&["/g"], 0, false)]);
    }

    // The shown tab failed: the one after it is shown, as when a tab leaves the group.
    #[test]
    fn snapshot_moves_the_selection_off_a_dropped_member() {
        let groups = [group(&["a", "b", "c"], "b"), group(&["d", "e", "f"], "f")];
        let current = snapshot(&groups, &[], true, resolver(&["b", "f"]), &set(&[]));
        assert_eq!(current, [saved(&["/a", "/c"], 1, false), saved(&["/d", "/e"], 1, false)]);
    }

    // A member still opening its project (launch pending or taken) stays in its group.
    #[test]
    fn snapshot_keeps_a_member_still_opening_its_project() {
        let groups = [group(&["a", "b"], "b")];
        let opening = |label: &str| Some(PathBuf::from(format!("/{label}")));
        assert_eq!(snapshot(&groups, &[], true, opening, &set(&["b"])), [saved(&["/a", "/b"], 1, true)]);
    }

    // A restored member whose project failed to open (or whose trust prompt was cancelled) keeps
    // the project it was launched with: its group is still saved, so the healthy member reopens
    // with it next launch and the failed one is retried (a missing folder is skipped then).
    #[test]
    fn snapshot_keeps_a_member_whose_launch_did_not_open() {
        let st = WindowsState::default();
        for label in ["a", "b"] {
            let launch =
                windows::Launch { project: Some(PathBuf::from(format!("/{label}")).into()), ..Default::default() };
            st.set_launch(label, launch);
            st.take_launch(label);
            st.launch_settled(label, label == "a");
        }
        let held = |label: &str| (label == "a").then(|| PathBuf::from("/a"));
        let current = snapshot(&[group(&["a", "b"], "b")], &[], true, |l| st.saved_project(l, held(l)), &set(&["a"]));
        assert_eq!(current, [saved(&["/a", "/b"], 1, true)]);
    }

    // A project window outside any group is saved as a group of one, so it reopens as a plain
    // window (#170); a grouped one is saved once.
    #[test]
    fn snapshot_keeps_project_windows_outside_a_group() {
        let groups = [group(&["a", "b"], "b")];
        let opened = ["main", "a", "b", "c"].map(|l| (l.to_owned(), PathBuf::from(format!("/{l}"))));
        let current = snapshot(&groups, &opened, true, resolver(&[]), &set(&["c"]));
        assert_eq!(current, [saved(&["/a", "/b"], 1, false), saved(&["/main"], 0, false), saved(&["/c"], 0, false)]);
    }

    // At launch `main` reopens a project of a saved group before the restore runs: saving `main`
    // alone then must not replace that group.
    #[test]
    fn snapshot_before_restore_keeps_the_saved_group_holding_main() {
        let opened = [("main".to_owned(), PathBuf::from("/x"))];
        let current = snapshot(&[], &opened, false, resolver(&[]), &set(&[]));
        let on_disk = vec![saved(&["/x", "/y"], 1, false)];
        assert_eq!(groups_to_save(current, on_disk), [saved(&["/x", "/y"], 1, false)]);
    }

    fn planned(projects: &[&str], selected: usize, main: bool) -> PlannedGroup {
        PlannedGroup { projects: projects.iter().map(PathBuf::from).collect(), selected, fullscreen: false, main }
    }

    // Tab mode reopens every saved group as one: a project that fails to open leaves the others
    // opening, and stays saved on its own for the next start, though `main`'s project is open.
    #[test]
    fn tab_mode_restore_opens_the_projects_after_one_that_fails() {
        let group = planned(&["/main", "/b", "/c", "/d"], 1, true);
        let open = |path: &Path| match path.to_str() {
            Some("/b") => Err(IdeError::not_found("gone")),
            Some(path) => Ok(path.trim_start_matches('/').to_owned()),
            None => unreachable!(),
        };
        let (labels, opened, failed) = open_each(&group, true, open).unwrap();
        assert_eq!(labels, ["main", "c", "d"]);
        // The failed shown tab passes to the next one, as in `snapshot`.
        assert_eq!(opened, planned(&["/main", "/c", "/d"], 1, true));
        assert_eq!(failed, [saved(&["/b"], 0, false)]);
        let current = vec![saved(&["/main", "/c", "/d"], 1, false)];
        assert_eq!(groups_to_save(current.clone(), failed), [current[0].clone(), saved(&["/b"], 0, false)]);
        // Without `main` (Welcome), the group anchors on the first project that opened.
        let (labels, opened, _) = open_each(&planned(&["/b", "/c"], 0, false), true, open).unwrap();
        assert_eq!((labels, opened), (vec!["c".to_owned()], planned(&["/c"], 0, false)));
        // Other modes keep restoring each saved group whole.
        assert!(open_each(&group, false, open).is_err());
    }

    // Windows and Linux: `main` reopened in fullscreen, saved on its own, takes the other saved
    // groups in as tabs; grouping leaves fullscreen there, so the group enters it again.
    #[test]
    fn a_fullscreen_main_saved_alone_keeps_fullscreen_where_grouping_leaves_it() {
        let plan = vec![planned(&["/main"], 0, true), planned(&["/b", "/c"], 0, false)];
        let merged = |plan, fullscreen| merged_restore_plan(plan, Some(Path::new("/main")), fullscreen);
        let (plan, leave, after) = fullscreen_plan(plan.clone(), true, false, merged);
        assert!(!leave);
        assert_eq!(plan[0].fullscreen_change(after), Some(true));
        // macOS: the group stays in the fullscreen `main` reopened in.
        let (plan, leave, after) =
            fullscreen_plan(vec![planned(&["/main"], 0, true), planned(&["/b"], 0, false)], true, true, merged);
        assert!(!leave);
        assert_eq!(plan[0].fullscreen_change(after), None);
    }

    // Before the restore has run, saved groups not reopened yet stay saved, also when a member
    // that left a group held one of their projects.
    #[test]
    fn snapshot_keeps_the_saved_groups_not_reopened_yet() {
        let groups = [group(&["a", "b"], "a"), group(&["c", "d", "e"], "c")];
        let current = snapshot(&groups, &[], true, resolver(&["e"]), &set(&["c"]));
        let on_disk = vec![saved(&["/x", "/y"], 1, true), saved(&["/e", "/z"], 0, false)];
        assert_eq!(
            groups_to_save(current, on_disk),
            [
                saved(&["/a", "/b"], 0, false),
                saved(&["/c", "/d"], 0, true),
                saved(&["/x", "/y"], 1, true),
                saved(&["/e", "/z"], 0, false),
            ]
        );
    }
}

#[cfg(test)]
mod join_rollback_tests {
    use super::{prepare_join, rollback_join};
    use ide_workspace::window_groups::WindowGroups;

    fn members(values: &[&str]) -> Vec<String> {
        values.iter().map(|s| (*s).into()).collect()
    }

    #[test]
    fn rolling_back_a_join_removes_only_the_new_member_and_restores_selection() {
        let mut groups = WindowGroups::default();
        groups.merge(members(&["a", "b"]), "a").unwrap();
        let rollback = prepare_join(&mut groups, "b", "c").unwrap();

        assert!(rollback_join(&mut groups, "b", "c", &rollback));

        let group = groups.group("a").unwrap();
        assert_eq!(group.members, members(&["a", "b"]));
        assert_eq!(group.selected, "a");
    }

    #[test]
    fn rolling_back_the_second_member_dissolves_the_group() {
        let mut groups = WindowGroups::default();
        let rollback = prepare_join(&mut groups, "a", "b").unwrap();

        assert!(rollback_join(&mut groups, "a", "b", &rollback));

        assert!(groups.group("a").is_none());
    }

    #[test]
    fn rolling_back_a_duplicate_join_preserves_existing_group_and_selection() {
        let mut groups = WindowGroups::default();
        groups.merge(members(&["a", "b"]), "a").unwrap();
        let rollback = prepare_join(&mut groups, "b", "a").unwrap();

        assert!(rollback_join(&mut groups, "b", "a", &rollback));

        let group = groups.group("a").unwrap();
        assert_eq!(group.members, members(&["a", "b"]));
        assert_eq!(group.selected, "a");
    }
}
