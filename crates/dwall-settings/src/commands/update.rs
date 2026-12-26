//! Update-check command: which release exists and where its installer comes from.
//!
//! Release selection (`crate::update::release_source`) and host choice
//! (`update_source`) stay in `crate::update`; this module owns the command, its
//! deadline and the metadata it returns to the window.

use std::future::Future;
use std::time::Duration;

use tauri::{Manager, Url};
use tauri_plugin_updater::UpdaterExt;

use crate::error::{DwallSettingsError, DwallSettingsResult};
use crate::network::{HttpClient, MirrorUrlResolver};
use crate::update;

/// Total budget for the pre-download check.
///
/// The GitHub release list, the manifest fetch, the tag/version assertion and adding
/// the update resource all share one deadline. Without it the only bound was each
/// connect or idle read, so a server that kept sending bytes (or several slow answers
/// in a row) left the window stuck on "checking" — the UI refuses another check and
/// has no cancel. The check reads only metadata; 45 s leaves room for a slow API while
/// still being a wait the user can notice.
const CHECK_DEADLINE: Duration = Duration::from_secs(45);

/// Budget for downloading the installer.
///
/// The check reads a few kilobytes; the installer is tens of megabytes on a slow link,
/// so it gets its own, much wider deadline instead of the check's. The updater builder's
/// timeout does not carry over to the `Update` it returns, so the deadline has to be set
/// on the update resource the window later downloads through.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);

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
/// The About section used to repeat `update_source`'s rule in TypeScript and treated an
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

    within_deadline(
        CHECK_DEADLINE,
        check_for_update(&webview, &http_client, network, timezone),
    )
    .await
}

/// The body of the command, without the total deadline; [`within_deadline`] bounds it.
async fn check_for_update<R: tauri::Runtime>(
    webview: &tauri::Webview<R>,
    http_client: &HttpClient,
    network: Option<dwall::config::Network>,
    timezone: Option<String>,
) -> DwallSettingsResult<Option<Metadata>> {
    // Which release exists is always GitHub's answer, for both channels: the release
    // list is the only thing that knows whether a newer version is published, and it
    // answers from `api.github.com` even where the release assets are unreachable. A
    // stable build is only offered a stable release from that list, a pre-release build
    // the newest release that is genuinely newer (see `crate::update`).
    let current_version = webview.package_info().version.clone();
    let Some(release) = update::release_source(
        http_client,
        &current_version,
        current_version.pre.is_empty(),
    )
    .await?
    else {
        return Ok(None);
    };
    let tag = release.tag.as_str();

    // Only the download moves. The time zone decides its host, and a configured proxy or
    // a usable https release-asset template outranks it: both exist to make GitHub
    // reachable, so neither is bypassed. An unusable template is ignored by the
    // resolver and does not count as a route.
    let source = update::update_source(timezone.as_deref(), network.as_ref());
    let endpoint = update::manifest_endpoint(source, tag, &release.github_manifest);

    let url = MirrorUrlResolver::resolve(network.as_ref(), &endpoint).await;

    // A mirror template the user typed is the only way these can be invalid, so the
    // message keeps the parse error instead of flattening it to "invalid URL".
    let endpoint = Url::parse(&url)
        .inspect_err(|&e| error!(error = ?e, "Failed to parse endpoint URL"))
        .map_err(|e| invalid_url("endpoint", &e))?;

    // The total check deadline bounds the manifest request; the builder timeout is not
    // set because it would not carry over to the returned `Update` (see DOWNLOAD_TIMEOUT).
    let mut builder = webview.updater_builder().endpoints(vec![endpoint])?;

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
            // The release list chose a tag; the plugin chose what to offer from the
            // manifest's own version field. They must name the same release: a manifest
            // for another version must not be offered under this tag. With
            // `requireSignedVersion` the signature also has to name this version, but
            // that is checked only at download time; reject the mismatch here instead
            // of presenting it as an update.
            if !update::manifest_matches_tag(tag, &update.version) {
                error!(
                    tag = tag,
                    manifest_version = %update.version,
                    "Update manifest version does not match the selected release tag"
                );
                return Err(DwallSettingsError::Other(format!(
                    "update manifest version {} does not match release tag {tag}",
                    update.version
                )));
            }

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

            // The download runs after this command returns, so the check's deadline
            // cannot bound it; give the returned update its own, wider one.
            update.timeout = Some(DOWNLOAD_TIMEOUT);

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

/// Runs `future` under one total deadline, mapping expiry to a typed timeout error.
async fn within_deadline<T>(
    deadline: Duration,
    future: impl Future<Output = DwallSettingsResult<T>>,
) -> DwallSettingsResult<T> {
    match tokio::time::timeout(deadline, future).await {
        Ok(result) => result,
        Err(_) => {
            error!(
                deadline_seconds = deadline.as_secs(),
                "Update check timed out"
            );
            Err(DwallSettingsError::UpdateCheckTimedOut)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_stalled_check_hits_its_total_deadline() {
        let stalled = std::future::pending::<DwallSettingsResult<()>>();
        let error = within_deadline(Duration::from_millis(20), stalled)
            .await
            .expect_err("a future that never resolves must time out");
        assert!(matches!(error, DwallSettingsError::UpdateCheckTimedOut));
    }

    #[tokio::test]
    async fn a_fast_check_is_not_affected_by_the_deadline() {
        let value = within_deadline(Duration::from_secs(1), async {
            Ok::<u8, DwallSettingsError>(7)
        })
        .await
        .expect("a fast future returns its value");
        assert_eq!(value, 7);
    }

    #[test]
    fn the_update_check_has_a_total_deadline_and_a_wider_download_one() {
        assert!(CHECK_DEADLINE < DOWNLOAD_TIMEOUT);
    }

    /// The updater must verify that the signature names the version the manifest
    /// announces; without this opt-in the signed-version comparison is skipped.
    #[test]
    fn the_updater_requires_a_signed_version() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../../tauri.conf.json")).unwrap();

        assert_eq!(config["plugins"]["updater"]["requireSignedVersion"], true);
    }
}
