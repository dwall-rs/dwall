//! Configuration commands

use dwall::config::{ConfigReader, ConfigWriter};
use tauri::State;

use crate::error::DwallSettingsResult;
use crate::filesystem::{validate_theme_ids, validate_theme_roots};
use crate::theme::downloader::ThemeDownloader;
use crate::thumbnail::ThumbnailCache;

#[tauri::command]
pub async fn read_config_file() -> DwallSettingsResult<dwall::Config> {
    let config_path = dwall::DWALL_CONFIG_DIR.join("config.toml");
    // The reader does not log its own parse failures (the daemon would flood its log
    // with them); a command is one user action, so this is where the line belongs.
    ConfigReader::read_from_path(&config_path).map_err(|e| {
        error!(error = %e, path = %config_path.display(), "Failed to read the configuration");
        e.into()
    })
}

#[tauri::command]
pub async fn write_config_file(
    app: tauri::AppHandle,
    downloader: State<'_, ThemeDownloader>,
    thumbnail_cache: State<'_, ThumbnailCache>,
    config: dwall::Config,
) -> DwallSettingsResult<()> {
    // These paths drive recursive filesystem operations, so validate what the
    // renderer sent before persisting it. The validator does not log (the daemon reads
    // through it and has its own retry policy), so this is the one record of a rejected
    // write.
    config.validate().map_err(|e| {
        error!(error = %e, "Rejected an invalid configuration");
        e
    })?;
    validate_theme_roots(&config)?;
    validate_theme_ids(&config)?;

    // Not the whole configuration: it carries the user's coordinates, the proxy
    // address and the profile directory names.
    debug!(
        interval_seconds = config.interval(),
        image_format = ?config.image_format(),
        proxy_configured = config.network().is_some(),
        "Writing config file"
    );
    let config_path = dwall::DWALL_CONFIG_DIR.join("config.toml");
    let writer = ConfigWriter;
    {
        // The engine's stop command does a read-modify-write of the same file; both
        // commands can run concurrently on the async runtime.
        let _guard = crate::config_file::lock();
        writer.write_to_path(&config_path, &config)?;
    }

    // The themes directory may have just moved, and the asset protocol would still be
    // pointing at the old one: without this the library shows nothing until a restart.
    crate::setup::allow_asset_directories(&app, &config);

    // The proxy lives inside the HTTP client, so a changed network setting has to
    // be pushed into it; otherwise it only takes effect after a restart.
    if let Err(e) = downloader.reconfigure(config.network()) {
        warn!(error = %e, "Failed to apply the network configuration to the HTTP client");
    }
    if let Err(e) = thumbnail_cache.reconfigure(config.network()) {
        warn!(error = %e, "Failed to apply the network configuration to the thumbnail client");
    }

    Ok(())
}
