//! System commands that act on the machine: the Windows locale, the location
//! permission prompt, the theme-directory move, and opening Windows' own privacy
//! settings.

use crate::error::{DwallSettingsError, DwallSettingsResult};
use crate::filesystem::{move_directory, validate_directory};

/// The Windows user locale as a BCP-47 tag (for example `zh-CN`).
///
/// The webview can report `en-US` even on a Chinese system, so the frontend's
/// `navigator.language` is not a reliable default. This command asks Windows for the
/// user's locale before the language has been chosen explicitly. Returning `None` on
/// failure keeps the caller from replacing a supported browser locale with English.
#[tauri::command]
pub fn get_system_locale() -> Option<String> {
    #[cfg(windows)]
    {
        use windows::Win32::Globalization::GetUserDefaultLocaleName;

        /// `LOCALE_NAME_MAX_LENGTH` from winnls.h.
        const LOCALE_NAME_MAX_LENGTH: usize = 85;

        let mut name = [0u16; LOCALE_NAME_MAX_LENGTH];
        let length = unsafe { GetUserDefaultLocaleName(&mut name) };
        let length = usize::try_from(length).unwrap_or(0);
        if length > 1 {
            return Some(String::from_utf16_lossy(&name[..length - 1]));
        }
    }

    None
}

#[tauri::command]
pub async fn request_location_permission() -> DwallSettingsResult<()> {
    // `RequestAccessAsync` can show the system location prompt, so keep it off the
    // main thread.
    tauri::async_runtime::spawn_blocking(|| -> DwallSettingsResult<()> {
        use dwall::solar::PositionProvider;

        dwall::platform::Positioner::new()
            .check_location_permission()
            .map_err(Into::into)
    })
    .await
    .map_err(|e| crate::error::DwallSettingsError::Other(e.to_string()))?
}

#[tauri::command]
pub async fn move_directory_cmd(
    source: std::path::PathBuf,
    destination: std::path::PathBuf,
) -> DwallSettingsResult<()> {
    let result: DwallSettingsResult<()> = async {
        validate_directory(&source, "source")?;
        validate_directory(&destination, "destination")?;
        move_directory(source.clone(), destination.clone())
            .await
            .map_err(DwallSettingsError::from)
    }
    .await;

    match &result {
        Ok(()) => debug!(
            source = %source.display(),
            destination = %destination.display(),
            "Moved the themes directory"
        ),
        // The renderer shows a toast, and that toast used to be the only trace: the log
        // file, which outlives the window, had nothing about a failed move.
        Err(e) => error!(
            error = %e,
            source = %source.display(),
            destination = %destination.display(),
            "Failed to move the themes directory"
        ),
    }

    result
}

#[tauri::command]
pub async fn open_privacy_location_settings() -> DwallSettingsResult<()> {
    open::that("ms-settings:privacy-location")?;
    Ok(())
}
