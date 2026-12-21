//! Windows: a downloaded update installs at the end of the quit flow.
//!
//! On Windows `Update::install` starts the NSIS installer and calls `std::process::exit(0)` at
//! once. Calling it from `app_install_update` skipped the whole quit flow: the unsaved-changes
//! check, the session hand-over and `RunEvent::Exit`'s cleanup, so a dev server started from a
//! run configuration kept its port. The download is staged instead; the UI then calls
//! `app_restart` as on macOS, and `RunEvent::Exit` installs it once its cleanup is done. Any other
//! exit installs it too, without reopening the app: upstream's detached install exits the app
//! itself when no window is left, and a plain Quit would otherwise drop the download.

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

/// What the exit does with a staged update: `None` when nothing is staged, otherwise whether the
/// installer reopens OpenIDEA afterwards. Only a restart reopens it; the user closed it otherwise.
#[cfg_attr(not(windows), allow(dead_code))]
fn exit_install(staged: bool, restart: bool) -> Option<bool> {
    staged.then_some(restart)
}

#[cfg(windows)]
/// Starts the staged installer, which ends this process. Returns when nothing is staged or the
/// installer could not be started (a cancelled elevation prompt), so the caller exits or restarts
/// as usual.
pub(crate) fn install_staged(restart: bool) {
    let staged = STAGED.lock().unwrap_or_else(|e| e.into_inner()).take();
    let Some(relaunch) = exit_install(staged.is_some(), restart) else {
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
    fn a_staged_update_installs_on_every_exit_and_reopens_only_on_restart() {
        assert_eq!(exit_install(true, true), Some(true));
        // Upstream's detached install exits with no window left; so does a plain Quit.
        assert_eq!(exit_install(true, false), Some(false));
    }

    #[test]
    fn nothing_staged_installs_nothing() {
        assert_eq!(exit_install(false, true), None);
        assert_eq!(exit_install(false, false), None);
    }
}
