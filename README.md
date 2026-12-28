<p align="center">
<img height="64" width="64" src="./crates/dwall-settings/icons/128x128.png" />
<br/>
<a href="https://github.com/dwall-rs/dwall/releases/latest"><img src="https://img.shields.io/github/downloads/dwall-rs/dwall/total.svg?style=flat-square" alt="GitHub releases"/></a>
<img src="https://img.shields.io/badge/Windows%2010-%230079d5.svg?style=for-the-badge&logo=Windows%2010&logoColor=white)" alt="Windows 10" height="20" />
<img src="https://img.shields.io/badge/Windows%2011-%230079d5.svg?style=for-the-badge&logo=Windows%2011&logoColor=white)" alt="Windows 11" height="20" />
<br/>
English | <a href="./README.zh-CN.md">简体中文</a>
</p>

# DWALL

A Windows dynamic-wallpaper app that follows the **sun's position**, not a clock: it
computes solar altitude and azimuth locally and applies the theme frame that matches,
moving the system light/dark theme and the lock screen with it (the theme switch is on by
default and can be turned off). The always-on part is a single-threaded Rust daemon whose
private working set — the figure Task Manager's Memory column shows — is about 2 MB,
with 3–8 MB of private bytes committed once it has applied a wallpaper; the executable
itself is 0.63 MB. The settings window is a separate process that only runs while it is
open.

## How it compares

| | DWALL | [WinDynamicDesktop](https://github.com/t1m0thyj/WinDynamicDesktop) | [Auto Dark Mode](https://github.com/AutoDarkMode/Windows-Auto-Night-Mode) |
| --- | --- | --- | --- |
| Frame chosen by | Solar altitude/azimuth match | Day/night and sunrise/sunset times | — (theme switching) |
| System light/dark theme | Switched, by solar position | Not switched | Switched — its core feature |
| Lock screen | Yes | Yes | Not documented |
| Per-monitor themes | Yes | Yes | Yes |
| Scripting / automation | None | PowerShell scripts, CLI | Scripts, conditions, hotkeys |
| Always-on cost | ≈2 MB daemon (private working set), no tray icon | Not documented; ~70 MB app with tray icon | Not documented; tray icon |
| Architectures / languages | x64 / 6 | x86, x64, ARM64 / ~55 offered | x64, ARM64 / 31 |
| Distribution | GitHub releases | GitHub, Microsoft Store, winget, Scoop, Chocolatey | GitHub, Microsoft Store, winget |
| Licence | AGPL-3.0-only | MPL-2.0 | GPL-3.0 |

Each fact above is sourced from the other project's own material; the full matrix and
the cases where they are the better choice are in [docs/](./docs/README.md).

## Features

- **Solar scheduling** — frames are matched to the sun's position; the 15-theme catalogue uses 5 to 24 frames per theme.
- **System theme with it** — light/dark is switched on the same calculation (on by default; the switch is in the settings page).
- **Lock screen** — optionally mirrors the wallpaper's theme and frame.
- **Per-monitor themes** — a different theme per display, reapplied when monitors change.
- **Daily random theme** — optionally draw one theme per day from a pool you choose.
- **Adjustable check interval** — wakes for the sun's next frame or light/dark threshold; re-checks at most every 1 s to 1 h (default 15 s).
- **On battery** — optionally force dark mode and keep one fixed wallpaper while unplugged; the solar path resumes on AC.
- **Your own themes** — a directory with `theme.toml` and images; see [docs/custom-themes.md](./docs/custom-themes.md).
- **Headless mode** — the same binary runs from a config file, with a CLI; see [docs/headless.md](./docs/headless.md).
- **Restricted networks** — mirror templates and SOCKS5 for theme downloads.
- **Six languages, no telemetry** — English, Simplified/Traditional/Hong Kong Chinese, Japanese, Korean.

## Requirements

64-bit Windows 10 or 11. The settings window needs the WebView2 runtime (present on
current Windows; the installer covers it); the daemon needs neither WebView2 nor
administrator rights. Heavily trimmed Windows images are not supported.

## Install

1. Download the installer (`Dwall.Settings_<version>_x64-setup.exe`) from the
   [latest release](https://github.com/dwall-rs/dwall/releases/latest) and run it — it
   installs per user, so no administrator rights are required.
2. Daemon only, or a managed/headless machine: take
   `Dwall_<version>_x64-daemon.zip` instead and follow [docs/headless.md](./docs/headless.md).

winget and Scoop manifests are prepared but not submitted to those repositories yet.

## Usage

1. Run DWALL and allow location access, or set coordinates manually in the settings page.
2. Pick a theme in the sidebar. Themes that are not downloaded yet show a **Download**
   button and cannot be picked until it finishes; once downloaded, **Apply** uses it.
3. With several monitors, select the display in the monitor selector and repeat step 2
   for each one.
4. Optionally enable the lock-screen wallpaper.
5. DWALL keeps running in the background — there is no tray icon; the settings window is
   started again from the Start menu.

## Screenshots

![home](images/home.avif)

![settings](images/settings.avif)

## Logs

Level is `info`; set `DWALL_LOG` (a plain level such as `debug`, or `dwall=debug`) to
change it. Builds made with the `log-max-level-info` feature — what
`bun run build:daemon` and the published installer produce — are compiled without the
`debug`/`trace` statements, so only `info`, `warn` and `error` can appear there; a plain
`cargo build --release` and the nightly daemon keep them. The daemon writes to
`%LOCALAPPDATA%\com.thep0y.dwall\log\dwall.log` and rotates the previous file into
`backup\` on each start; the settings window opens the folder for you.

## Frequently asked questions

**Why are the settings window and the daemon separate processes?**
They started as one process with a tray icon, and the aim is a background cost of a few
megabytes, so the GUI toolkit, webview and HTTP client were moved into a window that
exists only while it is open. The trade-off is no IPC: the two share `config.toml`, and
the window polls the daemon's state instead of being notified. The same reasoning is why
there is no tray icon — a tray process costs more than the daemon it would control.

**Theme downloads fail.** Wallpaper sets are hosted on GitHub, which some networks
cannot reach. Set a mirror template in the settings page, for example
`https://ghproxy.cc/https://github.com/<owner>/<repo>/releases/download/<version>/<asset>`
for a prefixing proxy. A host-swap template such as
`https://kkgithub.com/<owner>/<repo>` only works for thumbnails/raw files (a theme
archive download needs `<asset>`). Thumbnails come from the same host and need the
same setting.

**The window used the network when I opened it.** It checks for a new version once per
start — the release list on `api.github.com`, which names the version — and tells you if
there is one. The installer comes from the host your settings choose: a configured SOCKS5
proxy, or an https mirror template that carries `<owner>`, `<repo>` and `<asset>`, is used
as it is. Mirror templates must be https — a plain-http one is ignored — and a template
that cannot express a release asset (for example a host-swap template without `<asset>`)
does not count for updates. A machine in the `Asia/Shanghai` time zone without a usable
proxy or template downloads from the
[GitCode mirror](https://gitcode.com/dwall-rs/dwall-release) instead of GitHub. A check
that cannot reach GitHub stays silent rather than showing a failure you did not ask
for, and nothing is downloaded or installed until you press the button in the About
section.

**Can I use my own wallpapers?** Yes — a custom theme is a directory containing a
`theme.toml` manifest (schema 1) plus its images. See
[docs/custom-themes.md](./docs/custom-themes.md). The curated sets remain the easiest
option, since their frames are already aligned with the sun's path.

**Can I contribute a wallpaper set?** Open an issue describing the concept (and where
the images can be fetched); suitable sets can be added to the curated catalogue.

## Contributing and licence

Issues and pull requests are welcome. DWALL is licensed under
[AGPL-3.0-only](./LICENSE); the source is in `crates/` (Rust) and `src/` (frontend),
with [AGENTS.md](./AGENTS.md) describing the layout and conventions.
