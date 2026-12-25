//! Windows: a downloaded update installs at the end of the quit flow.
//!
//! On Windows `Update::install` starts the NSIS installer and calls `std::process::exit(0)` at
//! once. Calling it from `app_install_update` skipped the whole quit flow: the unsaved-changes
//! check, the session hand-over and `RunEvent::Exit`'s cleanup, so a dev server started from a
//! run configuration kept its port. The download is staged instead; the UI then calls
//! `app_restart` as on macOS, and `RunEvent::Exit` installs it once its cleanup is done. Any other
//! exit the app accepted installs it too, without reopening the app: upstream's detached install
//! exits the app itself when no window is left, and a plain Quit would otherwise drop the download.
//! A Windows shutdown or sign-out reaches `RunEvent::Exit` with no `ExitRequested` before it
//! (tao's `WM_ENDSESSION`) and installs nothing: the session would end under the installer.

use tauri_plugin_updater::Update;

/// Windows stages the download for [`install_staged`]; elsewhere it installs at once, as upstream does.
pub(crate) fn install(update: &Update, bytes: Vec<u8>) -> tauri_plugin_updater::Result<()> {
    #[cfg(windows)]
    stage(update.clone(), bytes);
    #[cfg(windows)]
    let result = Ok(());
    #[cfg(not(windows))]
    let result = update.install(bytes);
    result
}

#[cfg(windows)]
static STAGED: std::sync::Mutex<Option<(Update, Vec<u8>)>> = std::sync::Mutex::new(None);

#[cfg(windows)]
/// Keeps the download for [`install_staged`]; a newer download replaces an older one.
pub(crate) fn stage(update: Update, bytes: Vec<u8>) {
    tracing::info!(version = %update.version, "update downloaded; it installs when OpenIDEA restarts or quits");
    *STAGED.lock().unwrap_or_else(|e| e.into_inner()) = Some((update, bytes));
}

/// What the exit does with a staged update: `None` leaves it, otherwise whether the installer
/// reopens OpenIDEA afterwards. `exit_requested` is the code of the `ExitRequested` the app
/// accepted, `None` when the session ended without one. Only a restart reopens the app, ours or
/// Tauri's own (the WebView2 recovery's `request_restart`); the user closed it otherwise.
#[cfg_attr(not(windows), allow(dead_code))]
fn exit_install(staged: bool, restart: bool, exit_requested: Option<Option<i32>>) -> Option<bool> {
    let code = exit_requested?;
    staged.then_some(restart || code == Some(tauri::RESTART_EXIT_CODE))
}

/// Starts the staged installer, which ends this process. Returns when it leaves the update (see
/// [`exit_install`]) or the installer could not be started (a cancelled elevation prompt), so the
/// caller exits or restarts as usual. Does nothing off Windows, where nothing is staged.
#[cfg_attr(not(windows), allow(unused_variables))]
pub(crate) fn install_staged(restart: bool, exit_requested: Option<Option<i32>>) {
    #[cfg(windows)]
    install_staged_now(restart, exit_requested);
}

#[cfg(windows)]
fn install_staged_now(restart: bool, exit_requested: Option<Option<i32>>) {
    let staged = STAGED.lock().unwrap_or_else(|e| e.into_inner()).take();
    let Some(relaunch) = exit_install(staged.is_some(), restart, exit_requested) else {
        return;
    };
    let Some((update, bytes)) = staged else {
        return;
    };
    record_now(&format!("INFO starting the installer for OpenIDEA {} (reopen: {relaunch})", update.version));
    if let Err(error) = update.restart_after_install(relaunch).install(bytes) {
        record_now(&format!("ERROR could not start the update installer: {error}"));
    }
}

#[cfg(windows)]
/// Writes straight to the log file: the non-blocking writer's guard is never dropped, so a line
/// queued just before `exit(0)` may never reach the file.
fn record_now(line: &str) {
    use std::io::Write as _;
    use tracing_subscriber::fmt::time::{FormatTime, SystemTime};
    let Some(path) = crate::logging::log_dir().and_then(crate::logging::latest_log) else {
        return;
    };
    let mut stamp = String::new();
    let _ = SystemTime.format_time(&mut tracing_subscriber::fmt::format::Writer::new(&mut stamp));
    if let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(path) {
        let _ = writeln!(file, "{stamp} {line}");
    }
}

#[cfg(test)]
mod tests {
    use super::exit_install;

    #[test]
    fn a_quit_installs_without_reopening() {
        // `app.exit(0)`: Quit, and upstream's detached install with no window left.
        assert_eq!(exit_install(true, false, Some(Some(0))), Some(false));
        // The last window closed.
        assert_eq!(exit_install(true, false, Some(None)), Some(false));
    }

    #[test]
    fn a_restart_installs_and_reopens() {
        // `app_restart` sets the flag and quits with code 0.
        assert_eq!(exit_install(true, true, Some(Some(0))), Some(true));
        // The WebView2 recovery restarts through Tauri, which never sets the flag.
        assert_eq!(exit_install(true, false, Some(Some(tauri::RESTART_EXIT_CODE))), Some(true));
    }

    #[test]
    fn a_session_end_installs_nothing() {
        // Shutdown or sign-out: `RunEvent::Exit` with no `ExitRequested` before it.
        assert_eq!(exit_install(true, false, None), None);
        assert_eq!(exit_install(true, true, None), None);
    }

    #[test]
    fn nothing_staged_installs_nothing() {
        assert_eq!(exit_install(false, true, Some(Some(0))), None);
        assert_eq!(exit_install(false, false, Some(Some(tauri::RESTART_EXIT_CODE))), None);
        assert_eq!(exit_install(false, false, None), None);
    }
}
