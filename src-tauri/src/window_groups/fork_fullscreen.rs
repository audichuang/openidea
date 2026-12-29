//! fork: window groups reopen in the fullscreen Space they were saved in, so a quit in fullscreen
//! reopens in fullscreen (the user's call, 2026-12-02, #193; FORK.md, window groups). Upstream
//! saves no fullscreen state. Hooks in `persist` and `restore`; `main` alone is
//! `window_frames::save_main_fullscreen`.

use super::*;
use ide_workspace::window_groups::SavedWindows;

/// macOS, main thread, before a quit closes any window: records `main`'s fullscreen state and the
/// window groups (once quitting, `persist` writes nothing).
#[cfg(target_os = "macos")]
pub fn save_before_quit(app: &AppHandle) {
    crate::window_frames::save_main_fullscreen(app);
    if let Err(e) = tauri::async_runtime::block_on(persist(app)) {
        tracing::warn!("cannot save window groups: {}", e.message);
    }
}

/// The projects of the windows in a fullscreen Space.
pub(super) fn members(app: &AppHandle) -> HashSet<PathBuf> {
    let windows: Vec<_> =
        windows::project_window_labels(app).iter().filter_map(|label| app.get_webview_window(label)).collect();
    #[cfg(target_os = "macos")]
    let fullscreen = crate::macos::in_fullscreen_any_thread(windows.clone());
    // Windows keeps a hidden tab in full screen (upstream PR 9823): only the shown tab speaks for its group.
    #[cfg(not(target_os = "macos"))]
    let fullscreen: Vec<_> = {
        // Released before asking the windows: the query waits on the main thread, which may want the lock.
        let shown: Vec<bool> = {
            let state = app.state::<WindowsState>();
            let groups = state.groups.lock();
            windows.iter().map(|w| groups.group(w.label()).is_none_or(|g| g.selected == w.label())).collect()
        };
        windows.iter().zip(shown).map(|(w, shown)| shown && w.is_fullscreen().unwrap_or(false)).collect()
    };
    windows
        .iter()
        .zip(fullscreen)
        .filter(|(_, on)| *on)
        .filter_map(|(w, _)| windows::window_project_path(app, w.label()))
        .collect()
}

/// Sets each saved entry's `fullscreen`, a lone window's too: `main` reopens on whichever project
/// it opens first. Every tab shares the group's Space.
pub(super) fn mark(saved: &mut [SavedWindows], fullscreen: &HashSet<PathBuf>) {
    for saved in saved {
        saved.fullscreen = saved.projects.iter().any(|p| fullscreen.contains(p));
    }
}

/// Before `restore` groups the reopened windows: `main` leaves fullscreen when tabs will move into
/// it (tabs added during a transition are lost). Returns the windows to put into fullscreen once
/// grouped.
pub(super) async fn before_grouping(
    app: &AppHandle,
    caller: &str,
    restored: &[(Vec<String>, Option<String>)],
    saved_fullscreen: &[bool],
    merge_all: bool,
) -> Vec<String> {
    let groups = ide_workspace::window_groups::plan_restore(restored, caller, merge_all);
    let mut enter = enter_fullscreen(restored, saved_fullscreen, &groups, caller);
    let Some(main) = app.get_webview_window(caller) else { return enter };
    // `create_main_window` may have just started the fullscreen `main` reopened in.
    wait_transition(&main).await;
    let grouped = groups.iter().find(|g| g.members.iter().any(|m| m == caller));
    let was_fullscreen = in_fullscreen(&main);
    // A `main` the saved session doesn't list keeps its own state for the group it joins.
    if let Some(group) = grouped.filter(|_| was_fullscreen && saved_state(restored, saved_fullscreen, caller).is_none())
        && !enter.contains(&group.selected)
    {
        enter.push(group.selected.clone());
    }
    let grouped = grouped.is_some();
    // `main-window-fullscreen.json` is `main`'s state at quit, whatever project it showed then. Only
    // macOS saves every entry's state at quit (`save_before_quit`); elsewhere the flag can be stale.
    let alone =
        (cfg!(target_os = "macos") && !grouped).then(|| saved_state(restored, saved_fullscreen, caller)).flatten();
    if alone == Some(true) && !was_fullscreen {
        enter.push(caller.to_owned());
    }
    if (grouped || alone == Some(false)) && was_fullscreen {
        if let Err(e) = main.set_fullscreen(false) {
            tracing::warn!("cannot reopen a window group out of full screen: {e}");
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        wait_transition(&main).await;
    }
    // A tab join is refused for a moment after a window left fullscreen (`tab_join_blocker`).
    #[cfg(target_os = "macos")]
    for group in groups.iter().filter(|g| g.members.iter().any(|m| m == caller)) {
        if let Err(e) = wait_until_tabbable(app, &group.members, caller) {
            tracing::warn!("window group not ready to restore: {}", e.message);
        }
    }
    enter
}

/// The shown tab of each group saved in fullscreen, as `plan_restore` groups them; a window
/// reopened alone keeps the state it opened in. All tabs merged into one group (`merge_all`) take
/// the fullscreen state of the group that held `caller`.
fn enter_fullscreen(
    restored: &[(Vec<String>, Option<String>)],
    saved_fullscreen: &[bool],
    groups: &[Group],
    caller: &str,
) -> Vec<String> {
    let saved = |label: &str| saved_state(restored, saved_fullscreen, label) == Some(true);
    groups
        .iter()
        .filter(|g| if g.members.iter().any(|m| m == caller) { saved(caller) } else { saved(&g.selected) })
        .map(|g| g.selected.clone())
        .collect()
}

/// A window `before_grouping` waited for was closed meanwhile: the restore then leaves every window
/// on its own rather than group from a stale plan (the planned fullscreen still applies).
pub(super) fn closed_meanwhile(app: &AppHandle, restored: &[(Vec<String>, Option<String>)], anchor: &str) -> bool {
    restored
        .iter()
        .flat_map(|(labels, _)| labels.iter().map(String::as_str))
        .chain([anchor])
        // A dormant tab has no window by design.
        .any(|l| app.get_webview_window(l).is_none() && !app.state::<crate::windows::WindowsState>().is_dormant(l))
}

/// The saved fullscreen state of the entry `label` was reopened from.
fn saved_state(restored: &[(Vec<String>, Option<String>)], saved_fullscreen: &[bool], label: &str) -> Option<bool> {
    restored.iter().zip(saved_fullscreen).find(|((labels, _), _)| labels.iter().any(|l| l == label)).map(|(_, f)| *f)
}

pub(super) async fn after_grouping(app: &AppHandle, enter: Vec<String>) {
    for label in enter {
        let Some(window) = app.get_webview_window(&label) else { continue };
        wait_transition(&window).await;
        if let Err(e) = window.set_fullscreen(true) {
            tracing::warn!("cannot reopen a window group in full screen: {e}");
            continue;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        wait_transition(&window).await;
    }
}

fn in_fullscreen(window: &WebviewWindow) -> bool {
    #[cfg(target_os = "macos")]
    return crate::macos::in_fullscreen_any_thread(vec![window.clone()]).first().copied().unwrap_or(false);
    #[cfg(not(target_os = "macos"))]
    window.is_fullscreen().unwrap_or(false)
}

/// Waits for `window` to finish entering or leaving fullscreen, or until it is taken as stuck.
async fn wait_transition(_window: &WebviewWindow) {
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
    use ide_workspace::window_groups::plan_restore;

    fn labels(values: &[&str]) -> Vec<String> {
        values.iter().map(|s| (*s).into()).collect()
    }

    fn restored(entries: &[(&[&str], &str)]) -> Vec<(Vec<String>, Option<String>)> {
        entries.iter().map(|(l, s)| (labels(l), Some((*s).into()))).collect()
    }

    #[test]
    fn each_group_saved_in_fullscreen_enters_it_on_its_shown_tab() {
        let r = restored(&[(&["main", "project-1"], "project-1"), (&["project-2", "project-3"], "project-3")]);
        let groups = plan_restore(&r, "main", false);
        assert_eq!(enter_fullscreen(&r, &[false, true], &groups, "main"), labels(&["project-3"]));
        assert_eq!(enter_fullscreen(&r, &[true, false], &groups, "main"), labels(&["project-1"]));
    }

    #[test]
    fn a_window_reopened_alone_keeps_its_state() {
        let r = restored(&[(&["main"], "main"), (&["project-1"], "project-1")]);
        let groups = plan_restore(&r, "main", false);
        assert!(enter_fullscreen(&r, &[true, true], &groups, "main").is_empty());
    }

    #[test]
    fn merging_every_tab_takes_the_fullscreen_state_of_mains_group() {
        let r = restored(&[(&["main", "project-1"], "main"), (&["project-2"], "project-2")]);
        let groups = plan_restore(&r, "main", true);
        assert_eq!(enter_fullscreen(&r, &[true, false], &groups, "main"), labels(&["main"]));
        assert!(enter_fullscreen(&r, &[false, true], &groups, "main").is_empty());
    }

    #[test]
    fn mark_flags_each_entry_by_its_projects() {
        let entry =
            |p: &[&str]| SavedWindows { projects: p.iter().map(Into::into).collect(), selected: 0, fullscreen: false };
        let mut saved = vec![entry(&["/a", "/b"]), entry(&["/c", "/d"]), entry(&["/e"]), entry(&["/f"])];
        mark(&mut saved, &[PathBuf::from("/d"), PathBuf::from("/f")].into());
        assert_eq!(saved.iter().map(|s| s.fullscreen).collect::<Vec<_>>(), [false, true, false, true]);
    }

    #[test]
    fn a_lone_main_takes_the_state_of_the_entry_it_reopened() {
        let r = restored(&[(&["main"], "main"), (&["project-1", "project-2"], "project-2")]);
        assert_eq!(saved_state(&r, &[false, true], "main"), Some(false));
        assert_eq!(saved_state(&r, &[true, false], "main"), Some(true));
        assert_eq!(saved_state(&r, &[true, false], "project-9"), None);
    }
}
