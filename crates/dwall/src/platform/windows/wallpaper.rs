//! Windows implementation of [`WallpaperProvider`].

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use windows::{
    Foundation::Uri,
    Storage::{IStorageFile, StorageFile},
    System::UserProfile::LockScreen,
    Win32::{
        System::Com::{CLSCTX_ALL, CoCreateInstance, CoInitialize, CoTaskMemFree},
        UI::Shell::{DesktopWallpaper, IDesktopWallpaper},
    },
    core::{HSTRING, Interface, PWSTR},
};

use crate::monitor::{MonitorProvider, MonitorSnapshot};
use crate::wallpaper::WallpaperProvider;
use crate::{DwallResult, platform::DisplayMonitor};

use super::async_operation::{self, AsyncWaitError};
use super::monitor::DisplayMonitorProvider;

/// Wallpaper operation errors
#[derive(Debug, thiserror::Error)]
pub enum WallpaperError {
    #[error("Failed to create desktop wallpaper COM instance: {0}")]
    Instance(windows::core::Error),
    #[error("Failed to retrieve current wallpaper for monitor: {0}")]
    GetWallpaper(windows::core::Error),
    #[error("Failed to set wallpaper for monitor: {0}")]
    SetWallpaper(windows::core::Error),
    #[error("Monitor with specified ID not found: {0}")]
    MonitorNotFound(String),
    #[error("Failed to wait for a WinRT operation: {0}")]
    AsyncWait(#[from] AsyncWaitError),
    #[error("Lock screen image step failed ({step}): {source}")]
    LockScreen {
        step: &'static str,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
}

/// Wraps a failed lock-screen step with the step it was.
///
/// The engine reports one line for the whole target, so that line has to say which step
/// failed — a bare WinRT error name does not tell the operator whether the image could
/// not be opened or the policy refused to set it.
fn lock_screen_step(
    step: &'static str,
    error: impl std::error::Error + Send + Sync + 'static,
) -> WallpaperError {
    WallpaperError::LockScreen {
        step,
        source: Box::new(error),
    }
}

type WallpaperResult<T> = Result<T, WallpaperError>;

/// Initializes COM once for the daemon's lifetime.
///
/// The daemon is single-threaded and runs until exit. Balancing every engine rebuild
/// with `CoUninitialize` tore down WinRT/shell state that the next lock-screen
/// update still needed, which crashed the process at the first midnight rebuild.
/// The OS releases the apartment at process exit.
fn ensure_com_initialized() {
    static COM_INIT: std::sync::Once = std::sync::Once::new();

    COM_INIT.call_once(|| unsafe {
        let _ = CoInitialize(None);
    });
}

/// How long a lock-screen WinRT operation may block the daemon.
const LOCK_SCREEN_TIMEOUT: Duration = Duration::from_secs(30);

/// Owns a COM-allocated string handed out by the shell.
///
/// `IDesktopWallpaper::GetWallpaper` fills an `[out] LPWSTR` that the callee
/// allocated with `CoTaskMemAlloc`; the caller is responsible for releasing it.
/// `windows` returns a bare [`PWSTR`] (no `Drop`, no `Free`), so without this
/// guard every query leaks one block — and the query runs once per monitor per
/// cycle.
struct OwnedCoTaskMemString(PWSTR);

impl Drop for OwnedCoTaskMemString {
    fn drop(&mut self) {
        unsafe {
            // SAFETY: the pointer came from `GetWallpaper`, which allocates with
            // `CoTaskMemAlloc`, and it is freed exactly once here.
            CoTaskMemFree(Some(self.0.0 as *const core::ffi::c_void));
        }
    }
}

/// Windows wallpaper setter with COM management
pub(crate) struct WallpaperSetter {
    desktop_wallpaper: IDesktopWallpaper,
    /// The engine's monitor provider, not a second one.
    ///
    /// A private snapshot meant a monitor attached after the engine refreshed its
    /// own cache was missing here for up to the cache's five minutes, and the
    /// lookup returned `MonitorNotFound` before any refresh could happen.
    monitor_provider: Rc<DisplayMonitorProvider>,
}

/// Whether two wallpaper paths name the same file on Windows.
///
/// Comparisons are case-insensitive, like the filesystem: a path returned by
/// `GetWallpaper` can differ in case from the one that was set, and treating that as
/// "different" re-applied the same image every cycle.
fn same_wallpaper_path(requested: &str, current: &str) -> bool {
    requested.eq_ignore_ascii_case(current)
}

impl WallpaperSetter {
    /// Creates a new WallpaperSetter instance
    pub(crate) fn new(monitor_provider: Rc<DisplayMonitorProvider>) -> WallpaperResult<Self> {
        ensure_com_initialized();

        let desktop_wallpaper: IDesktopWallpaper =
            unsafe { CoCreateInstance(&DesktopWallpaper as *const _, None, CLSCTX_ALL) }
                .map_err(WallpaperError::Instance)?;

        Ok(Self {
            desktop_wallpaper,
            monitor_provider,
        })
    }

    /// Sets wallpaper for a specific monitor
    fn set_monitor_wallpaper_internal(
        &self,
        monitor_id: &str,
        image_path: &Path,
        force: bool,
    ) -> DwallResult<()> {
        if !image_path.exists() {
            // The path is part of the error so the one report the engine writes names
            // the file; logging here duplicated that report on every cycle.
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("Image file not found: {}", image_path.display()),
            )
            .into());
        }

        // A monitor that is not in the snapshot may have been attached after it was
        // taken (the shared provider hands the engine the same snapshot), so look
        // again from a fresh enumeration before giving up on it. The refreshed list
        // is owned here so the lookup below can borrow from either one.
        let cached_monitors = self.list_available_monitors()?;
        let refreshed_monitors;
        let monitors = if cached_monitors.contains_key(monitor_id) {
            &cached_monitors
        } else {
            debug!(
                monitor_id = monitor_id,
                "Monitor is not in the cached configuration, refreshing before applying"
            );
            refreshed_monitors = self.reload_monitor_configuration()?;
            &refreshed_monitors
        };

        let monitor = monitors
            .get(monitor_id)
            .ok_or_else(|| WallpaperError::MonitorNotFound(monitor_id.to_string()))?;

        if let Err(error) = self.set_wallpaper(monitor, image_path, force) {
            match error {
                WallpaperError::SetWallpaper(_) => {
                    self.retry_set_wallpaper(monitor_id, image_path, force)?
                }
                _ => return Err(error.into()),
            }
        }

        Ok(())
    }

    /// Gets all available monitors with caching
    fn list_available_monitors(&self) -> DwallResult<MonitorSnapshot> {
        self.monitor_provider.get_monitors()
    }

    /// Forces a refresh of monitor information
    fn reload_monitor_configuration(&self) -> DwallResult<MonitorSnapshot> {
        self.monitor_provider.refresh_monitors()
    }

    /// Sets lock screen wallpaper.
    ///
    /// Every step returns its error, wrapped with the step's name: the engine reports a
    /// failed lock-screen set once per distinct failure, so a record here as well wrote
    /// a second one for the same failure on every failing cycle.
    fn set_lock_screen_image_internal(image_path: &Path, force: bool) -> DwallResult<()> {
        let image_path_hstring = HSTRING::from(image_path);
        let uri = Uri::CreateUri(&image_path_hstring)
            .map_err(|e| lock_screen_step("creating the image URI", e))?;

        debug!(path = ?uri.DisplayUri(), "Target lock screen image");

        // A forced set skips the comparison — and the read behind it: the setting can
        // name this very file while the lock screen is drawing black, and only writing
        // it again clears that. A resume is also the moment the read is most likely to
        // fail, which must not stop the set it was asking for.
        if !force {
            let current_lock_screen_image_uri = Self::get_current_lock_screen_image()?;

            if uri
                .Equals(&current_lock_screen_image_uri)
                .map_err(|e| lock_screen_step("comparing the current image", e))?
            {
                // Runs once per cycle, and it is the normal state: the theme's frame
                // changes a few times a day while the cycle runs every 15 seconds by
                // default. At info level this single line rotated the 5 MB log every few
                // days.
                debug!(path = %image_path.display(), "Lock screen image already set");
                return Ok(());
            }
        }

        let file = StorageFile::GetFileFromPathAsync(&image_path_hstring)
            .map_err(|e| lock_screen_step("opening the image file", e))?;
        let file = async_operation::wait(&file, LOCK_SCREEN_TIMEOUT)
            .map_err(|e| lock_screen_step("waiting for the image file", e))?;
        let i_storage_file: IStorageFile = file
            .cast()
            .map_err(|e| lock_screen_step("casting the image file", e))?;
        let result = LockScreen::SetImageFileAsync(&i_storage_file)
            .map_err(|e| lock_screen_step("requesting the lock screen image", e))?;
        async_operation::wait_action(&result, LOCK_SCREEN_TIMEOUT)
            .map_err(|e| lock_screen_step("waiting for the lock screen image to be set", e))?;

        info!(path = %image_path.display(), "Lock screen image updated");
        Ok(())
    }

    fn retry_set_wallpaper(
        &self,
        monitor_id: &str,
        wallpaper_path: &Path,
        force: bool,
    ) -> DwallResult<()> {
        // One refresh per failed monitor is normal after a hot-plug; the failure that
        // survives the retry is reported once by the engine.
        debug!(
            monitor_id = monitor_id,
            "Refreshing the monitor list and retrying"
        );
        self.reload_monitor_configuration()?;

        let monitors = self.list_available_monitors()?;
        let monitor = monitors
            .get(monitor_id)
            .ok_or_else(|| WallpaperError::MonitorNotFound(monitor_id.to_string()))?;

        self.set_wallpaper(monitor, wallpaper_path, force)?;

        Ok(())
    }

    fn has_wallpaper(
        &self,
        monitor_path: &HSTRING,
        wallpaper_path: &HSTRING,
    ) -> WallpaperResult<bool> {
        debug!(
            monitor_path = %monitor_path,
            "Checking existing wallpaper for monitor"
        );

        let current_wallpaper_ptr =
            match unsafe { self.desktop_wallpaper.GetWallpaper(monitor_path) } {
                Ok(path) => path,
                Err(e) => {
                    // Treat "unknown" as "not the requested wallpaper" so a transient
                    // COM failure does not stop the cycle from applying it.
                    // Normal state on some shells: apply the wallpaper and let the
                    // comparison succeed next cycle. The engine reports anything that
                    // actually fails to apply.
                    debug!(
                        error = %e,
                        monitor_path = %monitor_path,
                        "Failed to read the current wallpaper; applying anyway"
                    );
                    return Ok(false);
                }
            };

        let current_wallpaper_path = unsafe {
            // SAFETY: `GetWallpaper` returned an owned `LPWSTR`; the guard frees it
            // with `CoTaskMemFree` once `to_hstring` has copied the contents.
            let owned = OwnedCoTaskMemString(current_wallpaper_ptr);
            owned.0.to_hstring()
        };
        // Windows resolves paths case-insensitively, and the shell may return the
        // stored path in a different case than the one that was set. A byte
        // comparison then re-set the wallpaper on every cycle and logged it at INFO.
        let is_same = same_wallpaper_path(
            &wallpaper_path.to_string_lossy(),
            &current_wallpaper_path.to_string_lossy(),
        );

        debug!(
            current = %current_wallpaper_path,
            new = %wallpaper_path,
            is_same = is_same,
            "Wallpaper comparison"
        );

        Ok(is_same)
    }

    fn set_wallpaper(
        &self,
        monitor: &DisplayMonitor,
        wallpaper_path: &Path,
        force: bool,
    ) -> WallpaperResult<()> {
        let wallpaper_path = HSTRING::from(wallpaper_path);
        let device_path = HSTRING::from(monitor.device_path());

        // The path comparison cannot see an in-place theme update (same names, new
        // bytes), and after a daemon restart the engine cannot tell what was applied
        // before it started. `force` is how the engine says it knows the image may
        // differ; the other cycles keep the cheap comparison.
        if !force && self.has_wallpaper(&device_path, &wallpaper_path)? {
            debug!(
                monitor_id = monitor.device_path(),
                wallpaper_path = %wallpaper_path,
                "Wallpaper already set for monitor, skipping"
            );
            return Ok(());
        };

        let applied = unsafe {
            self.desktop_wallpaper
                .SetWallpaper(&device_path, &wallpaper_path)
        };

        match applied {
            Ok(()) => {
                info!(
                    monitor_id = monitor.device_path(),
                    wallpaper_path = %wallpaper_path,
                    "Applied wallpaper"
                );
                Ok(())
            }
            // The engine reports this once per failing set; logging it here as well
            // wrote a record per monitor per cycle.
            Err(e) => Err(WallpaperError::SetWallpaper(e)),
        }
    }

    fn get_current_lock_screen_image() -> DwallResult<Uri> {
        let result = LockScreen::OriginalImageFile()
            .map_err(|e| lock_screen_step("reading the current lock screen image", e))?;

        debug!(path = ?result.DisplayUri(), "Current lock screen image");
        Ok(result)
    }
}

impl WallpaperProvider for WallpaperSetter {
    fn set_monitor_wallpaper(
        &self,
        monitor_id: &str,
        image_path: &Path,
        force: bool,
    ) -> DwallResult<()> {
        self.set_monitor_wallpaper_internal(monitor_id, image_path, force)
    }

    fn set_lock_screen_image(&self, image_path: &Path, force: bool) -> DwallResult<()> {
        Self::set_lock_screen_image_internal(image_path, force)
    }
}

#[cfg(test)]
mod tests {
    use super::same_wallpaper_path;

    #[test]
    fn wallpaper_paths_compare_the_way_windows_does() {
        assert!(same_wallpaper_path(
            r"C:\Themes\Big Sur\jpg\1.JPG",
            r"c:\themes\big sur\jpg\1.jpg"
        ));
        assert!(same_wallpaper_path(r"C:\Themes\1.jpg", r"C:\Themes\1.jpg"));
        assert!(!same_wallpaper_path(r"C:\Themes\1.jpg", r"C:\Themes\2.jpg"));
    }
}
