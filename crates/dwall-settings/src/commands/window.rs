//! Window management commands

use std::path::Path;

use dwall::ColorScheme;
use dwall::config::ConfigReader;
use tauri::{AppHandle, Manager, WebviewWindow};

use crate::error::{DwallSettingsError, DwallSettingsResult};
use crate::filesystem::{create_dir_if_missing, validate_directory};
use crate::window::set_color_mode;

#[tauri::command]
pub fn show_window(app: AppHandle, label: &str) -> DwallSettingsResult<()> {
    if let Some(window) = app.get_webview_window(label) {
        window.show()?;
        // Windows computes the maximized frame for a *visible* window. One created with
        // `maximized(true)` while hidden carries the state but is shown at its restored
        // size (measured: 1024x640 instead of the 1488x960 work area), so ask once more
        // after showing: `maximize` issues `SW_MAXIMIZE`, which is what sizes the window
        // against the work area with the taskbar on any edge.
        window.maximize()?;
        window.set_focus()?;
    }
    Ok(())
}

/// Opens a directory with the shell.
///
/// Only existing directories are accepted: `open::that` ultimately falls back to
/// `Start-Process`, so an arbitrary path (e.g. an executable) coming from the
/// renderer would otherwise be executed.
#[tauri::command]
pub async fn open_dir(dir_path: std::borrow::Cow<'_, std::path::Path>) -> DwallSettingsResult<()> {
    if !dir_path.is_dir() {
        return Err(crate::error::DwallSettingsError::Other(format!(
            "Not a directory: {}",
            dir_path.display()
        )));
    }

    open::that(dir_path.as_os_str())?;
    Ok(())
}

/// Opens the configured custom themes directory, creating it first when it is missing.
///
/// A fresh profile has no `customize` folder until one is dropped in, so an "Open
/// folder" action that only accepted an existing directory could never get started.
/// The path comes from the saved configuration (not the renderer) and is validated like
/// every other theme root before anything is created.
#[tauri::command]
pub async fn open_custom_themes_dir() -> DwallSettingsResult<()> {
    let config_path = dwall::DWALL_CONFIG_DIR.join("config.toml");
    let config = ConfigReader::read_from_path(&config_path)?;
    let dir = config.customized_themes_directory();

    ensure_theme_directory(dir).await?;
    open::that(dir.as_os_str())?;
    Ok(())
}

/// Validates a configured theme root and creates it when it does not exist yet.
///
/// An existing non-directory is refused explicitly: `create_dir_if_missing` only
/// checks existence, and `open::that` would launch whatever file is there.
async fn ensure_theme_directory(dir: &Path) -> DwallSettingsResult<()> {
    validate_directory(dir, "customized_themes_directory")?;

    if dir.is_dir() {
        return Ok(());
    }
    if dir.exists() {
        return Err(DwallSettingsError::Other(format!(
            "Not a directory: {}",
            dir.display()
        )));
    }

    create_dir_if_missing(dir).await?;
    Ok(())
}

/// Opens an http(s) URL in the default browser.
///
/// Anything else (local paths, `file:`, custom protocols, `ms-settings:` …) is
/// rejected so the renderer cannot turn this into arbitrary execution.
#[tauri::command]
pub async fn open_url(url: String) -> DwallSettingsResult<()> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(crate::error::DwallSettingsError::Other(format!(
            "Refusing to open non-http(s) URL: {url}"
        )));
    }

    open::that(url)?;
    Ok(())
}

#[tauri::command]
pub async fn open_log_dir() -> DwallSettingsResult<()> {
    open::that(dwall::DWALL_LOG_DIR.as_os_str())?;
    Ok(())
}

/// Paints the window's title bar for `color_mode`.
///
/// `follow_windows_theme` hands the caption back to Windows instead of matching Dwall's
/// background; see [`set_color_mode`](crate::window::set_color_mode) for what each Windows
/// version supports.
#[tauri::command]
pub async fn set_titlebar_color_mode(
    window: WebviewWindow,
    color_mode: ColorScheme,
    follow_windows_theme: bool,
) -> DwallSettingsResult<()> {
    let hwnd = window.hwnd()?;
    set_color_mode(hwnd, color_mode, follow_windows_theme)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testing::ScratchDir;

    #[tokio::test]
    async fn preparing_creates_a_missing_custom_themes_directory() {
        let scratch = ScratchDir::new("custom_themes_open");
        let dir = scratch.join("customize");

        assert!(!dir.exists());
        ensure_theme_directory(&dir).await.unwrap();

        assert!(dir.is_dir());
    }

    #[tokio::test]
    async fn preparing_keeps_an_existing_directory_and_refuses_a_file() {
        let scratch = ScratchDir::new("custom_themes_open_existing");
        ensure_theme_directory(&scratch).await.unwrap();
        assert!(scratch.is_dir());

        let file = scratch.join("theme.toml");
        std::fs::write(&file, "schema = 1").unwrap();
        let error = ensure_theme_directory(&file).await.unwrap_err();

        assert!(error.to_string().contains("Not a directory"), "{error}");
        assert!(file.is_file());
    }

    #[tokio::test]
    async fn preparing_refuses_a_relative_or_traversing_path() {
        let scratch = ScratchDir::new("custom_themes_open_invalid");

        assert!(
            ensure_theme_directory(Path::new("customize"))
                .await
                .is_err()
        );
        assert!(
            ensure_theme_directory(&scratch.join("..").join("customize"))
                .await
                .is_err()
        );
    }
}
