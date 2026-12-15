//! Fork (#1157): a project window left unfocused for `general.releaseIdleWindowMinutes` drops its
//! page to free the WebView's memory. The page decides when (it knows what would be lost) and calls
//! [`window_release_webview`]; focusing or closing the window loads the app again, which reopens
//! the project the backend still holds. The last focused window never releases: menu commands, the
//! Dock's Quit and the Windows jump list go to it while no window is focused.

use crate::state::AppState;
use crate::windows::{self, WindowsState};
use ide_command::desktop_command;
use ide_core::{DocId, IdeError, IdeResult};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, WebviewWindow};

/// A page loading again for longer than this failed: focus loads it again, close closes it.
const RESTORE_TIMEOUT: Duration = Duration::from_secs(20);

struct Entry {
    /// The page to load again.
    url: tauri::Url,
    /// When the page started loading again; its frontend removes the entry once the project is back.
    restoring: Option<Instant>,
    /// A close waits for the loaded page's close flow.
    close: bool,
}

#[derive(Default)]
pub struct Released(Mutex<HashMap<String, Entry>>);

/// Navigates this project window to a blank page; `false` when it must stay loaded.
#[desktop_command(trust = always)]
#[tauri::command]
#[specta::specta]
/// `docs`: the documents the page holds open, released with it (the loaded page opens them again).
pub fn window_release_webview(app: AppHandle, window: WebviewWindow, docs: Vec<DocId>) -> IdeResult<bool> {
    let label = window.label();
    let project = app.state::<AppState>().project(label).ok().filter(|p| !p.light);
    let local = project.is_some();
    let aux_open = app.webview_windows().keys().any(|l| windows::auxiliary_parent(l) == Some(label));
    let last_focused = app.state::<WindowsState>().last_focused().as_deref() == Some(label);
    if !windows::is_main_window(label) || !local || aux_open || last_focused || window.is_focused().unwrap_or(true) {
        return Ok(false);
    }
    // Edits that reached the backend while the page was checking keep it loaded.
    if let Some(project) = &project
        && docs.iter().any(|&d| project.documents.is_dirty(d).unwrap_or(true))
    {
        return Ok(false);
    }
    let url = window.url().map_err(|e| IdeError::internal(e.to_string()))?;
    let blank = "about:blank".parse().expect("valid URL");
    let released = app.state::<Released>();
    released.0.lock().insert(label.to_owned(), Entry { url, restoring: None, close: false });
    if let Err(e) = window.navigate(blank) {
        released.0.lock().remove(label);
        return Err(IdeError::internal(e.to_string()));
    }
    if let Some(project) = project {
        // A document edited since keeps its reference: the loaded page opens it again, edits included.
        tauri::async_runtime::spawn_blocking(move || {
            for d in docs {
                if project.documents.is_dirty(d).is_ok_and(|dirty| !dirty) {
                    project.documents.close(d);
                }
            }
        });
    }
    tracing::info!(window = label, "released idle window page");
    Ok(true)
}

/// Called by every project window's page once its project is open: forgets the release, and
/// tells whether a close loaded the page, so it runs the close flow now.
#[desktop_command(trust = always)]
#[tauri::command]
#[specta::specta]
pub fn window_release_close_pending(app: AppHandle, window: WebviewWindow) -> bool {
    let label = window.label();
    // A Quit or tab batch cancelled while the page loaded leaves the window open.
    app.state::<Released>().0.lock().remove(label).is_some_and(|e| e.close)
        && !app.state::<WindowsState>().take_aborted(label)
}

/// Whether `label` is loading its released page again: reopening its project is no new open.
pub fn restoring(app: &AppHandle, label: &str) -> bool {
    app.try_state::<Released>().is_some_and(|r| r.0.lock().get(label).is_some_and(|e| e.restoring.is_some()))
}

/// Loads the app again in a released window, unless it is already loading; a pending launch
/// reopens its project.
fn restore(app: &AppHandle, label: &str, close: bool) {
    let released = app.state::<Released>();
    let url = {
        let mut entries = released.0.lock();
        let Some(entry) = entries.get_mut(label) else { return };
        entry.close |= close;
        if entry.restoring.is_some_and(|at| at.elapsed() < RESTORE_TIMEOUT) {
            return;
        }
        entry.restoring = Some(Instant::now());
        entry.url.clone()
    };
    let Some(window) = app.get_webview_window(label) else { return };
    if let Ok(project) = app.state::<AppState>().project(label) {
        let ws = app.state::<WindowsState>();
        // Files sent to the window meanwhile wait in its pending launch.
        let mut launch = ws.pending(label).unwrap_or_default();
        launch.project.get_or_insert_with(|| project.root.clone().into());
        ws.set_launch(label, launch);
    }
    tracing::info!(window = label, close, "restoring released window page");
    if let Err(e) = window.navigate(url) {
        tracing::warn!(window = label, "cannot restore released window: {e}");
    }
}

/// A released window that is focused loads its page again.
pub fn focused(app: &AppHandle, label: &str) {
    restore(app, label, false);
}

/// Close of a released window (`true`: handled here). Its blank page has no close handler, so the
/// page loads again and runs the close flow (unsaved work started since, quitting, Welcome, the
/// editor tabs). A page that did not come back closes at once.
pub fn close_requested(window: &tauri::Window, api: &tauri::CloseRequestApi) -> bool {
    let app = window.app_handle();
    let label = window.label();
    let Some(restoring) = app.try_state::<Released>().and_then(|r| r.0.lock().get(label).map(|e| e.restoring)) else {
        return false;
    };
    if restoring.is_some_and(|at| at.elapsed() >= RESTORE_TIMEOUT) {
        // The old page's close listener still holds the close back; nothing in this window needs it.
        tracing::warn!(window = label, "released window page did not come back: closing it");
        let _ = window.destroy();
        return true;
    }
    api.prevent_close();
    // In the close batch (Quit, Close Other Tabs) like a loaded page, so cancelling it reaches this window too.
    app.state::<WindowsState>().close_requested(label);
    restore(app, label, true);
    true
}

/// Forgets a destroyed window. Menu commands (the Dock's Quit) go to the last focused window, else
/// the first: when that is a released one, it loads again to take them.
pub fn forget(app: &AppHandle, label: &str) {
    let Some(r) = app.try_state::<Released>() else { return };
    r.0.lock().remove(label);
    if app.state::<WindowsState>().quitting() {
        return;
    }
    let target = windows::target_window(app).map(|w| w.label().to_owned()).filter(|l| l != label);
    if let Some(target) = target {
        restore(app, &target, false);
    }
}

ide_command::desktop_domain!(window_release_close_pending, window_release_webview);
