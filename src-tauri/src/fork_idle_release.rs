//! Fork (#1157): a project window left unfocused for `general.releaseIdleWindowMinutes` drops its
//! page to free the WebView's memory. The page decides when (it knows about unsaved edits and
//! running work) and calls [`window_release_webview`]; the window loads the app again, which
//! reopens the project the backend still holds, when it is focused or closed.

use crate::state::AppState;
use crate::windows::{self, WindowsState};
use ide_command::desktop_command;
use ide_core::{IdeError, IdeResult};
use parking_lot::Mutex;
use std::collections::HashMap;
use tauri::{AppHandle, Manager, WebviewWindow};

struct Entry {
    /// The page to load again.
    url: tauri::Url,
    /// The page is loading again; it removes the entry once it runs.
    loading: bool,
    /// A close waits for the loaded page's close flow.
    close: bool,
}

#[derive(Default)]
pub struct Released(Mutex<HashMap<String, Entry>>);

/// Navigates this project window to a blank page; `false` when it must stay (focused, not a local
/// project, or an auxiliary window of it is open).
#[desktop_command(trust = always)]
#[tauri::command]
#[specta::specta]
pub fn window_release_webview(app: AppHandle, window: WebviewWindow) -> IdeResult<bool> {
    let label = window.label();
    let local = app.state::<AppState>().project(label).is_ok_and(|p| !p.light);
    let aux_open = app.webview_windows().keys().any(|l| windows::auxiliary_parent(l) == Some(label));
    if !windows::is_main_window(label) || !local || aux_open || window.is_focused().unwrap_or(true) {
        return Ok(false);
    }
    let url = window.url().map_err(|e| IdeError::internal(e.to_string()))?;
    let blank = "about:blank".parse().expect("valid URL");
    app.state::<Released>().0.lock().insert(label.to_owned(), Entry { url, loading: false, close: false });
    if let Err(e) = window.navigate(blank) {
        app.state::<Released>().0.lock().remove(label);
        return Err(IdeError::internal(e.to_string()));
    }
    tracing::info!(window = label, "released idle window page");
    Ok(true)
}

/// Called by every project window's page once it runs: whether it was loaded again for a close,
/// so it runs the close flow now.
#[desktop_command(trust = always)]
#[tauri::command]
#[specta::specta]
pub fn window_release_close_pending(app: AppHandle, window: WebviewWindow) -> bool {
    app.state::<Released>().0.lock().remove(window.label()).is_some_and(|e| e.close)
}

/// Loads the app again in a released window (once); its pending launch reopens the project.
fn restore(app: &AppHandle, label: &str, close: bool) {
    let state = app.state::<Released>();
    let url = {
        let mut released = state.0.lock();
        let Some(entry) = released.get_mut(label) else { return };
        entry.close |= close;
        if entry.loading {
            return;
        }
        entry.loading = true;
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
        app.state::<Released>().0.lock().remove(label);
    }
}

/// A released window that is focused loads its page again.
pub fn focused(app: &AppHandle, label: &str) {
    restore(app, label, false);
}

/// Close of a released window (`true`: handled here). Its blank page has no close handler. While
/// quitting, or with other project windows left and tabs kept, nothing can be unsaved and it closes
/// now; otherwise its page loads again and runs the close flow (Welcome for the last window, closing
/// the editor tabs).
pub fn close_requested(window: &tauri::Window, api: &tauri::CloseRequestApi) -> bool {
    let app = window.app_handle();
    let label = window.label();
    let loading = match app.try_state::<Released>().and_then(|r| r.0.lock().get(label).map(|e| e.loading)) {
        Some(loading) => loading,
        None => return false,
    };
    let quitting = app.try_state::<WindowsState>().is_some_and(|w| w.quitting());
    let others = windows::project_window_labels(app).iter().any(|l| l != label);
    let drop_tabs = app.state::<AppState>().global_settings.effective().general.close_tabs_with_window;
    if !loading && (quitting || (others && !drop_tabs)) {
        let _ = window.destroy();
    } else {
        api.prevent_close();
        restore(app, label, true);
    }
    true
}

pub fn forget(app: &AppHandle, label: &str) {
    if let Some(r) = app.try_state::<Released>() {
        r.0.lock().remove(label);
    }
}

ide_command::desktop_domain!(window_release_close_pending, window_release_webview);
