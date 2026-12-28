# Running the daemon on its own (headless)

`dwall.exe` does not need the settings window: it reads `config.toml`, applies the
wallpaper matching the current solar position, and can start at sign-in. Use it on
machines where the GUI is unnecessary — kiosks, LTSC/Server images, VM templates —
or when configuration is managed by hand, dotfiles or MDM/GPO. It needs no WebView2
runtime and no administrator rights: all state is per-user.

The daemon reads theme directories and nothing else. Downloading themes, mirrors and
thumbnails live in the settings app, so a headless install deploys themes itself.

## Getting the binary

Download `Dwall_<version>_x64-daemon.zip` (or `Dwall_nightly_x64-daemon.zip` for
nightly) from the [releases page](https://github.com/dwall-rs/dwall/releases) and
unpack it anywhere. The archive contains `dwall.exe`, the licence, a short
`README.txt`, this document, the theme format and `SHA256SUM.txt`; verify a download
against the `.sha256` asset published next to it.

Alternatives: copy `dwall.exe` from an existing installation — the installer is
per-user, so the default location is `%LOCALAPPDATA%\Dwall Settings\dwall.exe`; a
per-machine install puts it under `%ProgramFiles%\Dwall Settings` instead — or build
it:

```sh
bun run build:daemon   # cargo build -p dwall --release --features build-script,log-max-level-info
```

## Configuration

| | |
| --- | --- |
| Default path | `%APPDATA%\dwall\config.toml` |
| Override | `--config <PATH>` (also `--config=<PATH>`) |
| Validate | `--check-config` |

The first run writes a default file with a comment header there, so there is always
something to edit; every key is optional and falls back to its default.
Top-level keys this version does not recognize are ignored and logged as a warning —
on the console for `--check-config`, in the log file when the daemon runs: a misspelled
key keeps its default instead of making the file invalid. It covers
wallpaper mode (`fixed` per monitor, or `random` with an optional pool drawn daily),
the theme directories, the update interval in seconds (default 15, range 1–3600),
image format, system light/dark switching (on by default), lock-screen wallpaper,
the on-battery options and the position source (automatic via Windows Geolocator, or
manual coordinates).

Some of those keys are worth knowing the reasoning behind:

- **`interval`** (default 15) is how long the daemon waits before it recomputes
  everything anyway. The wallpaper itself no longer follows it: after every cycle the
  daemon works out when the sun will next change what it would apply — the frame
  boundary of each configured theme plus the sunrise/sunset threshold — and sleeps until
  then. The search scans ahead in 30-second steps, so a change that reverses inside one
  step is missed; every other switch happens at the instant it should rather than up to
  an interval late. A large `interval` therefore costs nothing in accuracy (with
  `interval = 600` the frame used to change up to ten minutes late). It is still a
  wakeup: the wait is capped at the interval, so a small one wakes the daemon that
  often (`interval = 1` means one cycle per second). What a large one buys is the worst
  case: a clock jump, a machine resumed from sleep, a theme edited on disk or a
  position that moved are all picked up within one interval, so it should stay
  comfortably below a day.
- **`position_source.cache_minutes`** (default 120, only for automatic coordinates) is
  how long a location reading is reused. The daemon cannot tell whether the machine
  moved, so this trades accuracy for how often Windows reads the location sensor — a
  refresh forces a real reading, because the platform's own cache only covers a minute.
  Two hours is the compromise: a stationary machine wakes the sensor 12 times a day
  instead of 48, and a laptop that changed city is still corrected a few times a day.
  A 30-minute-old reading after 50 km of travel (100 km/h) picks a neighbouring frame
  0.5–2.9% of the day; the same reading after 450 km (900 km/h) reaches 4–30%, so on a
  flight the wallpaper is visibly wrong until the next refresh — set it to 10 or 15 on a
  laptop that travels. The two ends of the range are: **`0` reads the position on every
  calculation** (no cache at all), and **a negative value reads it once at start and
  never again**, which is what a desktop that does not move wants — there is nothing to
  refresh and the sensor is never woken. The refresh itself is cheap (245 forced readings
  added 0.2 MB and ten handles, and each took about 0.2 s). Manual coordinates avoid
  location access altogether.
- **`dark_on_battery`** (default `false`) and **`battery_wallpaper`** (a path, unset by
  default) are the on-battery pair. With `dark_on_battery` the system switches to the
  dark theme while the machine is unplugged and back to the solar choice on AC. With
  `battery_wallpaper` the daemon stops computing the sun altogether and keeps that one
  image on every monitor (and the lock screen) until power returns; if the file is
  missing it logs a warning and falls back to the solar wallpapers rather than showing
  nothing. Both are ignored when the machine reports no battery, as a desktop does.
- **The light/dark switch** follows the standard sunrise/sunset definition: Light
  starts when the sun's geometric centre rises to −0.833° (the upper limb at the
  horizon: 16′ mean solar semidiameter plus 34′ mean refraction) and Dark starts
  when it falls below it. The comparison uses geometric altitude, not the
  refraction-corrected altitude the wallpaper match uses, so refraction is counted
  once. It is a sea-level, average-atmosphere convention; the real visible sunrise
  depends on weather and on the horizon. There is no dead zone: the switch happens
  at the crossing, so the scheduler and the applied scheme agree.

### Pausing the theme switch

The window has a button for this, and it is the same mechanism a headless install can
use by hand: while `%APPDATA%\dwall\color_scheme_pause.json` exists and its `until`
has not passed, the daemon leaves the system light/dark theme alone and keeps applying
wallpapers.

```json
{ "until": 1762016400, "cause": "manual" }
```

- `until` is Unix seconds. `cause` is `manual` when the user asked for the pause and
  `external` when the daemon noticed the theme change itself; the window only uses it
  to explain why it is paused.
- Delete the file to resume immediately. A pause that has run out is cleared on the
  next cycle; the theme then follows the sun again.
- Pauses last an hour and cover the on-battery dark switch too: "do not change my
  theme" means all of it. `auto_detect_color_scheme = false` still turns the feature
  off entirely, and needs no file.
`--config` also moves `random_selection.json` next to the chosen file, so
independent configurations coexist. The settings window always uses the default
path, so it does not see a daemon started with `--config` elsewhere.

## Commands

| Command | Meaning |
| --- | --- |
| *(none)* | Run the daemon in the foreground. |
| `--config <PATH>` | Use a configuration file other than the default. |
| `--check-config` | Validate the configuration, print a summary, apply nothing. |
| `--once` | Apply one update cycle and exit. |
| `--install-autostart` | Register this executable to start at sign-in. |
| `--uninstall-autostart` | Remove that registration. |
| `-h`/`--help`, `-V`/`--version` | Usage / version. |

| Exit code | Meaning |
| --- | --- |
| 0 | Success, including "a daemon is already running". |
| 1 | Fatal error while running, or `--once` could not apply a wallpaper to any configured monitor. |
| 2 | Unusable command line. |
| 3 | Invalid or unreadable configuration. |
| 4 | Auto-start registration failed. |
| 5 | `--once` refused: a daemon already runs. |
| 6 | **No location.** `[position_source] type = "AUTOMATIC"` is in use, but Windows has location switched off or has denied it for this app, so the daemon has no position to compute the sun from. It stops instead of guessing one; the log line names the setting that fixes it. |

### What makes the daemon stop

The daemon is built to keep running: a cycle in which every configured monitor fails, an
unplugged monitor, a shell that does not answer, a location service that is still starting
after sign-in — all of those are retried with an exponential backoff (5 s doubling to
300 s), because a daemon that disappears at logon is worse than one that keeps trying, and
nothing would start it again. A partial failure — one monitor, or the lock screen, while
the rest applies — does not fail the cycle and keeps the normal cadence.

The single exception is exit code 6. Automatic coordinates with location switched off is
not a failure to retry but the user's own setting, and the alternative — carrying on with
the last position the daemon happened to see — would silently track the wrong sun for a
machine that moved. It stops, writes the reason (with the setting to change) to the log,
and the settings window shows that line as the engine's last error until you either allow
location or switch to `[position_source] type = "MANUAL"` and start it again.

### Invoking it from a shell

`dwall.exe` is a **GUI-subsystem** executable, so auto-start never flashes a console
window — and `cmd`/PowerShell therefore return to the prompt without waiting, which
means a bare `dwall.exe --check-config` shows its output but gives the shell no exit
code. `cmd /c dwall.exe --check-config` does **not** wait either; it returns at once,
before the child has printed anything. In scripts, use a waiting invocation:

```powershell
$check = Start-Process dwall.exe -ArgumentList --check-config -Wait -PassThru
if ($check.ExitCode -ne 0) { Write-Error "configuration is broken" }
```

Task Scheduler waits by itself and records the exit code as the task's "Last Run
Result", so a scheduled `--once` needs no wrapper.

## Auto-start

```console
> dwall.exe --install-autostart
auto-start registered: "C:\tools\dwall\dwall.exe"
```

This writes one value (name `Dwall`, quoted command line) under
`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`: per-user, no administrator
rights, and the same entry the settings window's "start at login" switch manages.
There is only one, so installing from a second copy replaces the first and says so:

```console
> dwall.exe --install-autostart
replacing the existing auto-start entry: "C:\Users\you\AppData\Local\Dwall Settings\dwall.exe"
auto-start registered: "C:\tools\dwall\dwall.exe"
```

Check what is registered with
`reg query "HKCU\Software\Microsoft\Windows\CurrentVersion\Run" /v Dwall`. Entries
written before the command line was quoted are still recognised, so an older entry
does not look "off"; installing once rewrites it in the quoted form.

Starting this way is silent: release builds are GUI-subsystem executables, and the
settings window launches the daemon with `CREATE_NO_WINDOW` as well. A **debug** build
(`cargo run -p dwall`, `bun run dev`) is a console application, which would open a
console window at every logon, so `--install-autostart` warns when asked to register
one and the release archives are checked to be GUI-subsystem before packaging.

For a scheduled task instead (a delay, a specific user, restart on failure), point
the action at `dwall.exe` directly rather than using both mechanisms.

## Themes

A theme is a directory holding a `theme.toml` manifest (`schema = 1`) plus its
images and optional thumbnails; the format is documented in
[custom-themes.md](./custom-themes.md). Put themes in `themes_directory`, or your
own in `customized_themes_directory`, and point either key elsewhere if you prefer.
The daemon picks new directories up on its next cycle.

## Logs

| | |
| --- | --- |
| File | `%LOCALAPPDATA%\com.thep0y.dwall\log\dwall.log` |
| Rotation | Each start moves the previous file to `log\backup\dwall_<unix-seconds>.log`. |
| Verbosity | `DWALL_LOG=debug` or `DWALL_LOG=dwall=debug` in the daemon's environment. |

Builds made with the `log-max-level-info` feature — what `bun run build:daemon` and the
published installer produce — compile `debug!`/`trace!` out, so there `DWALL_LOG` can
only raise the level up to `info`. A plain `cargo build --release`, `bun run stage` and
the nightly daemon keep the verbose statements, where `DWALL_LOG=debug` applies.

## Living next to the settings app

- Both binaries share one configuration file; there is no IPC. The window polls the
  daemon's state, and a config edit is picked up through the file's modification time.
- **One daemon per session**: it holds the mutex `Local\com.thep0y.dwall.daemon` for
  its lifetime, so a second copy — the installer's, a portable one, a duplicate
  auto-start entry — exits with `dwall is already running; this instance exits`
  instead of fighting over the desktop. Only builds that have the lock honour it: a
  copy old enough to predate it holds none, so update the installed version before
  relying on the guard.
- The settings window detects the daemon by that mutex and stops it by executable
  name, so it can see and stop a daemon it did not start.

## Updating and uninstalling

Updating means replacing `dwall.exe` and restarting the daemon; the in-app updater
belongs to the settings app. The `Run` entry stores the path, so keeping the
location is enough.

```console
> dwall.exe --uninstall-autostart
```

Then delete the folder, and — only if no settings app uses them — the per-user data
directories `%APPDATA%\dwall` (configuration, downloaded and customised themes,
`random_selection.json`) and `%LOCALAPPDATA%\com.thep0y.dwall` (`log\`, thumbnail
cache). Themes can be large, so check before deleting.

## Package managers

winget and Scoop manifests are templates under `.packaging/`, rendered from a
release's checksum, so a submission is a copy rather than four hand-edited files:

```console
> ./.scripts/package-daemon.ps1 -Version 0.2.5
> ./.scripts/render-package-manifests.ps1 -Version 0.2.5 -Validate
```

Copy the result from `dist-manifests/winget/` into
`manifests/t/thep0y/Dwall/<version>/` in
[microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs), or
`dist-manifests/scoop/dwall.json` into a Scoop bucket. Neither package is published
yet, so `winget install thep0y.Dwall` only works once the manifest is merged — the
release archive works today and is what it installs (as a portable package exposing
`dwall` on `PATH`).

## Troubleshooting

| Symptom | Check |
| --- | --- |
| `--check-config` exits 3 | The parse error names the offending line. A theme directory that does not exist is *reported* as `(missing)` and still exits 0, so a configuration can be checked before its themes are deployed. |
| Wallpaper never changes | The log's first lines: a missing theme directory, an empty monitor map and random mode with no themes all warn there. |
| A monitor keeps failing | The failure set is logged at `WARN` once per distinct set, then at `DEBUG` while it repeats (compiled out in the shipped build); the failed image is part of the set, so a persistent apply failure is re-warned when the frame changes. When every configured monitor fails the cycle also fails: an `ERROR` and the daemon backs off — 5 s doubling to 5 minutes — until it works again; `--once` exits 1 in that situation. When only some monitors, or only the lock screen, fail while the rest applies, the daemon keeps running at its normal cadence. A monitor with no theme configured is not an error. |
| `--once` exits 5 | A daemon already runs; stop it from the settings window or Task Manager. |
| Exits 6, "location access was denied" / "location service is off" | Turn location on for desktop apps (Settings → Privacy & security → Location), or set `[position_source] type = "MANUAL"` with coordinates and start the daemon again. It will not fall back to the last position it saw — a machine that moved would follow the wrong sun, so it stops and says so instead. |
| Nothing on the console | Read the log file — and remember the shell caveat above. |
| Wallpaper stops after an edit | A broken config is not fatal: the daemon keeps running on the last configuration it could read, watches the file every 5 s and reloads it when it changes. The first failure is logged (an ERROR plus a WARN that the previous configuration is still in use); repeats of the same failure are demoted to DEBUG, so a persistent one adds at most one such pair every five minutes — unless the error itself changes, which is reported at once. A daemon that has never read a valid configuration applies nothing and logs the first failure as an ERROR (no WARN accompanies it). A parse or validation failure is deterministic for the bytes on disk, so the file is read again only when it changes (and at least every five minutes, in case a coarse filesystem clock hides the write) — a different failure is reported at once, the same one is not repeated; an I/O failure (a lock, a share that is not reachable) is retried every 5 s, and the same ERROR is repeated at most every five minutes. |
