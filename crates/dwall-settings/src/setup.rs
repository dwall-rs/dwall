//! Application setup

use std::{
    env,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

use logging::Logger;
use tauri::Manager;

use crate::{
    DAEMON_EXE_PATH,
    daemon::{DaemonStartup, daemon_path, plan_daemon_startup, start_and_wait},
    network::HttpClient,
    process::stop_daemon,
    theme::downloader::ThemeDownloader,
    thumbnail::ThumbnailCache,
    window::build_window,
};

pub fn setup_app(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    // Initialise after Tauri has run the single-instance plugin's setup hook. A
    // second launch is focused and exits there, before this function, so it no
    // longer rotates the log of the instance that is already running.
    init_logging()?;

    info!(
        version = app.package_info().version.to_string(),
        build_mode = if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
        "Starting application"
    );

    setup_updater(app)?;

    // Resolve the daemon path synchronously so engine commands work as soon as
    // the webview loads. Previously this ran in a spawned task and could race
    // with the frontend's first `get_engine_status` call.
    // args_os, not args: env::args panics on a non-UTF-8 argument, and this runs
    // before the window exists in a process where a panic is invisible.
    let args: Vec<std::ffi::OsString> = env::args_os().collect();
    debug!(arguments = ?args, "Launch arguments");

    match resolve_daemon_path(&args) {
        Ok(path) => {
            info!(path = %path.display(), "Found daemon exe");
            if DAEMON_EXE_PATH.set(path).is_err() {
                error!("Failed to set daemon exe path");
            }
        }
        Err(e) => error!(error = %e, "Failed to resolve daemon executable path"),
    }

    let config_path = dwall::DWALL_CONFIG_DIR.join("config.toml");
    let config = match dwall::config::ConfigReader::read_from_path(&config_path) {
        Ok(config) => config,
        Err(e) => {
            // A corrupt config must not stop the settings window from opening: the
            // user may have opened it precisely to fix the configuration.
            error!(error = %e, "Failed to read the configuration, falling back to defaults");
            dwall::Config::default()
        }
    };
    // Before anything can ask the webview to show an image. The scope state lives with
    // the app because the scope has no API that removes a pattern (see the function).
    app.manage(AssetScopeState::default());
    allow_asset_directories(app.handle(), &config);

    // A partial download is kept on disk so the next attempt can resume it, but nothing
    // collected the ones whose theme was never tried again — each can be as large as
    // the download budget. Off the setup path, because it walks the themes directory.
    {
        let themes_directory = config.themes_directory().to_path_buf();
        let customized_themes_directory = config.customized_themes_directory().to_path_buf();
        tauri::async_runtime::spawn_blocking(move || {
            let removed = crate::theme::downloader::cleanup_stale_partials(
                &themes_directory,
                &customized_themes_directory,
            );
            if removed > 0 {
                info!(removed = removed, "Removed abandoned theme downloads");
            }
        });
    }

    let should_run_daemon = crate::daemon::should_run(&config);
    // A hand-edited or stale configuration can still name a proxy this machine
    // cannot build a client for. The window has to open anyway: it is the only place
    // the user can correct the value.
    let http_client = match HttpClient::new(config.network()) {
        Ok(client) => client,
        Err(e) => {
            warn!(
                error = %e,
                "Failed to build the HTTP client from the configured proxy; using a direct connection"
            );
            HttpClient::new(None)?
        }
    };

    let theme_downloader = ThemeDownloader::new(http_client.clone());
    app.manage(theme_downloader);

    let thumbnail_cache = ThumbnailCache::new(http_client.clone());
    app.manage(thumbnail_cache);

    // The update check needs the same client, so that the configured proxy applies to
    // the release list it reads for pre-release builds.
    app.manage(http_client);

    build_window(app.app_handle(), "main", "Dwall Settings")?;

    // Only start the daemon when the configuration asks for it; otherwise "stop
    // engine" would be undone every time the settings window opens.
    if !should_run_daemon {
        debug!("Configuration does not require the daemon; not starting it");
        info!("Application setup completed successfully");
        return Ok(());
    }

    // `tauri::async_runtime::spawn`, not `tokio::spawn`: this runs from the setup hook on
    // the main thread, where no Tokio runtime is current. Tauri creates its own runtime on
    // first use, so this works from here; `tokio::spawn` panicked with "there is no reactor
    // running".
    tauri::async_runtime::spawn(async move {
        // A daemon installed anywhere in this session counts, not only the copy
        // next to this executable.
        let already_running = crate::daemon::is_daemon_running().unwrap_or(false);

        match plan_daemon_startup(cfg!(debug_assertions), already_running) {
            DaemonStartup::Start => {
                // Blocking: the daemon counts as started once it owns its mutex.
                match tauri::async_runtime::spawn_blocking(start_and_wait).await {
                    Ok(Ok(())) => info!("Started the daemon"),
                    Ok(Err(e)) => error!(error = %e, "Failed to start the daemon"),
                    Err(e) => error!(error = %e, "Starting the daemon failed"),
                }
            }
            DaemonStartup::Adopt => {
                info!("A daemon is already running, leaving it alone");
            }
            DaemonStartup::Replace => {
                // A debug build must run the daemon it was built alongside, so the
                // installed one is stopped first rather than adopted: adopting it
                // would leave the dev session exercising a release binary.
                // `stop_daemon` waits on the process handle (up to five seconds), so it
                // runs off the async runtime thread that drives the window.
                match tauri::async_runtime::spawn_blocking(stop_daemon).await {
                    Ok(Ok(Some(pid))) => info!(
                        pid = pid,
                        "Stopped the running daemon to start this debug build's daemon"
                    ),
                    Ok(Ok(None)) => info!("No daemon process found to stop"),
                    Ok(Err(e)) => error!(error = %e, "Failed to stop the running daemon"),
                    Err(e) => error!(error = %e, "Stopping the running daemon failed"),
                }

                match daemon_path() {
                    Ok(path) => info!(path = %path.display(), "Starting the debug daemon"),
                    Err(e) => error!(error = %e, "Daemon executable path not configured"),
                }

                match tauri::async_runtime::spawn_blocking(start_and_wait).await {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => error!(error = %e, "Failed to start the debug daemon"),
                    Err(e) => error!(error = %e, "Starting the debug daemon failed"),
                }
            }
        }
    });

    info!("Application setup completed successfully");

    Ok(())
}

/// The roots the asset protocol currently allows and the roots it has forbidden.
///
/// `FsScope` cannot remove a pattern: `forbid_directory` is one-way and outranks every
/// allow. Moving the themes directory back to a root that was already forbidden, or
/// nesting a new root under an old one, therefore cannot be expressed by editing the
/// scope — the process restarts instead and rebuilds it from the configuration.
#[derive(Default)]
struct AssetScopeState {
    roots: Mutex<AssetScopeRoots>,
}

#[derive(Default)]
struct AssetScopeRoots {
    allowed: Vec<PathBuf>,
    forbidden: Vec<PathBuf>,
}

impl AssetScopeState {
    /// Plans the scope change and records it, unless the process has to restart.
    fn plan(&self, requested: &[PathBuf]) -> ScopePlan {
        let mut roots = self
            .roots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let plan = plan_scope(&roots.allowed, &roots.forbidden, requested);

        if !plan.restart {
            for old in &plan.forbid {
                if !roots
                    .forbidden
                    .iter()
                    .any(|blocked| same_path(blocked, old))
                {
                    roots.forbidden.push(old.clone());
                }
            }

            // The requested roots, plus any old root a requested root still covers.
            let mut allowed = plan.allow.clone();
            for old in &roots.allowed {
                if !plan.forbid.iter().any(|dropped| same_path(dropped, old))
                    && !allowed.iter().any(|kept| same_path(kept, old))
                {
                    allowed.push(old.clone());
                }
            }
            roots.allowed = allowed;
        }

        plan
    }
}

/// What [`allow_asset_directories`] should do for a new configuration.
#[derive(Debug, Default, PartialEq, Eq)]
struct ScopePlan {
    /// Roots still allowed but no longer needed: forbid them.
    forbid: Vec<PathBuf>,
    /// Roots the new configuration needs.
    allow: Vec<PathBuf>,
    /// The scope cannot be edited into the requested shape; rebuild it by restarting.
    restart: bool,
}

fn plan_scope(allowed: &[PathBuf], forbidden: &[PathBuf], requested: &[PathBuf]) -> ScopePlan {
    let requested: Vec<PathBuf> = requested.iter().map(|path| normalize(path)).collect();

    // Two overlaps with an earlier forbid cannot be expressed by editing the scope:
    // a requested root inside a forbidden one (the forbid outranks the allow), and a
    // requested root that contains a forbidden one (its subtree stays partly blocked).
    // Either way the scope is rebuilt from scratch.
    if requested.iter().any(|want| {
        forbidden
            .iter()
            .any(|blocked| is_within(blocked, want) || is_within(want, blocked))
    }) {
        return ScopePlan {
            forbid: Vec::new(),
            allow: requested,
            restart: true,
        };
    }

    let mut forbid: Vec<PathBuf> = Vec::new();
    for old in allowed {
        let old = normalize(old);

        // Still reachable through a requested root (including being it).
        if requested.iter().any(|want| is_within(want, &old)) {
            continue;
        }

        // The old root is a parent of a requested root: forbidding it would forbid the
        // child too.
        if requested.iter().any(|want| is_within(&old, want)) {
            return ScopePlan {
                forbid: Vec::new(),
                allow: requested,
                restart: true,
            };
        }

        if !forbid.iter().any(|kept| same_path(kept, &old)) {
            forbid.push(old);
        }
    }

    ScopePlan {
        forbid,
        allow: requested,
        restart: false,
    }
}

/// The path as the scope will see it: `is_allowed` canonicalizes before matching.
fn normalize(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// One comparable form for both spellings of a Windows path.
///
/// A directory that does not exist yet is recorded as `C:\Themes`, while the same
/// directory after `canonicalize` is `\\?\C:\Themes`. Comparing the raw components
/// misses that match, so a forbid recorded before the directory existed would never
/// apply again. Both forms are reduced to one lowercase string without the verbatim
/// prefix and without a trailing separator.
fn comparable(path: &Path) -> String {
    let text = normalize(path).to_string_lossy().replace('/', "\\");

    // `\\?\UNC\server\share` is the verbatim form of `\\server\share`.
    let text = if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
    };

    let mut text = text;
    while text.len() > 3 && text.ends_with('\\') {
        text.pop();
    }

    text.to_lowercase()
}

/// Windows path equality: case-insensitive and blind to the verbatim prefix.
fn same_path(a: &Path, b: &Path) -> bool {
    comparable(a) == comparable(b)
}

/// Whether `candidate` is `root` or inside it.
fn is_within(root: &Path, candidate: &Path) -> bool {
    let root = comparable(root);
    let candidate = comparable(candidate);

    if root == candidate {
        return true;
    }

    let prefix = if root.ends_with('\\') {
        root
    } else {
        format!("{root}\\")
    };

    candidate.starts_with(&prefix)
}

/// Lets the asset protocol read the directories the webview shows images from.
///
/// The scope in `tauri.conf.json` used to be `**/*`, which let the renderer ask for any
/// file on the disk. A pattern there cannot be narrowed to what is actually needed either:
/// the themes directory is whatever the configuration says, and it can be moved. So the
/// configuration is read instead, and only these three directories are reachable through
/// `asset:` — a theme's frames live in the first two, and the library's thumbnails in the
/// cache.
///
/// A root the configuration moves away from is forbidden as well, so it stops being
/// reachable immediately instead of lasting until the next launch. Because a forbid can
/// never be undone, moving back to that root (or nesting a new root under an old one)
/// restarts the app, which rebuilds the scope from the configuration.
pub fn allow_asset_directories(app: &tauri::AppHandle, config: &dwall::Config) {
    let requested: Vec<PathBuf> = [
        config.themes_directory().to_path_buf(),
        config.customized_themes_directory().to_path_buf(),
        dwall::DWALL_CACHE_DIR.join("thumbnails"),
    ]
    .iter()
    .map(|path| normalize(path))
    .collect();

    let plan = app.state::<AssetScopeState>().plan(&requested);

    if plan.restart {
        warn!(
            "The asset protocol scope cannot be narrowed to the new directories; restarting to rebuild it"
        );
        schedule_restart(app);
        return;
    }

    let scope = app.asset_protocol_scope();

    for directory in &plan.forbid {
        match scope.forbid_directory(directory, true) {
            Ok(()) => info!(
                path = %directory.display(),
                "Forbade the asset protocol from a directory the configuration no longer serves"
            ),
            Err(e) => error!(
                error = %e,
                path = %directory.display(),
                "Failed to forbid an obsolete asset directory"
            ),
        }
    }

    for directory in &plan.allow {
        match scope.allow_directory(directory, true) {
            Ok(()) => debug!(
                path = %directory.display(),
                "Allowed the asset protocol to read a directory"
            ),
            Err(e) => error!(
                error = %e,
                path = %directory.display(),
                "Failed to allow the asset protocol to read a directory"
            ),
        }
    }
}

/// Restarts the app after a moment, so the save command's reply reaches the window.
fn schedule_restart(app: &tauri::AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));

        // The user may have closed the settings window while the reply was in flight;
        // restarting then would reopen a window they closed.
        if app.webview_windows().is_empty() {
            return;
        }

        app.restart();
    });
}

/// Locate `dwall.exe` next to the settings executable.
/// Installs the process-wide logger.
///
/// Called from `setup_app`, which Tauri runs after the single-instance plugin has
/// had its chance to focus the existing window and exit. Initialising here keeps a
/// second launch from rotating the log file of the instance that is still running.
fn init_logging() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(debug_assertions)]
    Logger::default().with_target("dwall").init()?;

    #[cfg(not(debug_assertions))]
    {
        use dwall::lazy::DWALL_LOG_DIR;

        let package_name = env!("CARGO_PKG_NAME");
        Logger::default()
            .with_target("dwall")
            .with_file_path(DWALL_LOG_DIR.join(format!("{}.log", package_name)))?
            .init()?;
    }

    Ok(())
}

fn resolve_daemon_path(args: &[std::ffi::OsString]) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let settings_exe_path = args.first().ok_or("Missing executable path in arguments")?;
    let daemon_exe_path = PathBuf::from(settings_exe_path.as_os_str())
        .parent()
        .ok_or("Failed to find parent directory of settings exe")?
        .join("dwall.exe");

    if !daemon_exe_path.is_file() {
        return Err(format!(
            "Daemon executable does not exist at {}",
            daemon_exe_path.display()
        )
        .into());
    }

    Ok(daemon_exe_path)
}

fn setup_updater(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    debug!("Initializing update plugin");

    app.handle()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .map_err(|e| {
            error!(error = %e, "Failed to initialize update plugin");
            e
        })?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    /// A directory holding a settings executable, and optionally a daemon next to it.
    fn scratch(name: &str, with_daemon: bool) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dwall_setup_{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let settings = dir.join("dwall-settings.exe");
        fs::write(&settings, b"").unwrap();

        if with_daemon {
            fs::write(dir.join("dwall.exe"), b"").unwrap();
        }

        settings
    }

    #[test]
    fn the_daemon_is_looked_for_next_to_the_settings_executable() {
        let settings = scratch("beside", true);

        let resolved = resolve_daemon_path(&[settings.as_os_str().to_os_string()]).unwrap();

        assert_eq!(resolved, settings.parent().unwrap().join("dwall.exe"));
    }

    /// env::args() panics on a non-UTF-8 argument, and this runs before the window
    /// exists; the OsString path has to stay usable.
    #[cfg(windows)]
    #[test]
    fn a_non_utf8_argument_is_handled_instead_of_panicking() {
        use std::os::windows::ffi::OsStringExt;

        let args = [std::ffi::OsString::from_wide(&[0xD800, 0x002E])];

        assert!(resolve_daemon_path(&args).is_err());
    }

    #[test]
    fn a_missing_daemon_is_an_error_rather_than_a_guess() {
        let settings = scratch("missing", false);

        let error = resolve_daemon_path(&[settings.as_os_str().to_os_string()]).unwrap_err();

        assert!(
            error.to_string().contains("does not exist"),
            "the message names what is missing: {error}"
        );
    }

    #[test]
    fn a_directory_named_like_the_daemon_is_not_one() {
        let settings = scratch("directory", false);
        fs::create_dir(settings.parent().unwrap().join("dwall.exe")).unwrap();

        assert!(
            resolve_daemon_path(&[settings.as_os_str().to_os_string()]).is_err(),
            "an executable is a file, not a directory with that name"
        );
    }

    #[test]
    fn no_arguments_is_an_error() {
        assert!(resolve_daemon_path(&[]).is_err());
    }

    // ── asset protocol scope ───────────────────────────────────────────────

    /// A real directory, so `normalize` canonicalizes the way the scope does.
    fn scope_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dwall_scope_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        dir
    }

    #[test]
    fn moving_a_root_forbids_the_old_one() {
        let old = scope_dir("old");
        let new = scope_dir("new");

        let plan = plan_scope(std::slice::from_ref(&old), &[], std::slice::from_ref(&new));

        assert!(!plan.restart);
        assert_eq!(plan.forbid, vec![normalize(&old)]);
        assert_eq!(plan.allow, vec![normalize(&new)]);

        let _ = fs::remove_dir_all(old);
        let _ = fs::remove_dir_all(new);
    }

    #[test]
    fn moving_back_to_a_forbidden_root_restarts() {
        let old = scope_dir("back");
        let other = scope_dir("other");

        let blocked = [normalize(&old)];
        let plan = plan_scope(
            std::slice::from_ref(&other),
            &blocked,
            std::slice::from_ref(&old),
        );

        assert!(plan.restart);
        assert!(plan.forbid.is_empty());

        let _ = fs::remove_dir_all(old);
        let _ = fs::remove_dir_all(other);
    }

    #[test]
    fn a_requested_root_containing_a_forbidden_one_restarts() {
        let parent = scope_dir("containing");
        let child = parent.join("child");
        fs::create_dir_all(&child).unwrap();

        let plan = plan_scope(&[], &[normalize(&child)], std::slice::from_ref(&parent));

        assert!(
            plan.restart,
            "the new root would still contain a forbidden subtree"
        );

        let _ = fs::remove_dir_all(parent);
    }
    #[test]
    fn a_root_under_an_old_one_restarts_instead_of_forbidding_the_parent() {
        let parent = scope_dir("parent");
        let child = parent.join("child");
        fs::create_dir_all(&child).unwrap();

        let plan = plan_scope(
            std::slice::from_ref(&parent),
            &[],
            std::slice::from_ref(&child),
        );

        assert!(
            plan.restart,
            "forbidding the parent would forbid the child too"
        );
        assert!(plan.forbid.is_empty());

        let _ = fs::remove_dir_all(parent);
    }

    #[test]
    fn an_unchanged_root_leaves_the_scope_alone() {
        let root = scope_dir("same");

        let plan = plan_scope(
            std::slice::from_ref(&root),
            &[],
            std::slice::from_ref(&root),
        );

        assert!(!plan.restart);
        assert!(plan.forbid.is_empty());
        assert_eq!(plan.allow, vec![normalize(&root)]);

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn path_comparison_is_case_insensitive_and_prefix_bound() {
        assert!(same_path(Path::new("C:\\Themes"), Path::new("c:\\themes")));
        assert!(same_path(
            Path::new(r"C:\Themes"),
            Path::new(r"\\?\C:\Themes")
        ));
        assert!(same_path(
            Path::new(r"\\server\share"),
            Path::new(r"\\?\UNC\server\share")
        ));
        assert!(is_within(
            Path::new("C:\\Themes"),
            Path::new("C:\\Themes\\Sub")
        ));
        assert!(!is_within(Path::new("C:\\Themes"), Path::new("C:\\Other")));
        assert!(is_within(Path::new("C:\\"), Path::new("C:\\Themes")));
    }

    #[test]
    fn a_root_recorded_before_it_existed_still_matches_its_canonical_form() {
        let dir = std::env::temp_dir().join(format!("dwall_scope_absent_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        // Absent: the recorded form is the raw path, not the verbatim canonical one.
        let before = plan_scope(std::slice::from_ref(&dir), &[], std::slice::from_ref(&dir));
        assert!(!before.restart);

        fs::create_dir_all(&dir).unwrap();

        // Exists now: canonicalization adds `\\?\`, and the same root must still match.
        let after = plan_scope(&before.allow, &[], std::slice::from_ref(&dir));
        assert!(
            after.forbid.is_empty(),
            "the same root must not look like a move once it exists"
        );

        // A forbid recorded while absent must match the canonical path too.
        let blocked = plan_scope(&[], &before.allow, std::slice::from_ref(&dir));
        assert!(blocked.restart, "the recorded forbid must still apply");

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn the_scope_state_moves_forbids_and_restarts() {
        let first = scope_dir("state_first");
        let second = scope_dir("state_second");
        let state = AssetScopeState::default();

        let initial = state.plan(&[normalize(&first)]);
        assert!(!initial.restart);
        assert!(initial.forbid.is_empty());

        let moved = state.plan(&[normalize(&second)]);
        assert!(!moved.restart);
        assert_eq!(moved.forbid, vec![normalize(&first)]);

        let back = state.plan(&[normalize(&first)]);
        assert!(back.restart, "a forbidden root cannot be allowed again");

        let parent = state.plan(&[normalize(first.parent().unwrap())]);
        assert!(
            parent.restart,
            "a requested root containing a forbidden one cannot be allowed either"
        );

        let _ = fs::remove_dir_all(first);
        let _ = fs::remove_dir_all(second);
    }
}
