//! Which release an update check looks at, and where its bytes come from.
//!
//! A stable build asks for `releases/latest`, an endpoint GitHub keeps free of
//! pre-releases, so it can only ever be offered a stable version. A pre-release build
//! cannot use that: it has to list the releases and pick the newest version that is
//! really newer than the one running. A stable release wins over a pre-release of the
//! same or a newer base (`0.3.0` over `0.3.0-alpha.1`), which is what moves a tester
//! back onto the stable channel as soon as one exists; only when no stable release is
//! newer does a newer pre-release get offered. Nothing is ever selected that is not
//! strictly newer, so a build can never be pushed backwards.
//!
//! Which version exists is always answered by GitHub, for every region and every
//! channel. Only the download follows the machine: an `Asia/Shanghai` build with no
//! SOCKS5 proxy and no usable mirror template (https, with `<owner>`, `<repo>` and
//! `<asset>`) fetches the signed manifest and the installer from the GitCode mirror
//! instead, because GitHub's release assets are throttled or unreachable there. A
//! configured proxy or usable template is the user's own answer to the same problem,
//! so it wins over the time zone.
//!
//! The mirror is only ever a *host*, never a source of truth: it carries the same
//! signed installer, and the signature is what decides whether an update is installed.

use std::time::Duration;

use semver::Version;
use serde::Deserialize;

use crate::error::{DwallSettingsError, DwallSettingsResult};
use crate::network::{HttpClient, mirror_template_is_https, template_serves_release_assets};

/// Updater manifest attached to every release; without it a release cannot be
/// installed by the updater, so it is not a candidate.
const UPDATER_MANIFEST: &str = "latest.json";

/// Release list used by pre-release builds.
const RELEASES_API: &str = "https://api.github.com/repos/dwall-rs/dwall/releases?per_page=30";

/// Total budget for the GitHub release-list fetch.
///
/// The HTTP client bounds the connect and each idle read, so a server that keeps
/// trickling bytes could otherwise hold this first stage open for as long as it likes.
/// This wraps the whole fetch (headers and body) in one deadline.
const RELEASE_LIST_DEADLINE: Duration = Duration::from_secs(20);

/// The time zone whose machines download from the GitCode mirror.
pub const GITCODE_TIMEZONE: &str = "Asia/Shanghai";

/// GitCode's copy of this repository's release assets, addressed by tag.
///
/// A repository of its own, not the source mirror: GitCode refuses releases on an image
/// mirror, and keeping published assets apart from the code is worth doing anyway. Every
/// asset of a release is published here, including a `latest.json` whose installer URLs
/// name this host, so a download that starts here stays here.
pub const GITCODE_MANIFEST_BASE: &str =
    "https://gitcode.com/dwall-rs/dwall-release/releases/download";

/// Where the installer of an update is downloaded from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateSource {
    Github,
    Gitcode,
}

/// Release notes for the GitHub releases.
const GITHUB_RELEASES_URL: &str = "https://github.com/dwall-rs/dwall/releases";

/// Release notes for the GitCode release mirror the installer comes from in `Asia/Shanghai`.
const GITCODE_RELEASES_URL: &str = "https://gitcode.com/dwall-rs/dwall-release/releases";

/// The release-notes page for `source`.
///
/// Derived from the very same [`update_source`] choice as the download host, so the link
/// the About section opens and the host the installer comes from cannot disagree.
pub fn changelog_url(source: UpdateSource) -> &'static str {
    match source {
        UpdateSource::Github => GITHUB_RELEASES_URL,
        UpdateSource::Gitcode => GITCODE_RELEASES_URL,
    }
}

/// Which host a machine downloads from, given its time zone and network settings.
///
/// A SOCKS5 proxy and a mirror template are both configured to reach GitHub, so
/// either one keeps the download on GitHub: routing it through GitCode would ignore
/// the very setting that made GitHub usable. Only a machine with neither usable
/// route, in `Asia/Shanghai`, is moved. A template that is not an `https` URL, or
/// that lacks `<owner>`, `<repo>` or `<asset>`, is not usable for an update: the
/// resolver ignores an insecure template (host-only warning) and falls back to the
/// GitHub URL for one that cannot express a release asset. It is treated like an
/// empty template here.
///
/// The time zone is matched case-insensitively and ignoring surrounding whitespace,
/// because it arrives as a string from the webview's `Intl` implementation.
pub fn update_source(
    timezone: Option<&str>,
    network: Option<&dwall::config::Network>,
) -> UpdateSource {
    // Only a route that can actually reach GitHub counts. `GitHubMirrorTemplate("")` is
    // the "mirror selected, nothing typed yet" state the window starts in, and
    // `MirrorUrlResolver` treats it as no mirror at all; neither is a template that is
    // not an https URL — the resolver ignores it rather than send unverified downloads
    // over plain http. A template without `<owner>`, `<repo>` and `<asset>` cannot serve
    // a release asset either: the resolver falls back to the direct GitHub URL for
    // releases. Counting any of them here sent a Shanghai machine to GitHub — the host
    // the fallback exists to avoid — while the settings row showed the mirror as
    // selected.
    let github_route = match network {
        Some(dwall::config::Network::Socks5 { .. }) => true,
        Some(dwall::config::Network::GitHubMirrorTemplate(template)) => {
            !template.trim().is_empty()
                && mirror_template_is_https(template)
                && template_serves_release_assets(template)
        }
        None => false,
    };
    if github_route {
        return UpdateSource::Github;
    }

    match timezone.map(str::trim) {
        Some(timezone) if timezone.eq_ignore_ascii_case(GITCODE_TIMEZONE) => UpdateSource::Gitcode,
        _ => UpdateSource::Github,
    }
}

/// Upper bound for the release list.
///
/// Thirty releases are a few hundred kilobytes of JSON; anything far beyond that is
/// not this endpoint and should not be buffered.
const RELEASES_API_MAX_BYTES: usize = 4 * 1024 * 1024;

/// One release, reduced to what choosing an update needs.
#[derive(Debug, Clone, Deserialize)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub assets: Vec<Asset>,
}

/// One downloadable file of a release.
#[derive(Debug, Clone, Deserialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
}

impl Release {
    /// Name of the release's Windows installer, when it published one.
    ///
    /// The name is what the release list reports, not something the manifest's URL can
    /// be trusted for: `tauri-action` writes `releases/assets/<id>` into a manifest
    /// built for a release that was not the newest stable one, and that id names no
    /// file a mirror could serve.
    pub fn installer_asset(&self) -> Option<&str> {
        self.assets
            .iter()
            .map(|asset| asset.name.as_str())
            .find(|name| name.ends_with("-setup.exe"))
    }

    /// Version of the release, when its tag is one (`v0.3.0-alpha.1`).
    ///
    /// Tags that are not versions (the `nightly` release, for instance) return `None`
    /// rather than being guessed at.
    pub fn version(&self) -> Option<Version> {
        self.tag_name
            .strip_prefix('v')
            .unwrap_or(&self.tag_name)
            .parse()
            .ok()
    }

    /// URL of the release's updater manifest, when it published one.
    pub fn updater_manifest(&self) -> Option<&str> {
        self.assets
            .iter()
            .find(|asset| asset.name == UPDATER_MANIFEST)
            .map(|asset| asset.browser_download_url.as_str())
    }
}

/// Picks the release a pre-release build should update to.
///
/// `None` means "nothing newer": every entry is a draft, not a version, missing its
/// updater manifest, or not newer than `current` by semver precedence.
pub fn select_release<'a>(current: &Version, releases: &'a [Release]) -> Option<&'a Release> {
    select_from(current, releases, false)
}

/// Picks the release a stable build should update to.
///
/// A stable build is never offered a pre-release, whichever release happens to carry a
/// newer version: the stable channel means stable, and moving someone onto a test build
/// is not an update.
pub fn select_stable_release<'a>(
    current: &Version,
    releases: &'a [Release],
) -> Option<&'a Release> {
    select_from(current, releases, true)
}

/// The shared body of both selections: the newest stable release, or else the newest
/// pre-release when `stable_only` is off.
fn select_from<'a>(
    current: &Version,
    releases: &'a [Release],
    stable_only: bool,
) -> Option<&'a Release> {
    let mut stable: Option<(Version, &Release)> = None;
    let mut prerelease: Option<(Version, &Release)> = None;

    for release in releases {
        if release.draft || release.updater_manifest().is_none() {
            continue;
        }

        let Some(version) = release.version() else {
            continue;
        };
        // By precedence, not `Version`'s total `Ord`: build metadata takes no part in a
        // version's precedence (semver 10), so `0.3.0+build` is the same release as
        // `0.3.0`, and comparing the two with `<=` would offer it as an update forever.
        if version.cmp_precedence(current).is_le() {
            continue;
        }

        // The channel is a property of the version, not of GitHub's flag: a release
        // tagged `v0.4.0-alpha.1` whose checkbox was left unticked is still a
        // pre-release, and treating it as stable let it beat the real stable release.
        let is_prerelease = !version.pre.is_empty();
        if release.prerelease != is_prerelease {
            debug!(
                tag = %release.tag_name,
                flag = release.prerelease,
                "GitHub's prerelease flag disagrees with the tag; following the tag"
            );
        }

        if is_prerelease {
            // A stable build is only ever offered stable releases.
            if stable_only {
                continue;
            }
            // And a pre-release build only moves along its own base: 0.3.0-beta.6 goes
            // to 0.3.0-beta.7, never to 0.4.0-alpha.1. A pre-release of another base is
            // a different line of development, not a step forward on this one, and
            // offering it dragged people onto a build they never opted into.
            if (version.major, version.minor, version.patch)
                != (current.major, current.minor, current.patch)
            {
                continue;
            }
            if prerelease
                .as_ref()
                .is_none_or(|(best, _)| version.cmp_precedence(best).is_gt())
            {
                prerelease = Some((version, release));
            }
        } else if stable
            .as_ref()
            .is_none_or(|(best, _)| version.cmp_precedence(best).is_gt())
        {
            // A stable release of this base or a newer one: leaving the pre-release
            // channel once the real release lands is the point of the channel.
            stable = Some((version, release));
        }
    }

    // Stable first, always: 0.3.0 beats the 0.3.0-beta.7 it replaces, and a 0.3.1 that
    // already exists beats both. Only when no release has landed does a pre-release
    // remain the answer.
    stable.or(prerelease).map(|(_, release)| release)
}

/// The release a build should update to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseSource {
    /// Its tag, which addresses its assets on either host.
    pub tag: String,
    /// Its updater manifest, as GitHub publishes it.
    pub github_manifest: String,
    /// Its Windows installer, when the release list named one.
    ///
    /// Kept beside the manifest because the manifest's own URL is not reliable: see
    /// [`Release::installer_asset`].
    pub installer: Option<String>,
}

/// Chooses the release `current` should move to.
///
/// The release list is always GitHub's, for both channels and every region: it is the
/// only thing that knows which version exists, and `api.github.com` answers that
/// question inside mainland China even when the release assets do not. Only the
/// download is moved to a mirror, afterwards.
///
/// `Ok(None)` means the build is up to date; an error is reported to the caller rather
/// than being turned into "up to date", because a rate-limited or unreachable API is
/// not evidence that no update exists. The whole fetch shares a total deadline; an
/// expiry is `UpdateCheckTimedOut`, never `Ok(None)`.
pub async fn release_source(
    http_client: &HttpClient,
    current: &Version,
    stable: bool,
) -> DwallSettingsResult<Option<ReleaseSource>> {
    release_source_within(
        RELEASES_API,
        http_client,
        current,
        stable,
        RELEASE_LIST_DEADLINE,
    )
    .await
}

/// [`release_source`] against an endpoint with an explicit deadline, for tests too.
async fn release_source_within(
    endpoint: &str,
    http_client: &HttpClient,
    current: &Version,
    stable: bool,
    deadline: Duration,
) -> DwallSettingsResult<Option<ReleaseSource>> {
    match tokio::time::timeout(
        deadline,
        release_source_from(endpoint, http_client, current, stable),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => {
            error!(
                deadline_ms = deadline.as_millis() as u64,
                "Timed out fetching the release list"
            );
            Err(DwallSettingsError::UpdateCheckTimedOut)
        }
    }
}

/// [`release_source`] against an arbitrary releases endpoint.
///
/// Split out so a test can point the check at a local server: `api.github.com`
/// needs the network and a rate limit to exercise the error paths.
async fn release_source_from(
    endpoint: &str,
    http_client: &HttpClient,
    current: &Version,
    stable: bool,
) -> DwallSettingsResult<Option<ReleaseSource>> {
    let body = http_client
        .get_text(endpoint, RELEASES_API_MAX_BYTES)
        .await?;

    let releases: Vec<Release> = serde_json::from_str(&body).map_err(|e| {
        error!(error = %e, "Failed to parse the release list");
        DwallSettingsError::Other(format!("release list is not valid JSON: {e}"))
    })?;

    let selected = if stable {
        select_stable_release(current, &releases)
    } else {
        select_release(current, &releases)
    };

    let source = selected.and_then(|release| {
        Some(ReleaseSource {
            github_manifest: release.updater_manifest()?.to_owned(),
            installer: release.installer_asset().map(str::to_owned),
            tag: release.tag_name.clone(),
        })
    });

    match &source {
        Some(source) => info!(
            version = %current,
            tag = %source.tag,
            stable = stable,
            "Newer release found"
        ),
        None => info!(version = %current, stable = stable, "No newer release"),
    }

    Ok(source)
}

/// Where the updater manifest of a release is fetched from.
///
/// The mirror publishes the same signed file under the same tag, so the choice is a URL
/// rewrite, and the check never asks GitCode which release exists: GitCode's release API
/// answers 429 under its shared anonymous quota, and nothing here needs it.
///
/// The tag is the one `release_source` selected from GitHub's list, so both hosts are
/// asked for the release that was actually chosen rather than for whatever either of
/// them considers newest.
pub fn manifest_endpoint(source: UpdateSource, tag: &str, github_manifest: &str) -> String {
    match source {
        UpdateSource::Gitcode => format!("{GITCODE_MANIFEST_BASE}/{tag}/{UPDATER_MANIFEST}"),
        UpdateSource::Github => retag_manifest_url(github_manifest, tag),
    }
}

/// Where the installer named by an updater manifest is fetched from.
///
/// The manifest's signature covers the file, never its URL, so the URL is rebuilt
/// against whichever host was chosen: the same bytes are fetched and the same signature
/// is checked against them afterwards.
///
/// `asset` is the installer name the release list reported, and it is what the URL is
/// built from. The manifest cannot supply it: a release that was not the newest *stable*
/// one when it was built carries `releases/assets/<id>`, whose last segment is a
/// database id rather than a file name. Rebuilding from that id would hand the updater a
/// URL that names nothing on either host.
///
/// Without a name — the release published no installer this client recognises — the
/// manifest's own URL is kept, and the signature check decides whether it is usable.
pub fn installer_endpoint(
    source: UpdateSource,
    tag: &str,
    asset: Option<&str>,
    url: &str,
) -> String {
    let Some(asset) = asset else {
        return url.to_owned();
    };

    match source {
        UpdateSource::Gitcode => format!("{GITCODE_MANIFEST_BASE}/{tag}/{asset}"),
        UpdateSource::Github => crate::network::github_release_asset_url(tag, asset),
    }
}

/// Points an updater manifest's asset URL at the release the manifest came from.
///
/// `tauri-action` writes every manifest with the `releases/latest/download/<asset>`
/// route, which only resolves while that release is the newest *stable* one: for a
/// pre-release it asks the newest stable release for an asset it does not have, and the
/// install fails with 404. The manifest's signature covers the file, not the URL, so
/// naming the release's own tag is enough to fetch the very bytes that were signed.
pub fn retag_manifest_url(url: &str, tag: &str) -> String {
    url.replace(
        "/releases/latest/download/",
        &format!("/releases/download/{tag}/"),
    )
}

/// Whether an updater manifest's announced version is the release tag the check selected.
///
/// The release list chooses the tag; the updater plugin chooses what to offer from the
/// manifest's own `version` field. `requireSignedVersion` also makes the signature's
/// trusted comment name that version — but the check must not pair one release's tag
/// with another release's manifest version while both are current only by convention.
/// Compare them explicitly and reject a mismatch instead of offering that update.
pub fn manifest_matches_tag(tag: &str, manifest_version: &str) -> bool {
    let tagged = tag.strip_prefix('v').unwrap_or(tag);
    let announced = manifest_version.trim_start_matches('v');
    match (Version::parse(tagged), Version::parse(announced)) {
        (Ok(tagged), Ok(manifest)) => tagged == manifest,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::network::testing::{TestServer, response};

    fn release(tag: &str, prerelease: bool) -> Release {
        Release {
            tag_name: tag.to_string(),
            prerelease,
            draft: false,
            assets: vec![
                Asset {
                    name: format!(
                        "Dwall.Settings_{}_x64-setup.exe",
                        tag.trim_start_matches('v')
                    ),
                    browser_download_url: format!("https://example.test/{tag}/installer.exe"),
                },
                Asset {
                    name: UPDATER_MANIFEST.to_string(),
                    browser_download_url: format!("https://example.test/{tag}/{UPDATER_MANIFEST}"),
                },
            ],
        }
    }

    fn version(text: &str) -> Version {
        Version::parse(text).expect("test version")
    }

    fn selected(current: &str, releases: &[Release]) -> Option<String> {
        select_release(&version(current), releases)
            .and_then(Release::version)
            .map(|v| v.to_string())
    }

    #[test]
    fn a_newer_prerelease_is_offered() {
        let releases = [
            release("v0.3.0-alpha.2", true),
            release("v0.3.0-alpha.1", true),
            release("v0.3.0-alpha.0", true),
            release("v0.2.5", false),
        ];

        assert_eq!(
            selected("0.3.0-alpha.0", &releases),
            Some("0.3.0-alpha.2".to_string())
        );
    }

    #[test]
    fn a_stable_release_wins_over_a_newer_prerelease() {
        let releases = [
            release("v0.4.0-alpha.0", true),
            release("v0.3.1", false),
            release("v0.3.0", false),
        ];

        // Leaving the pre-release channel for a released build is the point, even when
        // a pre-release of a higher base exists.
        assert_eq!(
            selected("0.3.0-alpha.2", &releases),
            Some("0.3.1".to_string())
        );
    }

    /// The release channel is decided by the semver tag, not by GitHub's checkbox: a
    /// pre-release tag mislabeled as stable must not beat a real stable release.
    #[test]
    fn a_mislabeled_prerelease_does_not_beat_a_stable_release() {
        let releases = [release("v0.4.0-alpha.0", false), release("v0.3.1", false)];

        assert_eq!(
            selected("0.3.0-alpha.2", &releases),
            Some("0.3.1".to_string())
        );
    }

    #[test]
    fn the_newest_stable_wins_when_several_exist() {
        let releases = [release("v0.3.0", false), release("v0.3.1", false)];

        assert_eq!(
            selected("0.3.0-alpha.0", &releases),
            Some("0.3.1".to_string())
        );
    }

    /// The reported case: 0.2.10 is installed, 0.3.0-beta.6 is out, and nothing is
    /// offered. A stable build stays on the stable channel, however much newer the
    /// pre-release's base is.
    #[test]
    fn a_stable_build_is_not_moved_onto_a_newer_base_prerelease() {
        let releases = [release("v0.3.0-beta.6", true), release("v0.2.10", false)];

        assert_eq!(
            select_stable_release(&version("0.2.10"), &releases)
                .and_then(Release::version)
                .map(|v| v.to_string()),
            None
        );
        // And once the release they are waiting for lands, it is offered.
        let released = [
            release("v0.3.0-beta.6", true),
            release("v0.3.0", false),
            release("v0.2.10", false),
        ];
        assert_eq!(
            select_stable_release(&version("0.2.10"), &released)
                .and_then(Release::version)
                .map(|v| v.to_string()),
            Some("0.3.0".to_string())
        );
    }

    /// A pre-release moves along its own base only: 0.3.0-beta.6 → 0.3.0-beta.7. A
    /// pre-release of a different base is another line of development, not a step
    /// forward on this one.
    #[test]
    fn a_prerelease_stays_on_its_own_base() {
        let other_base = [release("v0.4.0-alpha.1", true)];
        assert_eq!(selected("0.3.0-beta.6", &other_base), None);

        let same_base = [
            release("v0.3.0-beta.7", true),
            release("v0.3.0-beta.6", true),
        ];
        assert_eq!(
            selected("0.3.0-beta.6", &same_base),
            Some("0.3.0-beta.7".to_string())
        );
    }

    /// The channel's whole point, spelled out in one list: with 0.3.0-beta.7 and 0.3.0
    /// both out, a 0.3.0-beta.6 install takes the release; with only beta.7 out, it
    /// takes beta.7; and a 0.3.1 that exists outranks both.
    #[test]
    fn a_prerelease_leaves_its_channel_as_soon_as_the_release_lands() {
        let both = [release("v0.3.0-beta.7", true), release("v0.3.0", false)];
        assert_eq!(
            selected("0.3.0-beta.6", &both),
            Some("0.3.0".to_string()),
            "a released build beats the pre-release it replaces"
        );

        let only_prerelease = [release("v0.3.0-beta.7", true)];
        assert_eq!(
            selected("0.3.0-beta.6", &only_prerelease),
            Some("0.3.0-beta.7".to_string())
        );

        let newer_release = [
            release("v0.3.0-beta.7", true),
            release("v0.3.0", false),
            release("v0.3.1", false),
        ];
        assert_eq!(
            selected("0.3.0-beta.6", &newer_release),
            Some("0.3.1".to_string()),
            "a newer release still outranks the one of this base"
        );
    }

    #[test]
    fn nothing_is_offered_when_nothing_is_newer() {
        let releases = [
            release("v0.3.0-alpha.2", true),
            release("v0.2.5", false),
            release("v0.2.4", false),
        ];

        assert_eq!(selected("0.3.0-alpha.2", &releases), None);
        // A pre-release is never a downgrade target for a newer stable build either.
        assert_eq!(selected("0.3.0", &releases), None);
    }

    /// Equal and older versions are not updates, and semver ignores build metadata:
    /// 0.3.0+build is the same release as 0.3.0, so it must not be offered.
    #[test]
    fn update_select_release_ignores_equal_and_older_versions() {
        let releases = [
            release("v0.3.0", false),
            release("v0.3.0+build", false),
            release("v0.2.9", false),
        ];

        assert_eq!(selected("0.3.0", &releases), None);
        assert_eq!(selected("0.3.0+build.7", &releases), None);

        // The same list with one genuinely newer release still offers it, so the
        // assertions above cannot pass by the selection never working.
        let with_newer = [
            release("v0.3.0+build", false),
            release("v0.2.9", false),
            release("v0.3.1", false),
        ];
        assert_eq!(selected("0.3.0", &with_newer), Some("0.3.1".to_string()));
    }

    /// The tag is read as a version when it is one, with or without the leading v;
    /// a non-version tag and a two-part version are rejected rather than guessed at.
    #[test]
    fn release_version_reads_the_tag_only_when_it_is_a_version() {
        assert_eq!(release("v1.2.3", false).version(), Some(version("1.2.3")));
        assert_eq!(release("1.2.3", false).version(), Some(version("1.2.3")));
        assert_eq!(release("nightly", true).version(), None);
        assert_eq!(release("v1.2", false).version(), None);
    }

    #[test]
    fn drafts_tags_that_are_not_versions_and_releases_without_a_manifest_are_ignored() {
        let mut draft = release("v0.5.0", false);
        draft.draft = true;
        let mut no_manifest = release("v0.4.0", false);
        no_manifest.assets.clear();
        let releases = [
            draft,
            no_manifest,
            release("nightly", true),
            release("v0.3.0-alpha.3", true),
        ];

        assert_eq!(
            selected("0.3.0-alpha.2", &releases),
            Some("0.3.0-alpha.3".to_string())
        );
    }

    /// The manifest `tauri-action` published for `v0.3.0-alpha.2` names its installer
    /// under the `latest` route, which sends the download to the newest stable release.
    #[test]
    fn a_manifest_asset_url_is_pointed_back_at_its_own_release() {
        let manifest_url = "https://github.com/dwall-rs/dwall/releases/latest/download/Dwall.Settings_0.3.0-alpha.2_x64-setup.exe";

        assert_eq!(
            retag_manifest_url(manifest_url, "v0.3.0-alpha.2"),
            "https://github.com/dwall-rs/dwall/releases/download/v0.3.0-alpha.2/Dwall.Settings_0.3.0-alpha.2_x64-setup.exe"
        );
    }

    fn socks5() -> dwall::config::Network {
        dwall::config::Network::Socks5 {
            host: "127.0.0.1".to_string(),
            port: 1080,
        }
    }

    fn mirror() -> dwall::config::Network {
        dwall::config::Network::GitHubMirrorTemplate(
            "https://ghproxy.example/<owner>/<repo>/releases/download/<version>/<asset>"
                .to_string(),
        )
    }

    /// The time zone selects the mirror only when nothing else was configured to reach
    /// GitHub: a proxy, or an https template that can express a release asset, is the
    /// user's own answer to the same problem, so either one keeps the download on GitHub.
    #[test]
    fn a_shanghai_machine_without_a_proxy_or_mirror_downloads_from_gitcode() {
        assert_eq!(
            update_source(Some(GITCODE_TIMEZONE), None),
            UpdateSource::Gitcode
        );
        // The zone arrives as a string from the webview and may be padded.
        assert_eq!(
            update_source(Some(" asia/shanghai "), None),
            UpdateSource::Gitcode
        );
        assert_eq!(
            update_source(Some(GITCODE_TIMEZONE), Some(&socks5())),
            UpdateSource::Github,
            "a SOCKS5 proxy is the user's own route to GitHub"
        );
        assert_eq!(
            update_source(Some(GITCODE_TIMEZONE), Some(&mirror())),
            UpdateSource::Github,
            "a mirror template is the user's own route to GitHub"
        );
    }

    /// An empty template is the state the window saves when the mirror row is selected
    /// but nothing has been typed yet; it must not count as a route to GitHub.
    #[test]
    fn a_shanghai_machine_with_an_empty_mirror_still_uses_gitcode() {
        let empty = dwall::config::Network::GitHubMirrorTemplate("   ".to_string());

        assert_eq!(
            update_source(Some(GITCODE_TIMEZONE), Some(&empty)),
            UpdateSource::Gitcode
        );
    }

    /// A template the resolver refuses to use (not https) is not a route to GitHub; a
    /// Shanghai machine falls back to GitCode just as it does for an empty template.
    #[test]
    fn a_shanghai_machine_with_an_insecure_mirror_uses_gitcode() {
        let insecure = dwall::config::Network::GitHubMirrorTemplate(
            "http://ghproxy.example/<owner>/<repo>/releases/download/<version>/<asset>".to_string(),
        );

        assert_eq!(
            update_source(Some(GITCODE_TIMEZONE), Some(&insecure)),
            UpdateSource::Gitcode
        );
        assert_eq!(
            update_source(Some("Europe/Berlin"), Some(&insecure)),
            UpdateSource::Github
        );
    }

    /// An https template that cannot express a release asset (no placeholders, or a
    /// host-swap template without `<asset>`) is not usable for an update: the resolver
    /// falls back to the direct GitHub URL, so a Shanghai machine must use GitCode.
    #[test]
    fn a_shanghai_machine_with_a_template_that_cannot_serve_releases_uses_gitcode() {
        for template in [
            "https://ghproxy.example",
            "https://kkgithub.com/<owner>/<repo>",
        ] {
            let network = dwall::config::Network::GitHubMirrorTemplate(template.to_string());

            assert_eq!(
                update_source(Some(GITCODE_TIMEZONE), Some(&network)),
                UpdateSource::Gitcode,
                "{template}"
            );
            assert_eq!(
                update_source(Some("Europe/Berlin"), Some(&network)),
                UpdateSource::Github,
                "{template}"
            );
        }
    }

    /// Every other machine, and a webview that could not report a zone, keeps GitHub.
    #[test]
    fn every_other_zone_downloads_from_github() {
        for timezone in [None, Some("Europe/Berlin"), Some("UTC"), Some("Asia/Tokyo")] {
            assert_eq!(update_source(timezone, None), UpdateSource::Github);
        }
    }

    /// The release-notes link uses the same host choice as the download: a Shanghai
    /// machine with no working route to GitHub reads GitCode's releases, and anything
    /// that configures a proxy or a usable https release-asset template reads GitHub's.
    #[test]
    fn the_changelog_link_follows_the_download_host() {
        // Literal URLs: a constant that drifted to another host would otherwise pass
        // by comparing itself.
        const GITHUB: &str = "https://github.com/dwall-rs/dwall/releases";
        const GITCODE: &str = "https://gitcode.com/dwall-rs/dwall-release/releases";

        assert_eq!(
            changelog_url(update_source(Some(GITCODE_TIMEZONE), None)),
            GITCODE
        );
        let blank = dwall::config::Network::GitHubMirrorTemplate(String::new());
        assert_eq!(
            changelog_url(update_source(Some(GITCODE_TIMEZONE), Some(&blank))),
            GITCODE,
            "an empty mirror template is not a route to GitHub"
        );
        let spaces = dwall::config::Network::GitHubMirrorTemplate("   ".to_string());
        assert_eq!(
            changelog_url(update_source(Some(GITCODE_TIMEZONE), Some(&spaces))),
            GITCODE
        );
        assert_eq!(
            changelog_url(update_source(Some(GITCODE_TIMEZONE), Some(&socks5()))),
            GITHUB
        );
        assert_eq!(
            changelog_url(update_source(Some(GITCODE_TIMEZONE), Some(&mirror()))),
            GITHUB
        );
        assert_eq!(changelog_url(update_source(None, None)), GITHUB);
    }

    /// The release repository publishes each release under its tag, so no release list
    /// is asked of it: GitCode's API answers 429 under its shared anonymous quota.
    #[test]
    fn the_gitcode_manifest_is_addressed_by_tag() {
        assert_eq!(
            manifest_endpoint(
                UpdateSource::Gitcode,
                "v0.3.0-alpha.2",
                "https://github.com/dwall-rs/dwall/releases/download/v0.3.0-alpha.2/latest.json",
            ),
            "https://gitcode.com/dwall-rs/dwall-release/releases/download/v0.3.0-alpha.2/latest.json"
        );
    }

    /// A GitHub manifest is addressed by the tag that was selected, not by the
    /// `latest` alias: the release list already decided which release is offered, and
    /// the alias would answer for whatever GitHub calls newest at download time.
    #[test]
    fn a_github_manifest_is_addressed_by_the_selected_tag() {
        assert_eq!(
            manifest_endpoint(
                UpdateSource::Github,
                "v0.3.0",
                "https://github.com/dwall-rs/dwall/releases/latest/download/latest.json",
            ),
            "https://github.com/dwall-rs/dwall/releases/download/v0.3.0/latest.json"
        );
        assert_eq!(
            manifest_endpoint(
                UpdateSource::Github,
                "v0.3.0-alpha.2",
                "https://github.com/dwall-rs/dwall/releases/latest/download/latest.json",
            ),
            "https://github.com/dwall-rs/dwall/releases/download/v0.3.0-alpha.2/latest.json"
        );
    }

    /// The installer is rebuilt on whichever host was chosen, from the name the release
    /// list reported: the signature covers the file, so the mirror installs the same bytes.
    #[test]
    fn the_installer_follows_the_chosen_host() {
        let asset = "Dwall.Settings_0.3.0-alpha.2_x64-setup.exe";
        let manifest_url = "https://github.com/dwall-rs/dwall/releases/download/v0.3.0-alpha.2/Dwall.Settings_0.3.0-alpha.2_x64-setup.exe";

        assert_eq!(
            installer_endpoint(
                UpdateSource::Gitcode,
                "v0.3.0-alpha.2",
                Some(asset),
                manifest_url
            ),
            "https://gitcode.com/dwall-rs/dwall-release/releases/download/v0.3.0-alpha.2/Dwall.Settings_0.3.0-alpha.2_x64-setup.exe"
        );
        assert_eq!(
            installer_endpoint(
                UpdateSource::Github,
                "v0.3.0-alpha.2",
                Some(asset),
                manifest_url
            ),
            manifest_url
        );

        // A stable manifest names the asset under `latest`, which resolves for whatever
        // release is newest at download time: the tag that was selected has to be used.
        let stable = "https://github.com/dwall-rs/dwall/releases/latest/download/Dwall.Settings_0.3.0_x64-setup.exe";
        assert_eq!(
            installer_endpoint(
                UpdateSource::Github,
                "v0.3.0",
                Some("Dwall.Settings_0.3.0_x64-setup.exe"),
                stable,
            ),
            "https://github.com/dwall-rs/dwall/releases/download/v0.3.0/Dwall.Settings_0.3.0_x64-setup.exe"
        );
    }

    /// A pre-release manifest carries `releases/assets/<id>`, which names no file on
    /// either host; the name the release list reported is what the URL is built from.
    #[test]
    fn an_asset_id_manifest_url_is_replaced_by_the_reported_name() {
        let id_url = "https://api.github.com/repos/dwall-rs/dwall/releases/assets/795348051";

        assert_eq!(
            installer_endpoint(
                UpdateSource::Github,
                "v0.3.0-beta.4",
                Some("Dwall.Settings_0.3.0-beta.4_x64-setup.exe"),
                id_url,
            ),
            "https://github.com/dwall-rs/dwall/releases/download/v0.3.0-beta.4/Dwall.Settings_0.3.0-beta.4_x64-setup.exe"
        );
        assert_eq!(
            installer_endpoint(
                UpdateSource::Gitcode,
                "v0.3.0-beta.4",
                Some("Dwall.Settings_0.3.0-beta.4_x64-setup.exe"),
                id_url,
            ),
            "https://gitcode.com/dwall-rs/dwall-release/releases/download/v0.3.0-beta.4/Dwall.Settings_0.3.0-beta.4_x64-setup.exe"
        );
    }

    /// Without a recognised installer the manifest's URL is all there is; rebuilding it
    /// from an asset id would be worse than leaving it to the signature check.
    #[test]
    fn a_release_without_a_named_installer_keeps_the_manifest_url() {
        let id_url = "https://api.github.com/repos/dwall-rs/dwall/releases/assets/795348051";

        for source in [UpdateSource::Github, UpdateSource::Gitcode] {
            assert_eq!(installer_endpoint(source, "v0.3.0", None, id_url), id_url);
        }
    }

    /// The release list is where the installer's name comes from, and a manifest entry
    /// is not mistaken for it.
    #[test]
    fn the_release_names_its_windows_installer() {
        let with_installer = release("v0.3.0", false);
        assert_eq!(
            with_installer.installer_asset(),
            Some("Dwall.Settings_0.3.0_x64-setup.exe")
        );

        let mut without = release("v0.3.0", false);
        without
            .assets
            .retain(|asset| asset.name != "Dwall.Settings_0.3.0_x64-setup.exe");
        assert_eq!(
            without.installer_asset(),
            None,
            "the updater manifest is not an installer"
        );
    }

    /// A stable build is only ever offered a stable release, whatever else the list holds.
    #[test]
    fn a_stable_build_is_not_offered_a_prerelease() {
        let releases = [
            release("v0.4.0-alpha.0", true),
            release("v0.3.1", false),
            release("v0.3.0", false),
        ];

        let stable = select_stable_release(&version("0.3.0"), &releases).expect("a stable update");
        assert_eq!(stable.version(), Some(version("0.3.1")));

        // With no newer stable release, a newer pre-release is not a candidate.
        let only_prerelease = [release("v0.4.0-alpha.0", true), release("0.3.0", false)];
        assert!(
            select_stable_release(&version("0.3.0"), &only_prerelease).is_none(),
            "a stable build is never moved onto a test build"
        );
    }

    #[test]
    fn a_url_that_already_names_a_release_is_left_alone() {
        let url = "https://github.com/dwall-rs/dwall/releases/download/v0.3.0/latest.json";

        assert_eq!(retag_manifest_url(url, "v0.3.0"), url);
    }

    /// Parses a real answer from the releases API, so the field names stay the ones
    /// GitHub actually sends (trimmed to the four newest releases).
    #[test]
    fn a_real_release_list_is_parsed() {
        let releases: Vec<Release> =
            serde_json::from_str(REAL_RELEASE_LIST).expect("fixture parses");

        assert_eq!(releases.len(), 4);
        assert_eq!(
            selected("0.3.0-alpha.0", &releases),
            Some("0.3.0-alpha.2".to_string())
        );
        assert_eq!(selected("0.3.0-alpha.2", &releases), None);
        assert_eq!(
            releases[0].updater_manifest(),
            Some("https://github.com/dwall-rs/dwall/releases/download/v0.3.0-alpha.2/latest.json")
        );
    }

    /// Captured from `GET /repos/dwall-rs/dwall/releases?per_page=4`, assets trimmed to
    /// the updater manifest except for the newest release.
    const REAL_RELEASE_LIST: &str = r#"[
      {
        "url": "https://api.github.com/repos/dwall-rs/dwall/releases/262942856",
        "tag_name": "v0.3.0-alpha.2",
        "name": "v0.3.0-alpha.2",
        "draft": false,
        "prerelease": true,
        "created_at": "2026-10-15T09:12:04Z",
        "published_at": "2026-10-15T09:31:55Z",
        "assets": [
          {
            "name": "Dwall.Settings_0.3.0-alpha.2_x64-setup.exe",
            "browser_download_url": "https://github.com/dwall-rs/dwall/releases/download/v0.3.0-alpha.2/Dwall.Settings_0.3.0-alpha.2_x64-setup.exe"
          },
          {
            "name": "latest.json",
            "browser_download_url": "https://github.com/dwall-rs/dwall/releases/download/v0.3.0-alpha.2/latest.json"
          }
        ]
      },
      {
        "tag_name": "v0.3.0-alpha.1",
        "draft": false,
        "prerelease": true,
        "assets": [
          {
            "name": "latest.json",
            "browser_download_url": "https://github.com/dwall-rs/dwall/releases/download/v0.3.0-alpha.1/latest.json"
          }
        ]
      },
      {
        "tag_name": "v0.3.0-alpha.0",
        "draft": false,
        "prerelease": true,
        "assets": [
          {
            "name": "latest.json",
            "browser_download_url": "https://github.com/dwall-rs/dwall/releases/download/v0.3.0-alpha.0/latest.json"
          }
        ]
      },
      {
        "tag_name": "v0.2.5",
        "draft": false,
        "prerelease": false,
        "assets": [
          {
            "name": "latest.json",
            "browser_download_url": "https://github.com/dwall-rs/dwall/releases/download/v0.2.5/latest.json"
          }
        ]
      }
    ]"#;

    /// A release list that is not JSON has to be an error the caller reports, not a
    /// silent "up to date": an unreachable or misbehaving API is not evidence that
    /// no update exists.
    #[tokio::test]
    async fn prerelease_endpoint_reports_invalid_json() {
        let server = TestServer::new(response("200 OK", b"<html>not a release list</html>"));
        let http = HttpClient::new(None).unwrap();

        let error = release_source_from(&server.url, &http, &version("0.3.0-alpha.0"), false)
            .await
            .expect_err("an HTML body is not a release list");

        assert!(
            error.to_string().contains("not valid JSON"),
            "the error has to name what was wrong: {error}"
        );
    }

    /// Both channels are answered from the same list, and the chosen release carries the
    /// tag its assets are addressed by on either host.
    #[tokio::test]
    async fn the_release_source_carries_the_tag_and_manifest_of_each_channel() {
        let server = TestServer::scripted(vec![
            response("200 OK", REAL_RELEASE_LIST.as_bytes()),
            response("200 OK", REAL_RELEASE_LIST.as_bytes()),
        ]);
        let http = HttpClient::new(None).unwrap();

        let stable = release_source_from(&server.url, &http, &version("0.2.4"), true)
            .await
            .unwrap()
            .expect("the newest stable release");
        assert_eq!(stable.tag, "v0.2.5");
        assert_eq!(
            stable.github_manifest,
            "https://github.com/dwall-rs/dwall/releases/download/v0.2.5/latest.json"
        );

        let prerelease = release_source_from(&server.url, &http, &version("0.3.0-alpha.0"), false)
            .await
            .unwrap()
            .expect("the newest release of either channel");
        assert_eq!(prerelease.tag, "v0.3.0-alpha.2");
    }

    /// The manifest and the release tag must name the same version: a manifest for one
    /// release must not be paired with another release's tag.
    #[test]
    fn a_manifest_version_must_match_the_selected_tag() {
        assert!(manifest_matches_tag("v0.3.0-beta.11", "0.3.0-beta.11"));
        assert!(manifest_matches_tag("0.3.0", "0.3.0"));
        // The plugin strips a leading `v` from the manifest version too.
        assert!(manifest_matches_tag("v0.3.0", "v0.3.0"));
        assert!(!manifest_matches_tag("v0.3.0-beta.11", "0.3.0-beta.10"));
        assert!(!manifest_matches_tag("v0.3.0", "0.4.0"));
        assert!(!manifest_matches_tag("nightly", "0.3.0"));
        assert!(!manifest_matches_tag("v0.3.0", "not a version"));
    }

    /// A server that accepts the connection and then says nothing must not leave the
    /// release-list fetch pending forever: the whole stage shares one deadline.
    #[tokio::test]
    async fn a_stalled_release_list_is_bounded_by_the_release_deadline() {
        use std::io::Read;
        use std::net::TcpListener;
        use std::time::Instant;

        let listener = TcpListener::bind("127.0.0.1:0").expect("a free local port");
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buffer = [0u8; 1024];
                let _ = stream.read(&mut buffer);
                std::thread::sleep(Duration::from_millis(400));
            }
        });
        let http = HttpClient::new(None).unwrap();

        let started = Instant::now();
        let error = release_source_within(
            &url,
            &http,
            &version("0.3.0-alpha.0"),
            false,
            Duration::from_millis(50),
        )
        .await
        .expect_err("a stalled server must hit the deadline");
        assert!(matches!(
            error,
            crate::error::DwallSettingsError::UpdateCheckTimedOut
        ));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the deadline has to cut the wait short, not wait for the client's read timeout"
        );
    }
}
