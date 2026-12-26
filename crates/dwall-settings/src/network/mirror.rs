//! GitHub mirror URL resolution.

use dwall::config::Network;
use tauri::Url;

/// This repository, whose releases and raw files the app addresses.
pub(crate) const GITHUB_OWNER: &str = "dwall-rs";
pub(crate) const GITHUB_REPO: &str = "dwall";

const GITHUB_PREFIX: &str = "https://github.com/";

/// A GitHub URL this app builds or mirrors.
///
/// `update.rs` builds release-asset URLs while the mirror resolver parses the same
/// shapes; keeping both behind one type is what stops construction and the "can this
/// be mirrored?" decision from drifting apart.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum GitHubUrl {
    Repository {
        owner: String,
        repo: String,
    },
    ReleaseAsset {
        owner: String,
        repo: String,
        tag: String,
        asset: String,
    },
    RawFile {
        owner: String,
        repo: String,
        path: String,
    },
}

impl GitHubUrl {
    /// This repository's release asset, the only shape `update.rs` constructs.
    pub(crate) fn release_asset(tag: &str, asset: &str) -> Self {
        Self::ReleaseAsset {
            owner: GITHUB_OWNER.to_string(),
            repo: GITHUB_REPO.to_string(),
            tag: tag.to_string(),
            asset: asset.to_string(),
        }
    }

    /// Parses the GitHub URL shapes the app addresses; anything else is `None`.
    pub(crate) fn parse(url: &str) -> Option<Self> {
        let mut parts = url.strip_prefix(GITHUB_PREFIX)?.split('/');

        let owner = parts
            .next()
            .filter(|segment| !segment.is_empty())?
            .to_string();
        let repo = parts
            .next()
            .filter(|segment| !segment.is_empty())?
            .to_string();

        let Some(route) = parts.next() else {
            return Some(Self::Repository { owner, repo });
        };

        match route {
            "releases" => match parts.next()? {
                "download" => {
                    let tag = parts.next()?.to_string();
                    let asset = parts.collect::<Vec<_>>().join("/");
                    (!asset.is_empty()).then_some(Self::ReleaseAsset {
                        owner,
                        repo,
                        tag,
                        asset,
                    })
                }
                "latest" if parts.next()? == "download" => {
                    let asset = parts.collect::<Vec<_>>().join("/");
                    (!asset.is_empty()).then_some(Self::ReleaseAsset {
                        owner,
                        repo,
                        tag: "latest".to_string(),
                        asset,
                    })
                }
                _ => None,
            },
            "raw" => {
                let path = parts.collect::<Vec<_>>().join("/");
                (!path.is_empty()).then_some(Self::RawFile { owner, repo, path })
            }
            _ => None,
        }
    }

    /// The `https://github.com` form of this URL.
    pub(crate) fn to_github(&self) -> String {
        match self {
            Self::Repository { owner, repo } => format!("{GITHUB_PREFIX}{owner}/{repo}"),
            Self::ReleaseAsset {
                owner,
                repo,
                tag,
                asset,
            } if tag == "latest" => {
                format!("{GITHUB_PREFIX}{owner}/{repo}/releases/latest/download/{asset}")
            }
            Self::ReleaseAsset {
                owner,
                repo,
                tag,
                asset,
            } => format!("{GITHUB_PREFIX}{owner}/{repo}/releases/download/{tag}/{asset}"),
            Self::RawFile { owner, repo, path } => {
                format!("{GITHUB_PREFIX}{owner}/{repo}/raw/{path}")
            }
        }
    }
}

/// Builds this repository's release-asset URL.
pub(crate) fn github_release_asset_url(tag: &str, asset: &str) -> String {
    GitHubUrl::release_asset(tag, asset).to_github()
}

/// Resolves GitHub URLs to mirror URLs based on network configuration
pub struct MirrorUrlResolver;

impl MirrorUrlResolver {
    /// Resolve a GitHub URL using the configured mirror template.
    ///
    /// Purely local: the release route is filled in with the `latest` alias, so no
    /// request leaves the machine and a usable mirror is never bypassed in favour of
    /// the original `github.com` URL.
    pub async fn resolve(network: Option<&Network>, github_url: &str) -> String {
        match network {
            None | Some(Network::Socks5 { .. }) => github_url.to_owned(),
            Some(Network::GitHubMirrorTemplate(template)) => {
                if template.is_empty() {
                    return github_url.to_owned();
                }

                if !mirror_template_is_https(template) {
                    warn_insecure_template(template);
                    return github_url.to_owned();
                }

                let Some(GitHubUrl::ReleaseAsset {
                    owner,
                    repo,
                    tag,
                    asset,
                }) = GitHubUrl::parse(github_url)
                else {
                    return github_url.to_owned();
                };

                // A template that cannot express the asset is a configured mirror that
                // silently sends every download to the host it was meant to avoid. The
                // warning is once per process: it fires per download otherwise.
                if !template_serves_release_assets(template) {
                    warn_unusable_template(template);
                    return github_url.to_owned();
                }

                // `latest` is a real segment of GitHub's download route and every proxy
                // that mirrors it passes the alias through, so the template is filled
                // directly; asking `api.github.com` for the tag made the check depend on
                // the very host a mirror is configured to avoid.
                apply_template(template, &owner, &repo, Some(&tag), &asset, github_url)
            }
        }
    }

    /// Resolve a raw GitHub file URL (e.g. a theme thumbnail) through the mirror
    /// template. Unlike [`resolve`](Self::resolve), this is synchronous and does
    /// not require a network round-trip.
    ///
    /// Only the shapes this app addresses are rewritten: a raw file, or a repository URL
    /// with no path. Any other GitHub URL (a release or `/tree/` link) is returned
    /// untouched — reducing it to the mirrored base would drop the path and produce a
    /// URL that does not resolve.
    pub fn resolve_raw(network: Option<&Network>, github_url: &str) -> String {
        let Some(Network::GitHubMirrorTemplate(template)) = network else {
            return github_url.to_owned();
        };

        if template.is_empty() {
            return github_url.to_owned();
        }

        if !mirror_template_is_https(template) {
            warn_insecure_template(template);
            return github_url.to_owned();
        }

        if !template_has_placeholders(template) {
            return github_url.to_owned();
        }

        let Some(url) = GitHubUrl::parse(github_url) else {
            return github_url.to_owned();
        };

        let (owner, repo) = match &url {
            GitHubUrl::RawFile { owner, repo, .. } | GitHubUrl::Repository { owner, repo } => {
                (owner.as_str(), repo.as_str())
            }
            GitHubUrl::ReleaseAsset { .. } => return github_url.to_owned(),
        };

        let base = mirrored_base(template, owner, repo);

        match &url {
            GitHubUrl::RawFile { path, .. } => format!("{base}/raw/{path}"),
            _ => base,
        }
    }
}

/// A template cut off after `<repo>`, with the owner and repository filled in.
///
/// The rest of the template (a path prefix that serves the assets) stays; callers
/// append the route below it.
fn mirrored_base(template: &str, owner: &str, repo: &str) -> String {
    let base_end = template
        .find("<repo>")
        .map_or(template.len(), |i| i + "<repo>".len());

    template[..base_end]
        .replace("<owner>", owner)
        .replace("<repo>", repo)
}

/// Whether a template can build a release-asset URL (owner, repo and asset).
///
/// `update_source` shares this: an https template without `<asset>` still serves raw
/// files, but the resolver cannot use it for a release asset and falls back to the
/// direct GitHub URL, so it must not count as a route that keeps an update off GitCode.
pub(crate) fn template_serves_release_assets(template: &str) -> bool {
    template_has_placeholders(template) && template.contains("<asset>")
}

/// Warns once that the configured mirror cannot serve a release asset.
///
/// The host alone is logged: a private mirror template can embed a token in the path.
fn warn_unusable_template(template: &str) {
    static WARNED: std::sync::Once = std::sync::Once::new();

    WARNED.call_once(|| {
        warn!(
            host = %template_host(template),
            "The mirror template cannot express a release asset; downloads stay on GitHub"
        );
    });
}

/// Fills placeholders with syntactically valid stand-ins so a template whose
/// placeholder is in the host (`https://<owner>.mirror.example/...`) can be parsed.
///
/// Only for checks such as the scheme and host; the real URL is built by substitution.
fn expanded_template_for_probe(template: &str) -> String {
    template
        .replace("<owner>", "owner")
        .replace("<repo>", "repo")
        .replace("<version>", "version")
        .replace("<asset>", "asset")
}

/// Whether a mirror template is an https URL.
///
/// The resolver sends unverified theme archives and the updater manifest through this
/// host. Plain http would let anything on the path replace them (the theme archive has
/// no signature, and release builds already reject a non-https updater endpoint).
/// The placeholders are expanded for the check because they may appear in the host.
/// `update_source` uses this too: a template the resolver refuses to use is not a route
/// to GitHub.
pub(crate) fn mirror_template_is_https(template: &str) -> bool {
    Url::parse(&expanded_template_for_probe(template)).is_ok_and(|url| url.scheme() == "https")
}

/// Warns once that the configured mirror template is not https and is ignored.
///
/// The host alone is logged: a private mirror template can embed a token in the path.
fn warn_insecure_template(template: &str) {
    static WARNED: std::sync::Once = std::sync::Once::new();

    WARNED.call_once(|| {
        warn!(
            host = %template_host(template),
            "The mirror template is not an https URL; ignoring it"
        );
    });
}

/// The host of a mirror template, without userinfo, port or path.
///
/// Splitting on `/` returned the whole authority, so a template with credentials
/// (`https://user:pass@mirror.example/…`) wrote them into the log — the opposite of
/// what this warning is for.
fn template_host(template: &str) -> String {
    Url::parse(&expanded_template_for_probe(template))
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_else(|| "<unparsed>".to_owned())
}

/// Whether the template carries the placeholders needed to build a real URL.
///
/// A bare host (a legacy value someone pasted from an older guide) would otherwise
/// expand to a URL that is guaranteed to 404; falling back to the original GitHub
/// link is more useful and keeps the failure visible.
fn template_has_placeholders(template: &str) -> bool {
    template.contains("<owner>") && template.contains("<repo>")
}

/// Substitutes the release placeholders, falling back to the original URL when the
/// template cannot express the asset.
fn apply_template(
    template: &str,
    owner: &str,
    repo: &str,
    version: Option<&str>,
    asset: &str,
    fallback: &str,
) -> String {
    if !template_has_placeholders(template) || !template.contains("<asset>") {
        return fallback.to_owned();
    }

    let mut resolved = template
        .replace("<owner>", owner)
        .replace("<repo>", repo)
        .replace("<asset>", asset);

    if let Some(version) = version {
        resolved = resolved.replace("<version>", version);
    }

    resolved
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_latest_release_url_round_trips_to_the_alias_route() {
        let latest =
            GitHubUrl::parse("https://github.com/o/r/releases/latest/download/a.exe").unwrap();

        assert_eq!(
            latest.to_github(),
            "https://github.com/o/r/releases/latest/download/a.exe",
            "the alias is a route, not a tag: rendering it as releases/download/latest/... names nothing"
        );
    }

    /// `resolve_raw` rewrites raw files and repository URLs; a release URL is left alone
    /// rather than reduced to the mirrored base (that dropped the path, so the user was
    /// sent to a URL that does not resolve).
    #[test]
    fn resolve_raw_leaves_a_release_url_alone() {
        let network = mirror("https://ghproxy.cc/https://github.com/<owner>/<repo>");
        let url = "https://github.com/dwall-rs/dwall/releases/download/v0.3.0/a.exe";

        assert_eq!(MirrorUrlResolver::resolve_raw(network.as_ref(), url), url);
    }
    /// The URL shapes `update.rs` builds and this resolver parses must stay one model:
    /// construction and the "can it be mirrored?" decision cannot drift apart.
    #[test]
    fn github_url_round_trips_the_shapes_the_app_builds() {
        let asset = GitHubUrl::release_asset("v0.3.0", "Dwall_x64-setup.exe");
        assert_eq!(
            asset.to_github(),
            "https://github.com/dwall-rs/dwall/releases/download/v0.3.0/Dwall_x64-setup.exe"
        );
        assert_eq!(GitHubUrl::parse(&asset.to_github()), Some(asset));

        assert_eq!(
            GitHubUrl::parse("https://github.com/o/r/releases/latest/download/a.exe"),
            Some(GitHubUrl::ReleaseAsset {
                owner: "o".into(),
                repo: "r".into(),
                tag: "latest".into(),
                asset: "a.exe".into(),
            })
        );
        assert_eq!(
            GitHubUrl::parse("https://github.com/o/r/raw/refs/heads/main/x.avif"),
            Some(GitHubUrl::RawFile {
                owner: "o".into(),
                repo: "r".into(),
                path: "refs/heads/main/x.avif".into(),
            })
        );
        assert_eq!(
            GitHubUrl::parse("https://github.com/o/r"),
            Some(GitHubUrl::Repository {
                owner: "o".into(),
                repo: "r".into(),
            })
        );
        assert_eq!(GitHubUrl::parse("https://example.com/o/r"), None);
        assert_eq!(GitHubUrl::parse("https://github.com/o/r/tree/main"), None);
    }
    fn mirror(template: &str) -> Option<Network> {
        Some(Network::GitHubMirrorTemplate(template.to_string()))
    }

    /// The warning must not put credentials in the log.
    #[test]
    fn the_unusable_template_warning_names_only_the_host() {
        assert_eq!(
            template_host("https://user:secret@mirror.example/<owner>/<repo>"),
            "mirror.example"
        );
        assert_eq!(template_host("https://[::1]:8080/<owner>"), "[::1]");
        assert_eq!(template_host("not a url"), "<unparsed>");
    }

    #[test]
    fn resolve_raw_rewrites_a_thumbnail_url() {
        let network = mirror("https://ghproxy.cc/https://github.com/<owner>/<repo>");

        assert_eq!(
            MirrorUrlResolver::resolve_raw(
                network.as_ref(),
                "https://github.com/dwall-rs/dwall-assets/raw/refs/heads/main/thumbnails/BigSur/1.avif",
            ),
            "https://ghproxy.cc/https://github.com/dwall-rs/dwall-assets/raw/refs/heads/main/thumbnails/BigSur/1.avif"
        );
    }

    #[test]
    fn resolve_raw_rewrites_a_host_swapping_template() {
        let network = mirror("https://kkgithub.com/<owner>/<repo>");

        assert_eq!(
            MirrorUrlResolver::resolve_raw(
                network.as_ref(),
                "https://github.com/dwall-rs/dwall-assets/raw/refs/heads/main/thumbnails/BigSur/1.avif",
            ),
            "https://kkgithub.com/dwall-rs/dwall-assets/raw/refs/heads/main/thumbnails/BigSur/1.avif"
        );
    }

    #[test]
    fn resolve_raw_leaves_non_github_and_empty_templates_alone() {
        let url = "https://example.com/thumbnails/1.avif";

        assert_eq!(MirrorUrlResolver::resolve_raw(None, url), url);
        assert_eq!(
            MirrorUrlResolver::resolve_raw(mirror("").as_ref(), url),
            url
        );
        assert_eq!(
            MirrorUrlResolver::resolve_raw(
                mirror("https://ghproxy.cc/https://github.com/<owner>/<repo>").as_ref(),
                url
            ),
            url
        );
    }

    #[test]
    fn resolve_raw_ignores_templates_without_placeholders() {
        // A legacy value such as the bare host cannot produce a usable URL; the
        // original URL must be kept rather than a guaranteed 404.
        let url = "https://github.com/dwall-rs/dwall-assets/raw/refs/heads/main/thumbnails/1.avif";

        assert_eq!(
            MirrorUrlResolver::resolve_raw(mirror("https://ghproxy.cc").as_ref(), url),
            url
        );
    }

    /// A tagged release asset — the shape the update check uses for a pre-release —
    /// is rewritten without asking the API for the tag.
    #[tokio::test]
    async fn resolve_rewrites_a_tagged_release_asset() {
        let network =
            mirror("https://ghproxy.cc/<owner>/<repo>/releases/download/<version>/<asset>");

        assert_eq!(
            MirrorUrlResolver::resolve(
                network.as_ref(),
                "https://github.com/dwall-rs/dwall/releases/download/v0.3.0-alpha.2/latest.json"
            )
            .await,
            "https://ghproxy.cc/dwall-rs/dwall/releases/download/v0.3.0-alpha.2/latest.json"
        );
    }

    #[test]
    fn apply_template_keeps_the_release_url_shape() {
        let template = "https://ghproxy.cc/https://github.com/<owner>/<repo>/releases/download/<version>/<asset>";
        let url = "https://github.com/dwall-rs/dwall-assets/releases/download/themes/Big.Sur.zip";

        assert_eq!(
            MirrorUrlResolver::resolve_raw(None, url),
            url,
            "no mirror configured"
        );
        assert_eq!(
            apply_template(
                template,
                "dwall-rs",
                "dwall-assets",
                Some("themes"),
                "Big.Sur.zip",
                url
            ),
            template
                .replace("<owner>", "dwall-rs")
                .replace("<repo>", "dwall-assets")
                .replace("<version>", "themes")
                .replace("<asset>", "Big.Sur.zip")
        );
    }

    #[test]
    fn apply_template_falls_back_without_an_asset_placeholder() {
        let url = "https://github.com/dwall-rs/dwall-assets/releases/download/themes/Big.Sur.zip";

        assert_eq!(
            apply_template(
                "https://ghproxy.cc/https://github.com/<owner>/<repo>",
                "dwall-rs",
                "dwall-assets",
                Some("themes"),
                "Big.Sur.zip",
                url,
            ),
            url
        );
    }

    /// The stable channel's manifest uses the `latest` alias. It must be rewritten
    /// through the template without a request, or the mirror is bypassed for the one
    /// check every stable build performs.
    #[tokio::test]
    async fn resolve_rewrites_a_latest_release_asset_without_the_api() {
        let network =
            mirror("https://ghproxy.cc/<owner>/<repo>/releases/download/<version>/<asset>");

        assert_eq!(
            MirrorUrlResolver::resolve(
                network.as_ref(),
                "https://github.com/dwall-rs/dwall/releases/latest/download/latest.json",
            )
            .await,
            "https://ghproxy.cc/dwall-rs/dwall/releases/download/latest/latest.json"
        );
    }

    /// A host-swap template cannot express a release asset; the original URL is kept
    /// rather than a mirror URL that is guaranteed to 404.
    #[tokio::test]
    async fn resolve_keeps_the_original_for_a_template_without_an_asset() {
        let network = mirror("https://kkgithub.com/<owner>/<repo>");
        let url = "https://github.com/dwall-rs/dwall/releases/latest/download/latest.json";

        assert_eq!(MirrorUrlResolver::resolve(network.as_ref(), url).await, url);
    }

    // ── resolve: the pass-through cases ─────────────────────────────────────

    /// No network setting, a SOCKS5 proxy, and a URL that is not GitHub: all three
    /// have to leave the URL exactly as it was, because only a mirror template
    /// rewrites anything.
    #[tokio::test]
    async fn resolve_passes_none_a_proxy_and_non_github_urls_through_unchanged() {
        let github = "https://github.com/dwall-rs/dwall/releases/download/v0.3.0/latest.json";
        let elsewhere = "https://example.com/releases/download/v0.3.0/latest.json";

        assert_eq!(MirrorUrlResolver::resolve(None, github).await, github);

        let proxy = Some(Network::Socks5 {
            host: "127.0.0.1".to_string(),
            port: 1080,
        });
        assert_eq!(
            MirrorUrlResolver::resolve(proxy.as_ref(), github).await,
            github
        );

        let template = mirror("https://ghproxy.cc/https://github.com/<owner>/<repo>");
        assert_eq!(
            MirrorUrlResolver::resolve(template.as_ref(), elsewhere).await,
            elsewhere,
            "only github.com URLs can be rewritten through a mirror"
        );
    }

    // ── resolve_raw: the degenerate cases ───────────────────────────────────

    /// A template with only one of the two placeholders is not usable and the URL is
    /// kept, rather than being half-substituted into a URL that 404s.
    #[test]
    fn resolve_raw_keeps_the_url_when_a_placeholder_is_missing() {
        let url = "https://github.com/dwall-rs/dwall-assets/raw/refs/heads/main/thumbnails/1.avif";

        for template in [
            "https://ghproxy.cc/https://github.com/<owner>",
            "https://ghproxy.cc/https://github.com/<repo>",
        ] {
            assert_eq!(
                MirrorUrlResolver::resolve_raw(mirror(template).as_ref(), url),
                url,
                "{template} is missing a placeholder"
            );
        }
    }

    /// A GitHub URL that is not a raw file has no path to append, so the base the
    /// template builds is the whole answer.
    #[test]
    fn resolve_raw_without_a_raw_path_keeps_the_mirrored_base() {
        let network = mirror("https://ghproxy.cc/https://github.com/<owner>/<repo>");

        assert_eq!(
            MirrorUrlResolver::resolve_raw(
                network.as_ref(),
                "https://github.com/dwall-rs/dwall-assets",
            ),
            "https://ghproxy.cc/https://github.com/dwall-rs/dwall-assets"
        );
    }

    /// A template that is not https is ignored for both release assets (the updater
    /// manifest/installer and unverified theme archives) and raw files. Sending those
    /// over plain http would let anyone on the path replace them.
    #[tokio::test]
    async fn a_plain_http_template_is_ignored_for_releases_and_raw_files() {
        let template = "http://ghproxy.cc/<owner>/<repo>/releases/download/<version>/<asset>";
        let network = mirror(template);
        let release = "https://github.com/dwall-rs/dwall/releases/download/v0.3.0/latest.json";
        let raw =
            "https://github.com/dwall-rs/dwall-assets/raw/refs/heads/main/thumbnails/BigSur/1.avif";

        assert_eq!(
            MirrorUrlResolver::resolve(network.as_ref(), release).await,
            release,
            "a plain-http template must not carry the updater manifest"
        );
        assert_eq!(
            MirrorUrlResolver::resolve_raw(network.as_ref(), raw),
            raw,
            "a plain-http template must not carry raw files"
        );
        assert!(!mirror_template_is_https(template));
        assert!(mirror_template_is_https(
            "https://ghproxy.cc/<owner>/<repo>"
        ));
        assert!(!mirror_template_is_https("not a url"));
    }

    /// A placeholder may sit in the host (`https://<owner>.mirror.example/...`): the
    /// raw template is not a URL `Url::parse` accepts, but the expanded one is a valid
    /// https URL, so the scheme check has to look at the expanded form.
    #[tokio::test]
    async fn a_host_placeholder_template_still_uses_the_mirror() {
        let template = "https://<owner>.mirror.example/<repo>/releases/download/<version>/<asset>";
        let network = mirror(template);

        assert!(mirror_template_is_https(template));
        assert_eq!(
            MirrorUrlResolver::resolve(
                network.as_ref(),
                "https://github.com/dwall-rs/dwall/releases/download/v0.3.0/latest.json"
            )
            .await,
            "https://dwall-rs.mirror.example/dwall/releases/download/v0.3.0/latest.json"
        );
        assert_eq!(
            MirrorUrlResolver::resolve_raw(
                network.as_ref(),
                "https://github.com/dwall-rs/dwall-assets/raw/refs/heads/main/thumbnails/BigSur/1.avif"
            ),
            "https://dwall-rs.mirror.example/dwall-assets/raw/refs/heads/main/thumbnails/BigSur/1.avif"
        );
        assert_eq!(
            template_host("http://<owner>.mirror.example/<repo>"),
            "owner.mirror.example",
            "an insecure host-placeholder template still names its host"
        );
    }
}
