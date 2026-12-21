//! System commands (auto-start, updates, location, process management)

use std::time::Duration;

use tauri::{Manager, Url};
use tauri_plugin_updater::UpdaterExt;

use crate::autostart::AutoStartProvider;
use crate::error::{DwallSettingsError, DwallSettingsResult};
use crate::filesystem::{move_directory, validate_directory};
use crate::network::{HttpClient, MirrorUrlResolver};
use crate::update;

/// How long the updater's manifest fetch and installer download may take.
///
/// The plugin builds its own client and applies a timeout only when one was set, so
/// without this a proxy that completes the handshake and then stops sending leaves
/// `check()` pending for the life of the window: the widget stays on "checking" and
/// refuses to start another check. Thirty seconds would be tight for a large installer
/// on a slow link; the point is to bound the wait, not to tune the transfer.
const UPDATE_TIMEOUT: Duration = Duration::from_secs(60);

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
pub fn check_auto_start() -> DwallSettingsResult<bool> {
    AutoStartProvider::is_enabled()
}

#[tauri::command]
pub fn disable_auto_start() -> DwallSettingsResult<()> {
    AutoStartProvider::disable()
}

#[tauri::command]
pub fn enable_auto_start() -> DwallSettingsResult<()> {
    AutoStartProvider::enable()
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

#[cfg_attr(feature = "typegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "typegen", ts(export))]
#[derive(serde::Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Metadata {
    #[cfg_attr(feature = "typegen", ts(type = "number"))]
    rid: tauri::ResourceId,
    current_version: String,
    version: String,
    body: Option<String>,
}

/// Wraps a URL parse failure, naming what could not be parsed.
fn invalid_url(what: &str, error: &impl std::fmt::Display) -> DwallSettingsError {
    DwallSettingsError::Other(format!("invalid {what} URL: {error}"))
}

#[tauri::command]
pub async fn check_for_updates_cmd<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    http_client: tauri::State<'_, HttpClient>,
    network: Option<dwall::config::Network>,
    timezone: Option<String>,
) -> DwallSettingsResult<Option<Metadata>> {
    // Which kind of network setting is in play, not its value: the mirror template
    // and the proxy address are the user's own configuration.
    debug!(
        proxy_configured = matches!(network, Some(dwall::config::Network::Socks5 { .. })),
        mirror_configured = matches!(
            network,
            Some(dwall::config::Network::GitHubMirrorTemplate(_))
        ),
        "Checking for updates"
    );

    // Which release exists is always GitHub's answer, for both channels: the release
    // list is the only thing that knows whether a newer version is published, and it
    // answers from `api.github.com` even where the release assets are unreachable. A
    // stable build is only offered a stable release from that list, a pre-release build
    // the newest release that is genuinely newer (see `crate::update`).
    let current_version = webview.package_info().version.clone();
    let Some(release) = update::release_source(
        &http_client,
        &current_version,
        current_version.pre.is_empty(),
    )
    .await?
    else {
        return Ok(None);
    };
    let tag = release.tag.as_str();

    // Only the download moves. The time zone decides its host, and a configured proxy or
    // mirror outranks it: both exist to make GitHub reachable, so neither is bypassed.
    let source = update::update_source(timezone.as_deref(), network.as_ref());
    let endpoint = update::manifest_endpoint(source, tag, &release.github_manifest);

    let url = MirrorUrlResolver::resolve(network.as_ref(), &endpoint).await;

    // A mirror template the user typed is the only way these can be invalid, so the
    // message keeps the parse error instead of flattening it to "invalid URL".
    let endpoint = Url::parse(&url)
        .inspect_err(|&e| error!(error = ?e, "Failed to parse endpoint URL"))
        .map_err(|e| invalid_url("endpoint", &e))?;

    let mut builder = webview
        .updater_builder()
        .endpoints(vec![endpoint])?
        .timeout(UPDATE_TIMEOUT);

    if let Some(dwall::config::Network::Socks5 { host, port }) = &network {
        let proxy = Url::parse(&format!("socks5h://{host}:{port}"))
            .inspect_err(|&e| error!(error = ?e, "Failed to parse proxy URL"))
            .map_err(|e| invalid_url("proxy", &e))?;
        builder = builder.proxy(proxy);
    }

    match builder.build()?.check().await.inspect_err(|e| {
        error!(
            error = %crate::error::redact_urls(&e.to_string()),
            "Failed to check update"
        );
    })? {
        None => Ok(None),
        Some(mut update) => {
            // The manifest names its installer, but not always in a way that can be
            // used: `tauri-action` writes an `releases/assets/<id>` URL when the
            // release was not the newest stable one, and that id addresses no file on
            // either host. The release list reported the installer's name, so the URL
            // is rebuilt from it, on the host that was chosen.
            let download_url = update::installer_endpoint(
                source,
                tag,
                release.installer.as_deref(),
                update.download_url.as_str(),
            );

            let download_url = MirrorUrlResolver::resolve(network.as_ref(), &download_url).await;

            update.download_url = download_url
                .parse()
                .inspect_err(|e| error!(error = ?e, "Failed to parse download URL"))
                .map_err(|e| invalid_url("download", &e))?;

            // The host alone, never the whole URL: a private mirror can embed a
            // token in it, and the log file is one click away in the settings window.
            info!(
                version = update.version,
                date = ?update.date,
                host = update.download_url.host_str().unwrap_or("<none>"),
                proxy = update.proxy.as_ref().map(|p| p.as_str()),
                "Update available"
            );

            let metadata = Metadata {
                current_version: update.current_version.clone(),
                version: update.version.clone(),
                body: update.body.clone(),
                rid: webview.resources_table().add(update),
            };

            debug!(rid = metadata.rid, "Update metadata generated");
            Ok(Some(metadata))
        }
    }
}
