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
`<asset>`; without it the resolver keeps the original GitHub URL instead of
building a URL that is guaranteed to 404.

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
works for raw files but cannot express a release asset, so theme downloads and update
checks fall back to GitHub.

The template applies to file downloads only: thumbnails, theme archives and the
`latest.json` updater manifest. The release-list request the updater makes to
`api.github.com` is not rewritten, because a download mirror is not an API proxy and
the API response is not a file the template can name.

The settings window stores this template in `config.toml` as the string value of
`network`; an empty value is the same as no mirror.

## How a machine picks the update host

The update check asks GitHub which release exists, for every channel and every
region. Only the download follows the machine:

| SOCKS5 proxy or mirror template | Time zone | Downloads from |
| --- | --- | --- |
| configured | any | GitHub, through that proxy or template |
| none | `Asia/Shanghai` | the [GitCode mirror](https://gitcode.com/dwall-rs/dwall-release) |
| none | anything else | GitHub |

A configured proxy or mirror wins over the time zone because it is the user's own
answer to the question the time zone is used to guess: GitHub is reachable through
it, and routing the download somewhere else would ignore the setting.

The GitCode mirror carries the same signed installer as the GitHub release, and the
updater verifies it against the same key before installing. Its release list API is
never used — it answers 429 under a shared anonymous quota — so the mirror is only
ever a host for the manifest and the installer, never the source of truth about
which version exists.
