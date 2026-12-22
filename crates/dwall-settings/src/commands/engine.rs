//! Engine (daemon process) lifecycle commands.

use std::path::Path;

use dwall::config::{Config, ConfigReader, ConfigWriter, WallpaperMode};

use crate::daemon::{daemon_path, is_daemon_running};
use crate::error::DwallSettingsResult;
use crate::process::stop_daemon;

/// Whether the daemon process is currently running.
///
/// Runs off the main thread: the underlying check is a single `OpenMutex`, but the
/// command still must not touch the window's event loop.
#[tauri::command]
pub async fn get_engine_status() -> DwallSettingsResult<bool> {
    tauri::async_runtime::spawn_blocking(is_daemon_running)
        .await
        .map_err(|e| crate::error::DwallSettingsError::Other(e.to_string()))?
}

/// The daemon's most recent error line, when it has one.
///
/// A running daemon no longer means a working one: a failed cycle is retried with a
/// backoff instead of ending the process, so the status area needs the reason to be
/// able to say anything useful.
#[tauri::command]
pub async fn get_daemon_last_error() -> DwallSettingsResult<Option<String>> {
    tauri::async_runtime::spawn_blocking(|| {
        crate::daemon::get_last_daemon_error(&dwall::DWALL_LOG_DIR)
    })
    .await
    .map_err(|e| crate::error::DwallSettingsError::Other(e.to_string()))
}

/// Start the daemon process
#[tauri::command]
pub async fn start_engine() -> DwallSettingsResult<()> {
    daemon_path()?;
    // Spawning the process used to be the whole command, so a daemon that exited at
    // once — an invalid configuration, no location — reported success and left the
    // window saying "not running" with no reason. Wait for the mutex it claims before
    // doing any work, and report what its log says when it never comes.
    tauri::async_runtime::spawn_blocking(crate::daemon::start_and_wait)
        .await
        .map_err(|e| crate::error::DwallSettingsError::Other(e.to_string()))?
}

/// Clears the theme selection that makes the settings window start the daemon.
///
/// "Stop engine" is the user saying they do not want a wallpaper applied. Without
/// this, opening the settings window again saw the old random pool or monitor
/// mapping, called `should_run` true and started the daemon back up.
fn clear_theme_mode(config: &mut Config) {
    config.set_wallpaper_mode(WallpaperMode::default());
}

fn clear_theme_config() -> DwallSettingsResult<()> {
    clear_theme_config_at(&dwall::config::config_path())
}

fn clear_theme_config_at(path: &Path) -> DwallSettingsResult<()> {
    if !path.exists() {
        return Ok(());
    }

    // Read and write are one operation: a save that landed between them would be
    // overwritten with the pre-save configuration, or this clear would be undone.
    let _guard = crate::config_file::lock();

    let mut config = match ConfigReader::read_from_path(path) {
        Ok(config) => config,
        Err(e) => {
            // A corrupt file already makes `setup_app` fall back to defaults, which
            // do not ask for a daemon; leave the user's file untouched.
            warn!(error = %e, "Could not read the configuration to clear the theme");
            return Ok(());
        }
    };

    if matches!(
        config.wallpaper_mode(),
        WallpaperMode::Fixed {
            monitor_specific_wallpapers
        } if monitor_specific_wallpapers.is_empty()
    ) {
        return Ok(());
    }

    clear_theme_mode(&mut config);
    ConfigWriter.write_to_path(path, &config)?;
    info!("Cleared the configured theme; the window will not restart the engine");
    Ok(())
}

/// Stop the daemon process. Returns whether a process was actually terminated.
///
/// The daemon is located by executable name and session, so this also stops a
/// portable or headless copy that was started outside this settings app — and it
/// waits for the process to really exit, because its mutex is what the next start
/// has to claim.
///
/// The theme selection is cleared once the process is gone, so reopening the
/// settings window does not start the daemon again. Clearing it first was the wrong
/// order: a stop that fails left the user's only copy of that choice overwritten,
/// and the window cannot restore it.
#[tauri::command]
pub async fn stop_engine() -> DwallSettingsResult<bool> {
    tauri::async_runtime::spawn_blocking(|| -> DwallSettingsResult<bool> {
        stop_then_clear(|| Ok(stop_daemon()?.is_some()), clear_theme_config)
    })
    .await
    .map_err(|e| crate::error::DwallSettingsError::Other(e.to_string()))?
}

/// Stops the daemon, then clears the theme selection.
///
/// The clear has to happen for "stop" to mean "no wallpaper": the selection is what
/// makes the window start the daemon, so leaving it behind would start it again the
/// next time the window opens. The order matters the other way too — the selection is
/// the user's only copy of that choice, so it is cleared only after the stop
/// succeeded.
fn stop_then_clear(
    stop: impl FnOnce() -> DwallSettingsResult<bool>,
    clear: impl FnOnce() -> DwallSettingsResult<()>,
) -> DwallSettingsResult<bool> {
    let terminated = stop()?;

    if let Err(e) = clear() {
        // The engine is gone, but the mapping that would start it again is still
        // configured. The window reports only the error and shows the engine as
        // stopped on its next poll, so the log is where the two halves are put back
        // together for whoever has to explain it.
        error!(
            error = %e,
            terminated = terminated,
            "The daemon is stopped but the configured theme could not be cleared"
        );
        return Err(e);
    }

    Ok(terminated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clearing_the_theme_mode_rewrites_the_config_file() {
        let dir =
            std::env::temp_dir().join(format!("dwall_stop_clear_{}_{}", std::process::id(), 0));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");

        let mut config = Config::default();
        config.set_wallpaper_mode(WallpaperMode::Random { pool: None });
        ConfigWriter.write_to_path(&path, &config).unwrap();

        clear_theme_config_at(&path).unwrap();

        let read_back = ConfigReader::read_from_path(&path).unwrap();
        assert!(!crate::daemon::should_run(&read_back));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clearing_the_theme_mode_makes_the_engine_unneeded() {
        let mut config = Config::default();
        config.set_wallpaper_mode(WallpaperMode::Random { pool: None });
        assert!(crate::daemon::should_run(&config));

        clear_theme_mode(&mut config);

        assert!(!crate::daemon::should_run(&config));
    }

    /// The call order, not just the outcome, is what this ordering exists for.
    fn recording_calls(
        stop_result: DwallSettingsResult<bool>,
        clear_result: DwallSettingsResult<()>,
    ) -> (
        std::cell::RefCell<Vec<&'static str>>,
        DwallSettingsResult<bool>,
    ) {
        let calls = std::cell::RefCell::new(Vec::new());

        let result = stop_then_clear(
            || {
                calls.borrow_mut().push("stop");
                stop_result
            },
            || {
                calls.borrow_mut().push("clear");
                clear_result
            },
        );

        (calls, result)
    }

    /// The theme mapping is the user's only copy of that choice, and stopping the
    /// daemon can fail. Clearing first lost the mapping when the stop failed.
    #[test]
    fn a_failed_stop_keeps_the_theme_selection() {
        let (calls, result) = recording_calls(
            Err(crate::error::DwallSettingsError::Other(
                "access denied".to_string(),
            )),
            Ok(()),
        );

        assert!(result.is_err(), "the stop failure has to be reported");
        assert_eq!(
            *calls.borrow(),
            vec!["stop"],
            "a failed stop must not run the clear"
        );
    }

    #[test]
    fn a_successful_stop_then_clears_the_theme_selection() {
        let (calls, result) = recording_calls(Ok(true), Ok(()));

        assert!(result.unwrap());
        assert_eq!(
            *calls.borrow(),
            vec!["stop", "clear"],
            "the clear has to follow the stop"
        );
    }

    /// A failed clear happens after a successful stop: the daemon is gone but the
    /// mapping that would start it again is still configured, so the failure is
    /// reported rather than swallowed.
    #[test]
    fn a_failed_clear_after_a_stop_is_reported() {
        let (calls, result) = recording_calls(
            Ok(true),
            Err(crate::error::DwallSettingsError::Other(
                "read-only file".to_string(),
            )),
        );

        assert!(result.is_err());
        assert_eq!(*calls.borrow(), vec!["stop", "clear"]);
    }
}
