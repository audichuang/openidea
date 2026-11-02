use crate::{window_groups as groups, windows::WindowsState};
use ide_command::desktop_command;
use ide_core::{IdeError, IdeResult};
use tauri::{Manager, WebviewWindow};

#[desktop_command(trust = always)]
#[tauri::command]
#[specta::specta]
pub fn window_group_current(window: WebviewWindow) -> IdeResult<Vec<groups::WindowTab>> {
    // Reordering in the system tab bar doesn't tell the app.
    #[cfg(target_os = "macos")]
    groups::sync(window.app_handle());
    Ok(groups::current(window.app_handle(), window.label()))
}

#[desktop_command(trust = always)]
#[tauri::command]
#[specta::specta]
pub async fn window_group_merge(window: WebviewWindow) -> IdeResult<()> {
    groups::merge(window.app_handle(), window.label()).await?;
    groups::persist(window.app_handle()).await
}

/// Adds window `label` to this window's group as a new project tab and selects it. Unlike
/// [`window_group_merge`], unrelated windows keep their own group.
#[desktop_command(trust = always)]
#[tauri::command]
#[specta::specta]
pub async fn window_group_join(window: WebviewWindow, label: String) -> IdeResult<()> {
    groups::join(window.app_handle(), window.label(), &label)?;
    groups::persist(window.app_handle()).await
}

#[desktop_command(trust = always)]
#[tauri::command]
#[specta::specta]
pub async fn window_group_select(window: WebviewWindow, label: String) -> IdeResult<()> {
    groups::select(window.app_handle(), window.label(), &label)?;
    groups::persist(window.app_handle()).await
}

#[desktop_command(trust = always)]
#[tauri::command]
#[specta::specta]
pub async fn window_group_detach(window: WebviewWindow, label: String) -> IdeResult<()> {
    groups::select(window.app_handle(), window.label(), &label)?;
    groups::detach(window.app_handle(), &label)?;
    groups::persist(window.app_handle()).await
}

#[desktop_command(trust = always)]
#[tauri::command]
#[specta::specta]
pub fn window_group_close(window: WebviewWindow, label: String) -> IdeResult<()> {
    groups::select(window.app_handle(), window.label(), &label)?;
    window
        .app_handle()
        .get_webview_window(&label)
        .ok_or_else(|| IdeError::not_found("Window closed"))?
        .close()
        .map_err(|e| IdeError::internal(e.to_string()))
}

/// Closes several project tabs one by one (each asks about its own unsaved changes), then selects `keep`.
#[desktop_command(trust = always)]
#[tauri::command]
#[specta::specta]
pub fn window_group_close_tabs(window: WebviewWindow, keep: String, labels: Vec<String>) -> IdeResult<()> {
    groups::close_tabs(window.app_handle(), window.label(), &keep, labels)
}

/// This window kept its project open (unsaved-changes prompt cancelled); stops a batch close.
#[desktop_command(trust = always)]
#[tauri::command]
#[specta::specta]
pub fn window_group_cancel_close(window: WebviewWindow) {
    groups::cancel_close(window.app_handle(), window.label());
}

#[desktop_command(trust = always)]
#[tauri::command]
#[specta::specta]
pub async fn window_group_reorder(window: WebviewWindow, labels: Vec<String>) -> IdeResult<()> {
    window.state::<WindowsState>().groups.lock().reorder(window.label(), labels)?;
    groups::select(window.app_handle(), window.label(), window.label())?;
    groups::persist(window.app_handle()).await
}

#[desktop_command(trust = always)]
#[tauri::command]
#[specta::specta]
pub async fn window_group_restore(window: WebviewWindow) -> IdeResult<()> {
    groups::restore(window.app_handle(), window.label()).await?;
    // The window's project, if any, is open now: name its system tab after it.
    #[cfg(target_os = "macos")]
    groups::sync(window.app_handle());
    Ok(())
}

/// The system tab bar over this window's page (macOS window tabs).
#[derive(serde::Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct SystemTabBar {
    /// In points; 0 without a tab bar.
    pub height: f64,
    /// At the top of the window (fullscreen) instead of below the title bar.
    pub top: bool,
}

#[tauri::command]
#[specta::specta]
pub fn window_group_tab_bar(window: WebviewWindow) -> IdeResult<SystemTabBar> {
    #[cfg(target_os = "macos")]
    {
        let (height, top) = crate::macos::tab_bar(window.app_handle(), &window)?;
        Ok(SystemTabBar { height, top })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = window;
        Ok(SystemTabBar { height: 0.0, top: false })
    }
}

ide_command::desktop_domain!(
    window_group_cancel_close,
    window_group_close,
    window_group_close_tabs,
    window_group_current,
    window_group_detach,
    window_group_join,
    window_group_merge,
    window_group_reorder,
    window_group_restore,
    window_group_select,
);
