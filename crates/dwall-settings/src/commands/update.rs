//! Update-check command: which release exists and where its installer comes from.
//!
//! Release selection (`crate::update::release_source`) and host choice
//! (`update_source`) stay in `crate::update`; this module owns the command, its
//! timeout and the metadata it returns to the window.

use std::time::Duration;

use tauri::{Manager, Url};
use tauri_plugin_updater::UpdaterExt;

use crate::error::{DwallSettingsError, DwallSettingsResult};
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

/// The release-notes page for the host this machine's updates come from.
///
/// The About section used to repeat `update_source§'s rule in TypeScript and treated an
/// empty mirror template as a configured route to GitHub. The rule is answered only
/// here now, so the changelog link and the installer always name the same host.
#[tauri::command]
pub fn update_changelog_url(
    network: Option<dwall::config::Network>,
    timezone: Option<String>,
) -> String {
    update::changelog_url(update::update_source(timezone.as_deref(), network.as_ref())).to_string()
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
