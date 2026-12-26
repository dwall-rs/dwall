# GitHub mirror templates

Dwall downloads themes, thumbnails and update manifests from GitHub. A mirror
template rewrites those URLs through a host that can reach GitHub when the direct
connection cannot.

## Placeholders

| Placeholder | Meaning |
| --- | --- |
| `<owner>` | GitHub owner, for example `dwall-rs` |
| `<repo>` | Repository name, for example `dwall-assets` |
| `<version>` | Release tag, for example `v0.3.0` |
| `<asset>` | Release asset name, for example `Big Sur.zip` |

A template must contain `<owner>` and `<repo>`. Release downloads also need
`<asset>`; without it the resolver keeps the caller's URL instead of building one
that is guaranteed to 404 — that URL is GitHub's, except that an updater in
`Asia/Shanghai` with no proxy or usable template is addressing GitCode (see below).

The template must be an `https` URL; a placeholder may also sit in the host
(`https://<owner>.mirror.example/...`). A plain-http template is ignored — one warning
naming its host is logged and whatever URL the caller passed is used unchanged
(thumbnails and theme archives: the original GitHub URL; the updater manifest: the
host chosen by the time-zone rule below, which may be GitCode). Theme archives carry no
signature, so sending them over plain http would let anyone on the path replace them;
release builds also reject a non-https updater endpoint.

## Examples

Host-swapping proxy for thumbnails and raw files:

```text
https://ghproxy.example/https://github.com/<owner>/<repo>
```

Release-asset proxy:

```text
https://ghproxy.example/https://github.com/<owner>/<repo>/releases/download/<version>/<asset>
```

A template that only swaps the host (for example `https://kkgithub.com/<owner>/<repo>`)
works for raw files but cannot express a release asset, so theme downloads fall back to
GitHub, and an update in `Asia/Shanghai` uses GitCode instead (the template is not a
route for a release asset).

The template applies to file downloads only: thumbnails, theme archives and the
`latest.json` updater manifest. The release-list request the updater makes to
`api.github.com` is not rewritten, because a download mirror is not an API proxy and
the API response is not a file the template can name.

The settings window stores this template in `config.toml` as the string value of
`network`; an empty value is the same as no mirror.

## How a machine picks the update host

The update check asks GitHub which release exists, for every channel and every
region. Only the download follows the machine:

| SOCKS5 proxy or https release-asset template | Time zone | Downloads from |
| --- | --- | --- |
| configured | any | GitHub, through that proxy or template |
| none, a non-https template, or one without `<owner>`/`<repo>`/`<asset>` | `Asia/Shanghai` | the [GitCode mirror](https://gitcode.com/dwall-rs/dwall-release) |
| same | anything else | GitHub |

A configured proxy, or an https template with `<owner>`, `<repo>` and `<asset>`, wins
over the time zone because it is the user's own answer to the question the time zone is
used to guess: GitHub is reachable through it, and routing the download somewhere else
would ignore the setting. A template that is not `https`, or cannot express a release
asset (no placeholders, or a host-swap template without `<asset>`), is not a route for
updates: the time zone rule above applies as if no template were configured (GitCode in
`Asia/Shanghai`, GitHub otherwise).

The GitCode mirror carries the same signed installer as the GitHub release, and the
updater verifies it against the same key before installing. Its release list API is
never used — it answers 429 under a shared anonymous quota — so the mirror is only
ever a host for the manifest and the installer, never the source of truth about
which version exists.
