//! Daemon process: watches the config, runs theme update cycles and handles
//! random wallpaper mode.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::thread::sleep;
use std::time::SystemTime;
use std::time::{Duration, Instant};

use time::{Date, Month, OffsetDateTime};

use crate::DwallResult;
use crate::config::{
    Config, ConfigReader, ConfigWriter, MonitorSpecificWallpapers, WallpaperMode, config_path,
};
use crate::config_watcher::ConfigWatcher;
use crate::error::{ConfigError, DwallError};
use crate::lazy::DWALL_CONFIG_DIR;
use crate::platform::{ColorSchemeScheduler, DisplayMonitorProvider, Positioner, WallpaperSetter};
use crate::solar::GeographicPositionProvider;
use crate::theme::{DailyRandomThemeSelector, filter_themes_by_pool, is_theme_directory};
use crate::theme_engine::ThemeEngine;

/// Backoff before retrying a cycle that failed.
const FAILURE_BACKOFF_BASE: Duration = Duration::from_secs(5);

/// Ceiling for the failure backoff.
///
/// A condition that never clears (location access denied, the location service
/// off, a wedged shell) must not turn into an ever-widening gap, so the wait
/// stops growing here and the daemon keeps trying every few minutes.
const FAILURE_BACKOFF_MAX: Duration = Duration::from_secs(300);

/// How often a failed configuration read is retried, and how often the file is
/// checked for a change while a deterministic failure waits.
const CONFIG_RETRY_DELAY: Duration = Duration::from_secs(5);

/// How often the same configuration read failure may be reported at ERROR.
///
/// The retry runs every CONFIG_RETRY_DELAY, so an unreadable file at the retry cadence
/// is 720 records an hour — enough to rotate the 5 MB live log (and its five backups)
/// through in hours and destroy the history that would explain the failure. Both lines
/// a failure writes (the error and "keeping the last readable configuration") go
/// through this decision: the first failure is reported, repeats are debug! until the
/// interval has passed.
const CONFIG_FAILURE_LOG_INTERVAL: Duration = Duration::from_secs(5 * 60);

/// How long random mode waits before trying again when no theme could be selected.
///
/// An empty pool, a theme directory that has not been created yet, or a persisted
/// draw that no longer exists all leave the mode without a theme. The daemon used to
/// only log a warning once and then never look again, so installing the first theme
/// after start-up did not recover random mode until the next restart.
const RANDOM_SELECTION_RETRY: Duration = Duration::from_secs(60);

/// How long the daemon sleeps before re-checking the configuration file.
///
/// The file used to be checked once per cycle, at the top of the loop, so a setting
/// saved in the window waited out the whole interval before the daemon even looked
/// at it: the machine this was measured on runs `interval = 600`, i.e. up to ten
/// minutes. Only "apply theme" restarts the daemon, so every other setting depended
/// on that check.
///
/// Five seconds rather than one: the wait is also what the schedule uses, so a shorter
/// slice is a wakeup the daemon does not need — reading a file's modification time per
/// second kept every configuration awake at 1 Hz no matter how rarely the wallpapers
/// changed. Saving a setting still takes effect well within the time it takes to look
/// at the window.
const CONFIG_POLL_INTERVAL: Duration = Duration::from_secs(5);

/// Whether a configuration read failure cannot be fixed by reading the same file again.
///
/// A parse or validation failure is a deterministic function of the bytes on disk. An I/O
/// failure is not: a lock can be released and a network share can come back, so only the
/// deterministic failures wait for a file change instead of retrying.
fn is_deterministic_config_failure(error: &DwallError) -> bool {
    // Named rather than `DwallError::Config(_)`: `ConfigError::Io` exists and an I/O
    // failure routed through it must keep the retry, or a transient lock would strand
    // the daemon until the file was touched.
    matches!(
        error,
        DwallError::Config(ConfigError::Deserialization(_) | ConfigError::Validation { .. })
    )
}

/// Rate limit for repeated configuration read failures.
#[derive(Debug, Default)]
struct ConfigFailureLog {
    last_report: Option<Instant>,
    /// The error text that was last reported.
    ///
    /// The limit exists to stop one unchanged failure from flooding the log. A
    /// *different* failure is a new event — the user fixed one line and broke another —
    /// and has to be reported at once, or the newest ERROR in the log is one they have
    /// already fixed and the window's "last error" shows it too.
    last_message: Option<String>,
}

impl ConfigFailureLog {
    /// Whether a failure at `now` may be written at ERROR.
    fn should_report(&mut self, now: Instant, message: &str) -> bool {
        let changed = self.last_message.as_deref() != Some(message);
        let due = self
            .last_report
            .is_none_or(|last| now.saturating_duration_since(last) >= CONFIG_FAILURE_LOG_INTERVAL);

        if due || changed {
            self.last_report = Some(now);
            self.last_message = Some(message.to_string());
            return true;
        }

        false
    }

    /// Forgets the last report, so the next failure is reported immediately.
    fn reset(&mut self) {
        self.last_report = None;
        self.last_message = None;
    }
}

/// Why the wait between two cycles ended.
#[derive(Debug, PartialEq, Eq)]
enum WakeReason {
    /// The whole wait elapsed.
    Timeout,
    /// The configuration file changed.
    ConfigChanged,
    /// The machine was suspended during the wait.
    Resumed,
    /// The local calendar date changed, so a day-based wait is over even if its
    /// nominal duration has not elapsed (a daylight-saving day is not 86 400 s).
    DateChanged,
}

/// How much longer than asked a slice may take before it means a suspend.
///
/// The wait is sliced into five-second sleeps, so half a minute is not scheduling
/// jitter: Windows suspends the timer across sleep and hibernate while the wall clock
/// keeps going, and a suspended timer is exactly how a resume shows up here.
const RESUME_SLACK: Duration = Duration::from_secs(30);

/// Waits up to `duration`, returning early when the configuration file changed or the
/// machine woke up.
///
/// The wait is sliced so the file is re-checked every [`CONFIG_POLL_INTERVAL`]
/// instead of once per cycle; a metadata call per second is free next to the
/// wallpaper updates the cycle performs.
fn wait_for_config_change(config_watcher: &ConfigWatcher, duration: Duration) -> WakeReason {
    wait_for_changes(config_watcher, duration, false)
}

/// Like wait_for_config_change, but also ends the wait when the local date changes.
///
/// The daily random draw waits until midnight, and that wait is computed from the wall
/// clock (86 400 seconds per day). On a daylight-saving day the real midnight is an hour
/// earlier or later, so the date is watched directly and the first slice after the
/// rollover ends the wait; the caller then finds the new draw due without sleeping past
/// it.
fn wait_for_date_or_config_change(
    config_watcher: &ConfigWatcher,
    duration: Duration,
) -> WakeReason {
    wait_for_changes(config_watcher, duration, true)
}

fn wait_for_changes(
    config_watcher: &ConfigWatcher,
    duration: Duration,
    watch_date: bool,
) -> WakeReason {
    wait_for_changes_with(config_watcher, duration, watch_date, &local_date)
}

/// The local calendar date, or None when the clock cannot be read.
fn local_date() -> Option<(u16, Month, u8)> {
    OffsetDateTime::now_local().ok().map(|now| now.ymd())
}

/// The local date random-mode bookkeeping runs on, or `None` when the system time zone
/// cannot be read.
///
/// A failed zone lookup is a transient system condition: callers keep their current
/// selection and let the cycle's retry policy/timer run again instead of terminating the
/// daemon (the old UTC+0 answer let them proceed silently). The engine cycle reports the
/// failure through its own reporter, so this is only a debug line.
fn local_today() -> Option<Date> {
    match OffsetDateTime::now_local() {
        Ok(now) => Some(now.date()),
        Err(e) => {
            debug!(error = %e, "Local date is unavailable; keeping the current random state");
            None
        }
    }
}

/// The slice loop, with the clock injectable so the date rollover is testable.
fn wait_for_changes_with(
    config_watcher: &ConfigWatcher,
    duration: Duration,
    watch_date: bool,
    local_date: &dyn Fn() -> Option<(u16, Month, u8)>,
) -> WakeReason {
    let start_date = if watch_date { local_date() } else { None };
    let deadline = Instant::now() + duration;

    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        let slice = CONFIG_POLL_INTERVAL.min(remaining);
        let started = SystemTime::now();

        sleep(slice);

        let elapsed = started.elapsed().unwrap_or_default();
        if slice_was_a_resume(slice, elapsed) {
            info!(
                slept_seconds = elapsed.as_secs(),
                "The machine was asleep during the wait; re-applying the lock screen"
            );
            return WakeReason::Resumed;
        }

        match config_watcher.has_changed() {
            Ok(true) => {
                info!("Configuration file change detected while waiting, reloading configuration");
                return WakeReason::ConfigChanged;
            }
            Ok(false) => {}
            Err(e) => {
                // A transient metadata failure must not end the wait.
                warn!(
                    error = %e,
                    path = %config_watcher.config_path().display(),
                    "Failed to check the configuration file while waiting"
                );
            }
        }

        if let Some(start) = start_date
            && let Some(now) = local_date()
            && now != start
        {
            info!("The local date changed while waiting, starting the new day");
            return WakeReason::DateChanged;
        }
    }

    WakeReason::Timeout
}

/// Whether a wait slice took long enough to mean the machine was suspended.
fn slice_was_a_resume(requested: Duration, observed: Duration) -> bool {
    observed > requested + RESUME_SLACK
}

/// Time until the next local midnight on a nominal 86 400-second day.
///
/// A daylight-saving day is 23 or 25 hours, so this is approximate on those two days
/// per year; the engine loop watches the local date as well and ends the wait when it
/// rolls over. See cap_wait_for_random_selection.
fn seconds_until_local_midnight() -> Duration {
    let Ok(now) = OffsetDateTime::now_local() else {
        // The clock is unusable; retry the date check on the same cadence as an
        // empty pool rather than letting the engine sleep past a day boundary.
        return RANDOM_SELECTION_RETRY;
    };

    seconds_until_midnight_at(now.hour(), now.minute(), now.second())
}

/// The pure part of [`seconds_until_local_midnight`], for tests.
fn seconds_until_midnight_at(hour: u8, minute: u8, second: u8) -> Duration {
    let elapsed = hour as u64 * 3_600 + minute as u64 * 60 + second as u64;
    let day_seconds: u64 = 86_400;

    Duration::from_secs(day_seconds.saturating_sub(elapsed).max(1))
}

/// Follows a run of failed update cycles and decides when to try again.
///
/// A failed cycle used to terminate the daemon once it had repeated three times.
/// Every realistic cause of that failure is persistent rather than fatal —
/// a shell that stopped answering, a location service that is still starting after
/// sign-in — so exiting converted "the wallpaper is not updating right now" into "the
/// wallpaper never updates again until someone starts the daemon by hand", with no
/// supervisor to do it. Cycles therefore keep running: the failure count only drives
/// the backoff and the log.
///
/// The one exception is [`DwallError::location_unavailable`]: there the position is not
/// missing by accident but switched off by the user, and the daemon deliberately stops
/// instead of guessing where it is. See [`cycle_failure`].
#[derive(Debug, Default)]
struct CycleFailureTracker {
    consecutive: u32,
}

impl CycleFailureTracker {
    /// Records a successful cycle, returning to the configured cadence.
    fn record_success(&mut self) {
        self.consecutive = 0;
    }

    /// Records a failed cycle and returns how long to wait before the next one.
    fn record_failure(&mut self) -> Duration {
        self.consecutive = self.consecutive.saturating_add(1);
        failure_backoff(self.consecutive)
    }

    /// How many cycles have failed in a row.
    fn consecutive_failures(&self) -> u32 {
        self.consecutive
    }
}

/// Exponential backoff for `consecutive_failures` (1-based), capped at
/// [`FAILURE_BACKOFF_MAX`].
fn failure_backoff(consecutive_failures: u32) -> Duration {
    // Cap the exponent before shifting so a run of failures that lasts for days
    // cannot overflow the shift or the multiplication.
    let doublings = consecutive_failures.saturating_sub(1).min(16);

    FAILURE_BACKOFF_BASE
        .saturating_mul(1u32 << doublings)
        .min(FAILURE_BACKOFF_MAX)
}

/// The engine wired to the Windows backends, as one name.
///
/// [`ThemeEngine`] is generic so its cycle can be tested against doubles; this is
/// the only place the production providers are named.
type PlatformEngine<'a> = ThemeEngine<
    'a,
    DisplayMonitorProvider,
    WallpaperSetter,
    ColorSchemeScheduler,
    GeographicPositionProvider<'a, Positioner>,
>;

/// What the loop does with a failed cycle.
#[derive(Debug, PartialEq, Eq)]
enum CycleFailure {
    /// Retry after the backoff: the failure is transient or environmental.
    Retry(Duration),
    /// Stop the daemon and let the caller report why.
    Stop,
}

/// Classifies a failed cycle.
///
/// A missing location is the one failure the daemon does not retry: the user either
/// turned the location service off, denied it for this app, or is on manual coordinates
/// that failed to parse — in every case there is no position to fall back on, and
/// guessing one (the last position it saw) would silently follow the wrong sun. Stopping
/// with the error, the exit code and the log line is the honest answer, and the settings
/// window can start the daemon again once the setting changes.
fn cycle_failure(error: &DwallError, backoff: Duration) -> CycleFailure {
    if error.location_unavailable() {
        return CycleFailure::Stop;
    }

    CycleFailure::Retry(backoff)
}

/// Builds the engine for one configuration generation.
fn build_engine<'a>(config: &'a Config, state_dir: &Path) -> DwallResult<PlatformEngine<'a>> {
    // One monitor provider, shared with the wallpaper setter: two independent caches
    // meant the setter could still hold a pre-hot-plug snapshot after the engine had
    // refreshed its own, and then fail to find the monitor it was asked for.
    // The daemon addresses a monitor by device path and never reads its friendly name;
    // only the settings window does, so the SetupAPI walk behind it is skipped here.
    let monitor_provider = Rc::new(DisplayMonitorProvider::without_friendly_names());
    let wallpaper_setter =
        WallpaperSetter::new(Rc::clone(&monitor_provider)).map_err(DwallError::WallpaperManager)?;
    let color_scheme_backend = ColorSchemeScheduler::new();
    let position_provider =
        GeographicPositionProvider::new(config.position_source(), Positioner::new());

    Ok(ThemeEngine::new(
        config,
        state_dir,
        wallpaper_setter,
        monitor_provider,
        color_scheme_backend,
        position_provider,
        crate::platform::is_on_battery,
    ))
}

/// Runtime state for Random wallpaper mode
#[derive(Default)]
struct RandomModeState {
    selector: DailyRandomThemeSelector,
    current_theme: Option<String>,
    /// Today's themes that could not be applied and were dropped.
    ///
    /// The daily draw is a single theme, so "try another one" only works if the
    /// abandoned set survives the redraw: otherwise the next draw could pick the same
    /// unusable theme again and the daemon would cycle through it all day.
    abandoned: Vec<String>,
    /// The day the abandoned set belongs to; a new day clears it.
    abandoned_on: Option<Date>,
    /// The configured pool as of the latest `handle_random_mode` call.
    ///
    /// The engine loop runs with `wallpaper_mode` rewritten to `Fixed`, so a redraw
    /// cannot read the pool back off the configuration: it would see "every theme"
    /// and could drop a theme that was the pool's only candidate. It is refreshed on
    /// every `handle_random_mode` call, including a same-day reload: a draw-time
    /// snapshot would keep a theme the user has just removed from the pool as a
    /// remaining candidate and abandon the one still selected.
    pool: Option<Vec<String>>,
}

/// Consecutive failed cycles after which today's random theme is presumed unusable.
///
/// A theme whose frames were deleted, or whose image format changed under it, fails
/// every configured monitor on every cycle — and the draw is persisted for the whole
/// day, so retrying it was what kept random mode dead until midnight. Three failures
/// means the backoff has already doubled twice, which gives a transient failure its
/// chance.
const RANDOM_REDRAW_AFTER_FAILURES: u32 = 3;

/// Marker files the settings downloader writes into its staging and backup directories.
const STAGING_MARKER: &str = ".dwall-staging";
const BACKUP_MARKER: &str = ".dwall-backup";

/// Whether two paths name the same directory, resolving aliases when both exist.
fn same_directory(a: &std::path::Path, b: &std::path::Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Whether an entry in `themes_directory` is a leftover of an interrupted download.
///
/// A theme id is a directory name, so `Summer.staging` / `Summer.old` can be installed
/// themes. Only a directory whose marker names its own id is a download artifact; an
/// unmarked directory stays visible to the daemon like any other installed theme.
fn is_download_artifact(themes_directory: &std::path::Path, name: &str) -> bool {
    let (marker, theme_id) = if let Some(theme_id) = name.strip_suffix(".staging") {
        (STAGING_MARKER, theme_id)
    } else if let Some(theme_id) = name.strip_suffix(".old") {
        (BACKUP_MARKER, theme_id)
    } else {
        return false;
    };
    if theme_id.is_empty() {
        return false;
    }

    let marker_path = themes_directory.join(name).join(marker);
    let Ok(metadata) = std::fs::symlink_metadata(&marker_path) else {
        return false;
    };
    if !metadata.is_file() || metadata.len() > 4096 {
        return false;
    }
    let Ok(file) = std::fs::File::open(&marker_path) else {
        return false;
    };
    let mut contents = String::new();
    use std::io::Read;
    if Read::take(file, 4097)
        .read_to_string(&mut contents)
        .is_err()
        || contents.len() > 4096
    {
        return false;
    }
    // A marker left by the previous release is empty; it still proves the directory is
    // a download leftover for the hide decision (cleanup refuses to delete it, but the
    // daemon must not list it as an installed theme either).
    let trimmed = contents.trim();
    trimmed.is_empty() || trimmed == theme_id.trim()
}

/// The candidate pool configured for random mode (`None` = every installed theme).
fn random_pool(config: &Config) -> Option<&[String]> {
    match config.wallpaper_mode() {
        WallpaperMode::Random { pool } => pool.as_deref(),
        WallpaperMode::Fixed { .. } => None,
    }
}

/// Main daemon application
pub struct DaemonApplication {
    config_watcher: ConfigWatcher,
    random_state: Option<RandomModeState>,
    /// When random mode has no theme and should try to select one again.
    random_retry_at: Option<Instant>,
}

impl DaemonApplication {
    /// Creates a new daemon application instance using the default config file.
    pub fn new() -> Self {
        Self::with_config_path(config_path())
    }

    /// Creates a daemon application instance for a specific config file.
    ///
    /// `dwall --config <path>` uses this so a standalone install can keep several
    /// independent configurations; the random-mode state file follows the config
    /// file's directory.
    pub fn with_config_path(config_path: PathBuf) -> Self {
        let config_watcher = ConfigWatcher::new(config_path);

        Self {
            config_watcher,
            random_state: None,
            random_retry_at: None,
        }
    }

    /// Runs the daemon application
    pub fn run(&mut self) -> DwallResult<()> {
        // Establish the baseline file stamp so the first loop iteration does
        // not report a change that never happened.
        if let Err(e) = self.config_watcher.update_stamp() {
            warn!(error = %e, "Failed to read the initial configuration file stamp");
        }

        // The last configuration that parsed. A save that leaves the file unreadable
        // (a hand edit in progress, a half-copied file) must not freeze the wallpapers:
        // the daemon keeps applying the previous one until the file parses again.
        let mut last_good_config: Option<Config> = None;
        let mut config_failure_log = ConfigFailureLog::default();
        // Building the engine creates the COM wallpaper manager. At sign-in the shell
        // can still be starting, so this is one more environmental failure that must be
        // retried rather than turned into a process that exits without a supervisor.
        let mut engine_failures = CycleFailureTracker::default();

        loop {
            let mut config = match self.load_config() {
                Ok(config) => {
                    config_failure_log.reset();
                    last_good_config = Some(config.clone());
                    config
                }
                Err(e) => {
                    // Rate-limited so a permanently unreadable file cannot rotate the
                    // whole log budget away in a few hours. The decision is reused for
                    // the "keeping the last one" line below: they report one event.
                    let deterministic = is_deterministic_config_failure(&e);
                    let report = config_failure_log.should_report(Instant::now(), &e.to_string());
                    if report {
                        error!(
                            error = %e,
                            path = %self.config_watcher.config_path().display(),
                            waiting_for_file_change = deterministic,
                            retry_in_seconds = if deterministic { 0 } else { CONFIG_RETRY_DELAY.as_secs() },
                            "Failed to read configuration"
                        );
                    } else {
                        debug!(
                            error = %e,
                            path = %self.config_watcher.config_path().display(),
                            waiting_for_file_change = deterministic,
                            "Failed to read configuration, still retrying"
                        );
                    }

                    match last_good_config.clone() {
                        Some(config) => {
                            if report {
                                warn!(
                                    path = %self.config_watcher.config_path().display(),
                                    "Keeping the last readable configuration"
                                );
                            } else {
                                debug!(
                                    path = %self.config_watcher.config_path().display(),
                                    "Keeping the last readable configuration, still retrying"
                                );
                            }
                            config
                        }
                        None => {
                            if deterministic {
                                // A parse or validation failure is a function of the bytes:
                                // reading the same unchanged file again cannot fix it, and
                                // every retry re-writes the reader's warnings (unknown
                                // keys), which the limiter above cannot reach. Wait for the
                                // file to change instead of polling it every five seconds.
                                //
                                // The wait is still capped: the stamp is (mtime, length), and
                                // a coarse filesystem clock plus a same-length edit can leave
                                // both unchanged (FAT/exFAT, a network share). One re-read
                                // every CONFIG_FAILURE_LOG_INTERVAL restores that recovery at
                                // a cost the limiter keeps quiet.
                                let mut waited = Duration::ZERO;
                                loop {
                                    if wait_for_config_change(
                                        &self.config_watcher,
                                        CONFIG_RETRY_DELAY,
                                    ) == WakeReason::ConfigChanged
                                    {
                                        if let Err(e) = self.config_watcher.update_stamp() {
                                            warn!(
                                                error = %e,
                                                "Failed to record the configuration file stamp"
                                            );
                                        }
                                        break;
                                    }

                                    waited += CONFIG_RETRY_DELAY;
                                    if waited >= CONFIG_FAILURE_LOG_INTERVAL {
                                        break;
                                    }
                                }
                            } else {
                                // An I/O failure can clear on its own (a transient lock, a
                                // network share coming back), so it keeps the retry.
                                sleep(CONFIG_RETRY_DELAY);
                            }
                            continue;
                        }
                    }
                }
            };

            self.apply_wallpaper_mode(&mut config)?;

            let theme_engine = match build_engine(&config, &self.state_dir()) {
                Ok(engine) => {
                    engine_failures.record_success();
                    engine
                }
                Err(e) => {
                    let backoff = engine_failures.record_failure();
                    error!(
                        error = %e,
                        consecutive_failures = engine_failures.consecutive_failures(),
                        retry_in_seconds = backoff.as_secs(),
                        "Failed to create the theme engine, retrying"
                    );

                    // Wait in slices so a configuration change can shorten the retry,
                    // and consume its stamp: otherwise the same change would wake the
                    // next attempt immediately and spin.
                    if wait_for_config_change(&self.config_watcher, backoff)
                        == WakeReason::ConfigChanged
                        && let Err(e) = self.config_watcher.update_stamp()
                    {
                        warn!(error = %e, "Failed to record the configuration file stamp");
                    }

                    continue;
                }
            };

            info!(
                update_interval_seconds = config.interval(),
                "Starting daemon with config change detection"
            );

            self.run_engine_loop(&theme_engine, &config)?;
        }
    }

    /// Applies exactly one update cycle and returns.
    ///
    /// Backs `dwall --once`, which makes the daemon usable from a script, a
    /// scheduled task or a smoke test without leaving a process behind.
    pub fn run_once(&mut self) -> DwallResult<()> {
        let mut config = self.load_config()?;
        self.apply_wallpaper_mode(&mut config)?;

        build_engine(&config, &self.state_dir())?.run_once()?;

        Ok(())
    }

    /// Reads the configuration, creating a documented default file on first run.
    fn load_config(&mut self) -> DwallResult<Config> {
        let path = self.config_watcher.config_path().to_path_buf();

        if !path.exists() {
            match ConfigWriter.write_default(&path) {
                Ok(()) => {
                    info!(
                        path = %path.display(),
                        "Created a default configuration file"
                    );

                    // The baseline was taken before this write, so without re-stamping
                    // the loop sees the daemon's own file as a change: it reloads at
                    // once, builds a second engine (COM wallpaper manager, monitor
                    // enumeration) and logs a change nobody made.
                    if let Err(e) = self.config_watcher.update_stamp() {
                        warn!(error = %e, "Failed to record the configuration file stamp");
                    }
                }
                Err(e) => warn!(
                    error = %e,
                    path = %path.display(),
                    "Failed to create a default configuration file"
                ),
            }
        }

        ConfigReader::read_from_path(&path)
    }

    /// Applies the mode-specific preparation before a cycle.
    fn apply_wallpaper_mode(&mut self, config: &mut Config) -> DwallResult<()> {
        match config.wallpaper_mode() {
            WallpaperMode::Random { .. } => self.handle_random_mode(config),
            WallpaperMode::Fixed { .. } => {
                // Fixed mode: clear random state if switching from random
                self.random_state = None;
                self.random_retry_at = None;
                Ok(())
            }
        }
    }

    /// Directory holding the state file that accompanies the configuration.
    fn state_dir(&self) -> PathBuf {
        self.config_watcher
            .config_path()
            .parent()
            .map_or_else(|| DWALL_CONFIG_DIR.clone(), Path::to_path_buf)
    }

    /// Handle Random wallpaper mode: select today's theme and always carry it in
    /// the (in-memory) config so the engine can apply it.
    fn handle_random_mode(&mut self, config: &mut Config) -> DwallResult<()> {
        let today = local_today();

        if self.random_state.is_none() {
            self.random_state = Some(RandomModeState::default());
        }

        // Snapshot the pool while the configuration still carries it: the engine loop
        // rewrites the mode to `Fixed`, and the redraw after a failed theme needs the
        // user's pool rather than "every installed theme".
        let pool = random_pool(config).map(<[String]>::to_vec);
        if let Some(state) = self.random_state.as_mut() {
            state.pool = pool;
        }

        // A new day resets the themes abandoned yesterday: they may have been repaired
        // since, and nothing has tried them today.
        if let Some(today) = today
            && let Some(state) = self.random_state.as_mut()
            && state.abandoned_on != Some(today)
        {
            state.abandoned.clear();
            state.abandoned_on = Some(today);
        }

        let needs_switch = today.is_some_and(|today| {
            self.random_state
                .as_ref()
                .is_some_and(|state| state.selector.needs_switch(&today))
        });

        if let Some(today) = today
            && needs_switch
            // A restart must not re-roll today's theme, so reuse the persisted draw
            // when it is still valid and fall back to a fresh draw otherwise.
            && !self.restore_persisted_selection(config, &today)?
        {
            // Yesterday's theme is no longer today's answer. Clear it before the
            // draw: if the pool is empty or every candidate has been deleted, the
            // engine must stop applying yesterday's theme and retry later instead of
            // carrying a theme that is no longer in the pool.
            if let Some(state) = self.random_state.as_mut() {
                state.current_theme = None;
            }
            self.select_random_theme(config, &today)?;
        }

        // Always re-apply today's selection. A same-day config reload (e.g. saving
        // any setting) re-reads `Random` from disk; without this, the engine would
        // see no `monitor_specific_wallpapers` and stop applying anything.
        let current_theme = self
            .random_state
            .as_ref()
            .and_then(|state| state.current_theme.clone());

        if let Some(theme_id) = current_theme {
            config.set_wallpaper_mode(WallpaperMode::Fixed {
                monitor_specific_wallpapers: MonitorSpecificWallpapers::All(theme_id),
            });
            self.random_retry_at = None;
        } else {
            // No theme is available yet. Retry on a timer so installing the first
            // theme (or fixing the pool) recovers without a daemon restart.
            self.random_retry_at = Some(Instant::now() + RANDOM_SELECTION_RETRY);
        }

        Ok(())
    }

    /// Reuses the persisted draw for `today` when the theme is still installed.
    ///
    /// Returns `true` when today's selection was restored.
    fn restore_persisted_selection(&mut self, config: &Config, today: &Date) -> DwallResult<bool> {
        let selection = match crate::random_state::read_from(&self.state_dir()) {
            Ok(Some(selection)) => selection,
            Ok(None) => return Ok(false),
            Err(e) => {
                warn!(error = %e, "Failed to read the persisted random selection");
                return Ok(false);
            }
        };

        if selection.date != crate::random_state::date_key(today) {
            return Ok(false);
        }

        let available = self.list_available_themes(config)?;
        let mut candidates = filter_themes_by_pool(&available, random_pool(config));

        // A theme abandoned today is not a candidate, even if the persisted draw still
        // names it: restoring it would undo the redraw that abandoned it.
        if let Some(state) = self.random_state.as_ref() {
            candidates.retain(|theme| !state.abandoned.contains(theme));
        }

        let Some(state) = self.random_state.as_mut() else {
            return Ok(false);
        };

        if state
            .selector
            .restore(&selection.theme_id, &candidates, today)
        {
            info!(
                theme_id = %selection.theme_id,
                "Restored today's random theme selection"
            );
            state.current_theme = Some(selection.theme_id);
            Ok(true)
        } else {
            debug!(
                theme_id = %selection.theme_id,
                "Persisted random theme is no longer available"
            );
            Ok(false)
        }
    }

    /// Draw today's theme from the candidate pool (once per day).
    fn select_random_theme(&mut self, config: &Config, today: &Date) -> DwallResult<()> {
        let available = self.list_available_themes(config)?;
        if available.is_empty() {
            warn!("Random mode: no themes available to select");
            return Ok(());
        }

        let mut themes_to_select = filter_themes_by_pool(&available, random_pool(config));

        // Themes abandoned today because they could not be applied stay out of the draw.
        if let Some(state) = self.random_state.as_ref() {
            themes_to_select.retain(|theme| !state.abandoned.contains(theme));
        }

        if themes_to_select.is_empty() {
            warn!("Random mode: candidate pool is empty; nothing to apply");
            return Ok(());
        }

        let state_dir = self.state_dir();
        let state = self
            .random_state
            .get_or_insert_with(RandomModeState::default);

        if let Some(theme_id) = state.selector.select_next(&themes_to_select) {
            state.selector.mark_applied(today);
            state.current_theme = Some(theme_id.clone());

            if let Err(e) = crate::random_state::write_to(
                &state_dir,
                &crate::random_state::RandomSelection::new(today, theme_id.clone()),
            ) {
                warn!(error = %e, "Failed to persist random selection");
            }

            info!(theme_id = %theme_id, "Random theme selected for today");
        }

        Ok(())
    }

    /// Drops today's random draw when its theme cannot be applied.
    ///
    /// Returns true when the outer loop should draw again. That is only possible when
    /// another candidate is left: a one-theme pool keeps the failing theme and its
    /// backoff instead of being left with no candidate at all.
    ///
    /// The candidates are filtered by the latest pool snapshot. `config` here has
    /// already been rewritten to `Fixed` so the engine loop can run, and reading the
    /// pool off it would silently mean "every installed theme".
    fn abandon_current_random_theme(&mut self, config: &Config) -> DwallResult<bool> {
        let Some(theme_id) = self
            .random_state
            .as_ref()
            .and_then(|state| state.current_theme.clone())
        else {
            return Ok(false);
        };

        let Some(today) = local_today() else {
            // Without a local date the abandoned set cannot be attributed to today; keep
            // the current theme and let a later cycle retry instead of exiting.
            return Ok(false);
        };

        let available = self.list_available_themes(config)?;
        let pool = self
            .random_state
            .as_ref()
            .and_then(|state| state.pool.as_deref());
        let mut remaining = filter_themes_by_pool(&available, pool);

        if let Some(state) = self.random_state.as_ref() {
            remaining.retain(|theme| !state.abandoned.contains(theme));
        }
        remaining.retain(|theme| *theme != theme_id);

        if remaining.is_empty() {
            return Ok(false);
        }

        if let Some(state) = self.random_state.as_mut() {
            state.abandoned_on = Some(today);
            state.abandoned.push(theme_id.clone());
            state.current_theme = None;
            // A fresh selector makes the next draw happen instead of restoring today's
            // selection, which is exactly the one being dropped.
            state.selector = DailyRandomThemeSelector::new();
        }

        // The persisted draw names the abandoned theme and the restore path reads it
        // before looking at the pool, so it has to go with the selection.
        if let Err(e) = crate::random_state::remove_from(&self.state_dir()) {
            warn!(error = %e, "Failed to clear the persisted random selection");
        }

        warn!(
            theme_id = %theme_id,
            remaining_candidates = remaining.len(),
            "Random mode: the drawn theme cannot be applied, drawing another one"
        );

        Ok(true)
    }

    /// List installed themes (bundled + custom) that look like valid themes.
    fn list_available_themes(&self, config: &Config) -> DwallResult<Vec<String>> {
        let mut themes: Vec<String> = Vec::new();

        // Only the downloads live under `themes_directory`. A custom theme's directory
        // name is its id, so it may legitimately end in `.old` or `.staging`; the
        // artifact filter below therefore applies only to the download root — including
        // a customized root that names the same directory.
        for (index, directory) in [
            config.themes_directory(),
            config.customized_themes_directory(),
        ]
        .into_iter()
        .enumerate()
        {
            // A customized root that names the download root (same path, case or alias)
            // must still hide download leftovers.
            let is_download_root =
                index == 0 || same_directory(directory, config.themes_directory());

            // A missing root is normal on a fresh install; anything else is not, and
            // the caller's "no themes available" warning names neither the directory
            // nor the reason.
            let entries = match std::fs::read_dir(directory) {
                Ok(entries) => entries,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    warn!(
                        directory = %directory.display(),
                        error = %e,
                        "Failed to list a themes directory"
                    );
                    continue;
                }
            };

            for entry in entries.flatten() {
                if !entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                    continue;
                }

                let path = entry.path();
                if !is_theme_directory(&path) {
                    continue;
                }

                if let Some(name) = entry.file_name().to_str()
                    && !(is_download_root && is_download_artifact(directory, name))
                    && !themes.iter().any(|existing| existing == name)
                {
                    themes.push(name.to_string());
                }
            }
        }

        themes.sort();
        Ok(themes)
    }

    /// Whether the engine loop should return to `run` for a fresh random draw.
    ///
    /// Two things make a draw due: the local date changed (the daily theme), or the
    /// mode has no theme at all and the retry timer elapsed (an empty pool that was
    /// filled, or a theme that appeared after start-up).
    fn random_selection_due(&self) -> DwallResult<bool> {
        let Some(state) = &self.random_state else {
            return Ok(false);
        };

        if state.current_theme.is_some() {
            let Some(today) = local_today() else {
                // The date cannot be read now, so no switch is known to be due; the
                // cycle's time-zone failure backs off and the next evaluation sees the
                // new day when the zone clears.
                return Ok(false);
            };
            return Ok(state.selector.needs_switch(&today));
        }

        Ok(self
            .random_retry_at
            .is_some_and(|retry_at| Instant::now() >= retry_at))
    }

    /// Caps a wait so random mode wakes for its next draw instead of sleeping through it.
    ///
    /// The flag says whether the cap is the wait for the next local midnight: on a
    /// daylight-saving day that wait is computed on a nominal 86 400-second day, so the
    /// loop has to watch the local date instead of trusting the duration.
    fn cap_wait_for_random_selection(&self, wait: Duration) -> (Duration, bool) {
        let (cap, watch_date) = match &self.random_state {
            None => return (wait, false),
            // A theme is selected: the only event is the next local midnight.
            Some(state) if state.current_theme.is_some() => (seconds_until_local_midnight(), true),
            // No theme: retry at the recorded deadline.
            Some(_) => (
                self.random_retry_at
                    .map(|retry_at| retry_at.saturating_duration_since(Instant::now()))
                    .unwrap_or(RANDOM_SELECTION_RETRY),
                false,
            ),
        };

        (wait.min(cap).max(Duration::from_secs(1)), watch_date)
    }

    /// Runs the engine loop until the configuration changes.
    ///
    /// The configuration is passed as well: the loop needs it for the theme directories
    /// when a random draw has to be replaced. It does not read the pool off it — this
    /// configuration's mode has already been rewritten to `Fixed` — the pool comes from
    /// [`RandomModeState::pool`].
    fn run_engine_loop(
        &mut self,
        theme_engine: &PlatformEngine<'_>,
        config: &Config,
    ) -> DwallResult<()> {
        // A configuration change rebuilds the engine, which resets this: the user
        // editing the configuration is the most likely fix, so retry promptly.
        let mut failures = CycleFailureTracker::default();

        loop {
            let config_changed = match self.config_watcher.has_changed() {
                Ok(changed) => changed,
                Err(e) => {
                    // A transient metadata failure must not terminate the daemon.
                    warn!(
                        error = %e,
                        path = %self.config_watcher.config_path().display(),
                        "Failed to check the configuration file, keeping the current configuration"
                    );
                    false
                }
            };

            if config_changed {
                info!("Configuration file change detected, reloading configuration");
                if let Err(e) = self.config_watcher.update_stamp() {
                    warn!(error = %e, "Failed to record the configuration file stamp");
                }
                return Ok(());
            }

            // A daily random draw or an empty pool that is now ready needs the outer
            // loop to reload the mode and rebuild the engine with the new theme.
            if self.random_selection_due()? {
                return Ok(());
            }

            let next_interval = match theme_engine.run_once() {
                Ok(_) => {
                    failures.record_success();
                    // The interval is the ceiling, not the schedule: a frame or
                    // light/dark change due sooner is met at the instant it happens.
                    theme_engine.next_wait()
                }
                Err(e) => {
                    // Keep running unless the user has switched the position off: see
                    // `cycle_failure`. The backoff keeps a persistently failing cycle
                    // from being retried at the full configured rate, and the count
                    // makes a repeating error distinguishable from a one-off.
                    let backoff = failures.record_failure();

                    match cycle_failure(&e, backoff) {
                        // The caller logs the reason and turns it into an exit code.
                        CycleFailure::Stop => return Err(e),
                        CycleFailure::Retry(delay) => {
                            error!(
                                error = %e,
                                consecutive_failures = failures.consecutive_failures(),
                                retry_in_seconds = delay.as_secs(),
                                "Theme update cycle failed, retrying"
                            );

                            // Random mode applies one persistent draw a day, so a theme
                            // that cannot be applied fails every cycle until midnight.
                            // Drop it and let the outer loop draw another one.
                            if failures.consecutive_failures() >= RANDOM_REDRAW_AFTER_FAILURES
                                && self.abandon_current_random_theme(config)?
                            {
                                return Ok(());
                            }

                            delay
                        }
                    }
                }
            };

            theme_engine.reload_if_monitors_changed();

            // A failed cycle backs off for up to five minutes; dark-on-battery still
            // has to notice the charger being reconnected within a minute.
            let next_interval = theme_engine.cap_for_power_polling(next_interval);

            // A solar wait can be hours long; random mode still has to wake at its
            // next draw (or retry) rather than sleep through it.
            let (next_interval, watching_date) = self.cap_wait_for_random_selection(next_interval);

            // The wait already logged the change and stopped early; record the stamp
            // and rebuild from the outer loop. Continuing to the top instead re-detected
            // the same change (the stamp had not been recorded yet) and wrote a second
            // "change detected" line for a single save.
            let wake = if watching_date {
                wait_for_date_or_config_change(&self.config_watcher, next_interval)
            } else {
                wait_for_config_change(&self.config_watcher, next_interval)
            };
            match wake {
                WakeReason::ConfigChanged => {
                    if let Err(e) = self.config_watcher.update_stamp() {
                        warn!(error = %e, "Failed to record the configuration file stamp");
                    }

                    return Ok(());
                }
                // Windows does not reliably repaint the lock screen after a resume, and
                // the comparison in the setter would skip it until the theme's frame
                // changes. One forced set on the next cycle clears it.
                WakeReason::Resumed => theme_engine.reapply_lock_screen_on_next_cycle(),
                // The date rolled over, so the loop's own due check starts the new day
                // without waiting for the nominal (daylight-saving-blind) duration.
                WakeReason::DateChanged => {}
                WakeReason::Timeout => {}
            }
        }
    }
}

impl Default for DaemonApplication {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::solar::GeolocationAccessError;

    /// Creating the default file must not look like an external edit. The baseline in
    /// `run` is taken before the first load, so the write it performs was detected as a
    /// change and cost a second engine build plus a misleading log line.
    #[test]
    fn creating_the_default_configuration_is_not_a_change() {
        let dir = std::env::temp_dir().join("dwall_daemon_first_run_stamp");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let config_path = dir.join("config.toml");

        let mut daemon = DaemonApplication::with_config_path(config_path.clone());
        daemon.config_watcher.update_stamp().unwrap();

        daemon.load_config().unwrap();

        assert!(config_path.is_file(), "the default file was written");
        assert!(
            !daemon.config_watcher.has_changed().unwrap(),
            "the daemon's own default file is not an external change"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_parse_and_validation_failures_are_deterministic() {
        let validation = DwallError::Config(crate::error::ConfigError::Validation {
            reason: "interval is out of range".to_string(),
        });
        assert!(
            is_deterministic_config_failure(&validation),
            "the same bytes will fail validation again"
        );

        let parse = DwallError::Config(crate::error::ConfigError::Deserialization(
            toml::from_str::<toml::Value>("not toml").unwrap_err(),
        ));
        assert!(
            is_deterministic_config_failure(&parse),
            "the same bytes will fail to parse again"
        );

        let io = DwallError::Io(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "locked",
        ));
        assert!(
            !is_deterministic_config_failure(&io),
            "an I/O failure can clear without the file changing"
        );

        // `ConfigError::Io` is not produced by the read path today, but if it ever is,
        // it must not be mistaken for a deterministic failure.
        let wrapped_io = DwallError::Config(ConfigError::Io(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "locked",
        )));
        assert!(!is_deterministic_config_failure(&wrapped_io));
    }

    #[test]
    fn repeated_config_read_failures_are_reported_at_most_every_five_minutes() {
        let mut log = ConfigFailureLog::default();
        let start = Instant::now();

        let message = "expected `=` at line 3";

        assert!(
            log.should_report(start, message),
            "the first failure is reported"
        );
        assert!(!log.should_report(start + Duration::from_secs(1), message));
        assert!(!log.should_report(start + Duration::from_secs(299), message));
        assert!(log.should_report(start + Duration::from_secs(300), message));
        assert!(!log.should_report(start + Duration::from_secs(301), message));

        log.reset();
        assert!(
            log.should_report(start + Duration::from_secs(302), message),
            "a successful read makes the next failure reportable again"
        );
    }

    /// A changed failure is a new event: the user fixed one line and broke another, and
    /// holding it back for five minutes would leave the log — and the window's last
    /// error — naming the line they already fixed.
    #[test]
    fn a_changed_configuration_failure_is_reported_immediately() {
        let mut log = ConfigFailureLog::default();
        let start = Instant::now();

        assert!(log.should_report(start, "expected `=` at line 3"));
        assert!(!log.should_report(start + Duration::from_secs(1), "expected `=` at line 3"));
        assert!(
            log.should_report(start + Duration::from_secs(2), "unknown field `interval`"),
            "a different error has to be reported without waiting out the interval"
        );
    }

    // ── cycle_failure ───────────────────────────────────────────────────────

    fn denied() -> DwallError {
        GeolocationAccessError::Denied.into()
    }

    #[test]
    fn a_denied_location_stops_the_daemon() {
        assert_eq!(
            cycle_failure(&denied(), FAILURE_BACKOFF_BASE),
            CycleFailure::Stop
        );
    }

    #[test]
    fn a_switched_off_location_service_stops_the_daemon() {
        let error: DwallError = GeolocationAccessError::Unspecified.into();

        assert_eq!(
            cycle_failure(&error, FAILURE_BACKOFF_MAX),
            CycleFailure::Stop
        );
    }

    /// Only the geolocation module can tell that access was denied by the location
    /// setting; a bare E_ACCESSDENIED from anywhere else is an ordinary failure.
    #[test]
    fn an_access_denied_hresult_from_another_api_is_retried() {
        let error = DwallError::Windows(windows::core::Error::from_hresult(
            windows::core::HRESULT::from_win32(5),
        ));

        assert_eq!(
            cycle_failure(&error, FAILURE_BACKOFF_BASE),
            CycleFailure::Retry(FAILURE_BACKOFF_BASE)
        );
    }

    /// The failures the daemon used to die from silently keep being retried: a
    /// location service that is not up yet at sign-in must not end the run.
    #[test]
    fn a_transient_failure_is_retried_with_the_backoff() {
        for error in [
            DwallError::AsyncTimeout(Duration::from_secs(30)),
            DwallError::Windows(windows::core::Error::from_hresult(
                windows::core::HRESULT::from_win32(1053),
            )),
            GeolocationAccessError::Denied.into(),
        ] {
            let retried = cycle_failure(&error, Duration::from_secs(20));

            if error.location_unavailable() {
                assert_eq!(retried, CycleFailure::Stop);
            } else {
                assert_eq!(retried, CycleFailure::Retry(Duration::from_secs(20)));
            }
        }
    }

    #[test]
    fn only_the_location_errors_are_classified_as_unavailable() {
        assert!(denied().location_unavailable());
        assert!(
            !DwallError::Windows(windows::core::Error::from_hresult(
                windows::core::HRESULT::from_win32(5)
            ))
            .location_unavailable(),
            "only the geolocation boundary can attribute E_ACCESSDENIED to location"
        );
        assert!(
            !DwallError::Windows(windows::core::Error::from_hresult(
                windows::core::HRESULT::from_win32(1053)
            ))
            .location_unavailable(),
            "a busy service is not the user's decision"
        );
        assert!(!DwallError::AsyncTimeout(Duration::from_secs(30)).location_unavailable());
    }

    // ── random-mode scheduling ──────────────────────────────────────────────

    #[test]
    fn the_midnight_wait_covers_the_rest_of_the_day() {
        assert_eq!(
            seconds_until_midnight_at(0, 0, 0),
            Duration::from_secs(86_400)
        );
        assert_eq!(
            seconds_until_midnight_at(12, 0, 0),
            Duration::from_secs(43_200)
        );
        assert_eq!(
            seconds_until_midnight_at(23, 59, 59),
            Duration::from_secs(1)
        );
    }

    #[test]
    fn a_random_draw_becomes_due_when_the_local_date_changes() {
        let mut daemon = DaemonApplication::with_config_path(
            std::env::temp_dir().join("dwall_daemon_random_due.toml"),
        );
        let mut selector = DailyRandomThemeSelector::new();
        selector.mark_applied(&Date::new(2000, time::Month::January, 1));
        daemon.random_state = Some(RandomModeState {
            selector,
            current_theme: Some("Alpha".to_string()),
            ..Default::default()
        });

        assert!(
            daemon.random_selection_due().unwrap(),
            "a draw from another day has to be redrawn"
        );
    }

    #[test]
    fn an_empty_random_pool_schedules_a_retry() {
        let (mut config, config_path, dir) = random_config(
            "empty_pool_retry",
            WallpaperMode::Random {
                pool: Some(Vec::new()),
            },
        );
        let mut daemon = DaemonApplication::with_config_path(config_path);

        daemon.handle_random_mode(&mut config).unwrap();

        assert!(
            daemon.random_retry_at.is_some(),
            "an empty pool must be retried, not warned about once"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_selected_random_theme_caps_the_wait_at_midnight() {
        let mut daemon = DaemonApplication::with_config_path(
            std::env::temp_dir().join("dwall_daemon_random_cap.toml"),
        );
        daemon.random_state = Some(RandomModeState {
            selector: DailyRandomThemeSelector::new(),
            current_theme: Some("Alpha".to_string()),
            ..Default::default()
        });

        let (wait, watches_date) =
            daemon.cap_wait_for_random_selection(Duration::from_secs(2 * 86_400));

        assert!(wait <= Duration::from_secs(86_400));
        assert!(wait >= Duration::from_secs(1));
        assert!(watches_date, "a midnight cap must watch the local date");
    }

    // ── failure_backoff ─────────────────────────────────────────────────────

    #[test]
    fn the_backoff_starts_at_the_base_delay() {
        assert_eq!(failure_backoff(1), FAILURE_BACKOFF_BASE);
    }

    #[test]
    fn the_backoff_doubles_per_consecutive_failure() {
        assert_eq!(failure_backoff(2), FAILURE_BACKOFF_BASE * 2);
        assert_eq!(failure_backoff(3), FAILURE_BACKOFF_BASE * 4);
        assert_eq!(failure_backoff(4), FAILURE_BACKOFF_BASE * 8);
    }

    #[test]
    fn the_backoff_stops_growing_at_the_ceiling() {
        // 5s doubling reaches the 300s ceiling on the seventh failure.
        assert_eq!(failure_backoff(6), Duration::from_secs(160));
        assert_eq!(failure_backoff(7), FAILURE_BACKOFF_MAX);
        assert_eq!(failure_backoff(64), FAILURE_BACKOFF_MAX);
        assert_eq!(failure_backoff(u32::MAX), FAILURE_BACKOFF_MAX);
    }

    #[test]
    fn a_successful_cycle_resets_the_failure_run() {
        let mut tracker = CycleFailureTracker::default();

        assert_eq!(tracker.record_failure(), FAILURE_BACKOFF_BASE);
        assert_eq!(tracker.record_failure(), FAILURE_BACKOFF_BASE * 2);
        assert_eq!(tracker.consecutive_failures(), 2);

        tracker.record_success();
        assert_eq!(tracker.consecutive_failures(), 0);
        assert_eq!(tracker.record_failure(), FAILURE_BACKOFF_BASE);
    }

    /// The previous policy called `std::process::exit(1)` here, which turned a
    /// denied location permission — the default position source, and a condition
    /// that never clears on its own — into a daemon that stayed dead until someone
    /// started it by hand. There is deliberately no terminating state left: the
    /// third failure, and the three-thousandth, are just another retry.
    #[test]
    fn three_consecutive_failures_no_longer_end_the_run() {
        let mut tracker = CycleFailureTracker::default();

        for _ in 0..3 {
            assert!(tracker.record_failure() >= FAILURE_BACKOFF_BASE);
        }
        assert_eq!(tracker.consecutive_failures(), 3);

        // Still retrying, and the delay is bounded by the ceiling.
        let fourth = tracker.record_failure();
        assert_eq!(tracker.consecutive_failures(), 4);
        assert!(fourth >= FAILURE_BACKOFF_BASE && fourth <= FAILURE_BACKOFF_MAX);
    }

    #[test]
    fn a_failure_run_that_lasts_for_days_neither_panics_nor_overflows() {
        let mut tracker = CycleFailureTracker::default();

        // A week at the 300s ceiling is a few thousand cycles; the count must
        // saturate rather than wrap (which would reset the log and the backoff).
        for _ in 0..10_000 {
            let backoff = tracker.record_failure();
            assert!(
                backoff >= FAILURE_BACKOFF_BASE && backoff <= FAILURE_BACKOFF_MAX,
                "backoff {backoff:?} outside [{FAILURE_BACKOFF_BASE:?}, {FAILURE_BACKOFF_MAX:?}]"
            );
        }

        assert_eq!(tracker.consecutive_failures(), 10_000);
    }

    #[test]
    fn the_capped_backoff_is_never_shorter_than_the_base_delay() {
        for failures in 1..=1_000 {
            let backoff = failure_backoff(failures);
            assert!(backoff >= FAILURE_BACKOFF_BASE);
        }
    }

    /// The boundaries the review names: zero failures is still a valid delay, the
    /// first failure is the base, and 17 failures are already past the cap.
    #[test]
    fn the_backoff_is_defined_at_the_reviewed_boundaries() {
        assert_eq!(failure_backoff(0), FAILURE_BACKOFF_BASE);
        assert_eq!(failure_backoff(1), FAILURE_BACKOFF_BASE);
        assert_eq!(failure_backoff(17), FAILURE_BACKOFF_MAX);
        assert_eq!(failure_backoff(u32::MAX), FAILURE_BACKOFF_MAX);
    }

    // ── Random mode ─────────────────────────────────────────────────────────

    #[test]
    fn random_pool_is_the_configured_pool_only_in_random_mode() {
        let mut config = Config::default();

        config.set_wallpaper_mode(WallpaperMode::Random { pool: None });
        assert_eq!(random_pool(&config), None, "no pool means every theme");

        let pool = vec!["Alpha".to_string(), "Beta".to_string()];
        config.set_wallpaper_mode(WallpaperMode::Random {
            pool: Some(pool.clone()),
        });
        assert_eq!(random_pool(&config), Some(pool.as_slice()));

        config.set_wallpaper_mode(WallpaperMode::Fixed {
            monitor_specific_wallpapers: MonitorSpecificWallpapers::All("Alpha".to_string()),
        });
        assert_eq!(random_pool(&config), None, "fixed mode has no pool");
    }

    /// A scratch themes root with one valid theme in it, plus a config file that
    /// points both theme roots at the scratch directory. The state file the random
    /// mode writes lives next to that config file.
    fn random_config(name: &str, mode: WallpaperMode) -> (Config, PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("dwall_daemon_random_{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        let themes = dir.join("themes");
        let customized = dir.join("customized");
        let theme_dir = themes.join("Alpha");
        std::fs::create_dir_all(&theme_dir).unwrap();
        std::fs::create_dir_all(&customized).unwrap();
        std::fs::write(theme_dir.join("solar.json"), "[]").unwrap();

        let config_path = dir.join("config.toml");
        let themes = themes.display().to_string().replace('\\', "/");
        let customized = customized.display().to_string().replace('\\', "/");
        std::fs::write(
            &config_path,
            format!(
                "themes_directory = \"{themes}\"\ncustomized_themes_directory = \"{customized}\"\n"
            ),
        )
        .unwrap();

        let mut config = ConfigReader::read_from_path(&config_path).unwrap();
        config.set_wallpaper_mode(mode);

        (config, config_path, dir)
    }

    /// Fixed mode drops any in-memory random state, so switching back to random draws
    /// afresh rather than reusing a theme chosen for another mode.
    /// A crash during a download leaves `<id>.staging` / `<id>.old` holding a complete
    /// theme; they are not installed themes and must not reach the random pool.
    #[test]
    fn download_leftovers_are_not_available_themes() {
        let (config, _config_path, dir) =
            random_config("artifacts", WallpaperMode::Random { pool: None });

        // A marked directory is a real leftover of a download: its marker names its id.
        let staging = dir.join("themes").join("Beta.staging");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("solar.json"), "[]").unwrap();
        std::fs::write(staging.join(STAGING_MARKER), "Beta").unwrap();
        let backup = dir.join("themes").join("Gamma.old");
        std::fs::create_dir_all(&backup).unwrap();
        std::fs::write(backup.join("solar.json"), "[]").unwrap();
        std::fs::write(backup.join(BACKUP_MARKER), "Gamma").unwrap();
        let gamma = dir.join("themes").join("Gamma");
        std::fs::create_dir_all(&gamma).unwrap();
        std::fs::write(gamma.join("solar.json"), "[]").unwrap();

        // A leading space is a legal theme-id character; the marker comparison trims both
        // sides exactly as the settings cleanup does, so this leftover stays hidden.
        let spaced = dir.join("themes").join(" Spaced.staging");
        std::fs::create_dir_all(&spaced).unwrap();
        std::fs::write(spaced.join("solar.json"), "[]").unwrap();
        std::fs::write(spaced.join(STAGING_MARKER), " Spaced").unwrap();

        // A marked backup is a download artifact even when its replacement is missing
        // (an interrupted swap, or the moment between the two renames): never listed.
        let backup_only = dir.join("themes").join("Delta.old");
        std::fs::create_dir_all(&backup_only).unwrap();
        std::fs::write(backup_only.join("solar.json"), "[]").unwrap();
        std::fs::write(backup_only.join(BACKUP_MARKER), "Delta").unwrap();

        // An empty marker is the previous release's layout: hide it too, without deleting it.
        let legacy = dir.join("themes").join("Epsilon.staging");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("solar.json"), "[]").unwrap();
        std::fs::write(legacy.join(STAGING_MARKER), "").unwrap();

        // An unmarked directory is a theme, even when its id ends in an artifact suffix.
        for installed in ["Alpha.staging", "Alpha.old"] {
            let theme = dir.join("themes").join(installed);
            std::fs::create_dir_all(&theme).unwrap();
            std::fs::write(theme.join("solar.json"), "[]").unwrap();
        }

        // A custom theme's directory name is its id, so this one is legitimate even
        // though it ends in an artifact suffix.
        let custom = dir.join("customized").join("Legacy.old");
        std::fs::create_dir_all(&custom).unwrap();
        std::fs::write(custom.join("solar.json"), "[]").unwrap();

        let daemon = DaemonApplication::with_config_path(dir.join("config.toml"));
        let themes = daemon.list_available_themes(&config).unwrap();

        assert_eq!(
            themes,
            vec![
                "Alpha".to_string(),
                "Alpha.old".to_string(),
                "Alpha.staging".to_string(),
                "Gamma".to_string(),
                "Legacy.old".to_string(),
            ]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// When the customized root names the same directory as the download root, the
    /// custom-root pass must hide marked leftovers too.
    #[test]
    fn a_customized_root_equal_to_the_download_root_still_hides_leftovers() {
        let (_config, config_path, dir) =
            random_config("same_root", WallpaperMode::Random { pool: None });
        let themes = dir.join("themes");
        let themes_text = themes.to_string_lossy().replace('\\', "/");
        std::fs::write(
            &config_path,
            format!(
                "themes_directory = \"{themes_text}\"\ncustomized_themes_directory = \"{themes_text}\"\n"
            ),
        )
        .unwrap();
        let mut config = ConfigReader::read_from_path(&config_path).unwrap();
        config.set_wallpaper_mode(WallpaperMode::Random { pool: None });

        let leftover = themes.join("Gamma.staging");
        std::fs::create_dir_all(&leftover).unwrap();
        std::fs::write(leftover.join("solar.json"), "[]").unwrap();
        std::fs::write(leftover.join(STAGING_MARKER), "Gamma").unwrap();

        let daemon = DaemonApplication::with_config_path(dir.join("config.toml"));
        let themes = daemon.list_available_themes(&config).unwrap();
        assert!(
            !themes.contains(&"Gamma.staging".to_string()),
            "the marked leftover is hidden in both passes: {themes:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fixed_mode_clears_the_random_state() {
        let mut daemon = DaemonApplication::with_config_path(
            std::env::temp_dir().join("dwall_daemon_fixed.toml"),
        );
        daemon.random_state = Some(RandomModeState {
            selector: DailyRandomThemeSelector::new(),
            current_theme: Some("Alpha".to_string()),
            ..Default::default()
        });

        let mut config = Config::default();
        config.set_wallpaper_mode(WallpaperMode::Fixed {
            monitor_specific_wallpapers: MonitorSpecificWallpapers::All("Alpha".to_string()),
        });

        daemon.apply_wallpaper_mode(&mut config).unwrap();

        assert!(daemon.random_state.is_none());
    }

    /// An empty pool is a configured state, not an error: nothing is selected, the
    /// mode stays Random, and no state file is written.
    #[test]
    fn handle_random_mode_with_an_empty_pool_selects_nothing() {
        let (mut config, config_path, dir) = random_config(
            "empty_pool",
            WallpaperMode::Random {
                pool: Some(Vec::new()),
            },
        );
        let mut daemon = DaemonApplication::with_config_path(config_path);

        daemon.handle_random_mode(&mut config).unwrap();

        assert!(
            daemon
                .random_state
                .as_ref()
                .unwrap()
                .current_theme
                .is_none()
        );
        assert!(matches!(
            config.wallpaper_mode(),
            WallpaperMode::Random { .. }
        ));
        assert!(!dir.join("random_selection.json").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A persisted draw naming a theme that has since been deleted must not fail the
    /// cycle: the selector redraws from what is still installed and persists that.
    #[test]
    fn handle_random_mode_redraws_when_todays_theme_was_deleted() {
        let (mut config, config_path, dir) =
            random_config("deleted", WallpaperMode::Random { pool: None });
        let today = OffsetDateTime::now_local().unwrap().date();
        crate::random_state::write_to(
            &dir,
            &crate::random_state::RandomSelection::new(&today, "Gone".to_string()),
        )
        .unwrap();

        let mut daemon = DaemonApplication::with_config_path(config_path);
        daemon.handle_random_mode(&mut config).unwrap();

        assert_eq!(
            daemon
                .random_state
                .as_ref()
                .unwrap()
                .current_theme
                .as_deref(),
            Some("Alpha")
        );
        match config.wallpaper_mode() {
            WallpaperMode::Fixed {
                monitor_specific_wallpapers,
            } => assert_eq!(
                monitor_specific_wallpapers,
                &MonitorSpecificWallpapers::All("Alpha".to_string())
            ),
            other => panic!("expected the selected theme to be carried as Fixed, got {other:?}"),
        }

        let persisted = crate::random_state::read_from(&dir).unwrap().unwrap();
        assert_eq!(persisted.date, crate::random_state::date_key(&today));
        assert_eq!(persisted.theme_id, "Alpha");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A drawn theme that cannot be applied fails every cycle, and the draw is fixed
    /// for the day: without abandoning it random mode stayed dead until midnight.
    #[test]
    fn an_unusable_random_theme_is_abandoned_and_another_drawn() {
        let (mut config, config_path, dir) =
            random_config("abandon", WallpaperMode::Random { pool: None });

        // A second theme, so abandoning the first leaves something to draw.
        let beta = dir.join("themes").join("Beta");
        std::fs::create_dir_all(&beta).unwrap();
        std::fs::write(beta.join("solar.json"), "[]").unwrap();

        let mut daemon = DaemonApplication::with_config_path(config_path);
        daemon.handle_random_mode(&mut config).unwrap();
        let drawn = daemon
            .random_state
            .as_ref()
            .and_then(|state| state.current_theme.clone())
            .expect("a theme was drawn");

        assert!(
            daemon.abandon_current_random_theme(&config).unwrap(),
            "another candidate exists"
        );

        let state = daemon.random_state.as_ref().unwrap();
        assert!(state.current_theme.is_none());
        assert!(state.abandoned.contains(&drawn));
        assert!(
            !dir.join("random_selection.json").exists(),
            "the persisted draw has to go with the selection"
        );

        // The next draw cannot pick the abandoned theme again.
        config.set_wallpaper_mode(WallpaperMode::Random { pool: None });
        daemon.handle_random_mode(&mut config).unwrap();
        let redrawn = daemon
            .random_state
            .as_ref()
            .and_then(|state| state.current_theme.clone())
            .expect("another theme was drawn");

        assert_ne!(redrawn, drawn);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The pool has to survive the rewrite to `Fixed`: the redraw after a failed theme
    /// runs against that rewritten configuration, and reading the pool off it saw every
    /// installed theme — so a pool of one was abandoned even though it was the only
    /// candidate the user allowed.
    #[test]
    fn a_pool_of_one_is_kept_when_the_drawn_theme_cannot_be_applied() {
        let (mut config, config_path, dir) = random_config(
            "abandon_pool_of_one",
            WallpaperMode::Random {
                pool: Some(vec!["Alpha".to_string()]),
            },
        );

        // A theme outside the pool, so "all installed themes" is a different set.
        let beta = dir.join("themes").join("Beta");
        std::fs::create_dir_all(&beta).unwrap();
        std::fs::write(beta.join("solar.json"), "[]").unwrap();

        let mut daemon = DaemonApplication::with_config_path(config_path);
        daemon.handle_random_mode(&mut config).unwrap();

        assert_eq!(
            daemon
                .random_state
                .as_ref()
                .unwrap()
                .current_theme
                .as_deref(),
            Some("Alpha")
        );
        assert!(matches!(
            config.wallpaper_mode(),
            WallpaperMode::Fixed { .. }
        ));

        assert!(
            !daemon.abandon_current_random_theme(&config).unwrap(),
            "the pool has no other candidate, so the failing theme must stay selected"
        );
        assert_eq!(
            daemon
                .random_state
                .as_ref()
                .unwrap()
                .current_theme
                .as_deref(),
            Some("Alpha"),
            "the only pooled theme must not be abandoned"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A lone candidate is kept: dropping it would leave random mode with nothing to
    /// apply and rebuild the engine on every retry, which is worse than the backoff.
    #[test]
    fn a_lone_random_theme_is_kept_when_it_cannot_be_applied() {
        let (mut config, config_path, dir) =
            random_config("abandon_lone", WallpaperMode::Random { pool: None });

        let mut daemon = DaemonApplication::with_config_path(config_path);
        daemon.handle_random_mode(&mut config).unwrap();

        assert!(
            !daemon.abandon_current_random_theme(&config).unwrap(),
            "there is nothing else to draw"
        );
        assert!(
            daemon
                .random_state
                .as_ref()
                .unwrap()
                .current_theme
                .is_some(),
            "the failing theme stays selected"
        );
        assert!(dir.join("random_selection.json").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── wait_for_config_change ──────────────────────────────────────────────

    /// A watcher over a scratch config file, with its file stamp recorded.
    fn watcher_for(name: &str) -> (ConfigWatcher, PathBuf) {
        // The process id keeps two checkouts running their suites at the same time
        // from sharing this directory: one removes it while the other is waiting on it.
        let dir =
            std::env::temp_dir().join(format!("dwall_daemon_wait_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let path = dir.join("config.toml");
        std::fs::write(&path, "interval = 600\n").unwrap();

        let mut watcher = ConfigWatcher::new(path.clone());
        watcher.update_stamp().unwrap();

        (watcher, path)
    }

    #[test]
    fn the_wait_ends_after_the_duration_when_nothing_changes() {
        let (watcher, path) = watcher_for("quiet");
        let dir = path.parent().unwrap().to_path_buf();
        let started = Instant::now();

        assert_eq!(
            wait_for_config_change(&watcher, Duration::from_millis(250)),
            WakeReason::Timeout
        );
        assert!(started.elapsed() >= Duration::from_millis(250));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_non_midnight_wait_ignores_the_date() {
        use std::cell::Cell;

        let (watcher, path) = watcher_for("date_ignored");
        let dir = path.parent().unwrap().to_path_buf();

        // The same rollover the date-aware wait catches: with the flag off, the wait
        // must not look at the date at all, so it still times out.
        let calls = Cell::new(0u32);
        let date = || {
            let call = calls.get();
            calls.set(call + 1);
            if call == 0 {
                Some((2026, Month::March, 28))
            } else {
                Some((2026, Month::March, 29))
            }
        };

        assert_eq!(
            wait_for_changes_with(&watcher, Duration::from_millis(250), false, &date),
            WakeReason::Timeout
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn a_date_rollover_ends_the_date_aware_wait() {
        use std::cell::Cell;

        let (watcher, path) = watcher_for("date_rollover");
        let dir = path.parent().unwrap().to_path_buf();

        let calls = Cell::new(0u32);
        let date = || {
            let call = calls.get();
            calls.set(call + 1);
            if call == 0 {
                Some((2026, Month::March, 28))
            } else {
                Some((2026, Month::March, 29))
            }
        };

        // Ten seconds is two five-second slices: a wait that only looks at the date
        // after the full duration would take the whole ten, so the assertion covers
        // the early return this fix exists for.
        let started = Instant::now();
        assert_eq!(
            wait_for_changes_with(&watcher, Duration::from_secs(10), true, &date),
            WakeReason::DateChanged
        );
        assert!(
            started.elapsed() < Duration::from_secs(8),
            "the wait must end on the first slice after the rollover"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_date_aware_wait_still_times_out_without_a_rollover() {
        let (watcher, path) = watcher_for("date_quiet");
        let dir = path.parent().unwrap().to_path_buf();
        let date = || Some((2026, Month::March, 28));

        assert_eq!(
            wait_for_changes_with(&watcher, Duration::from_millis(250), true, &date),
            WakeReason::Timeout
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The regression test for the latency: with `interval = 600` a saved setting
    /// used to wait out the whole interval, because the file was only checked at the
    /// top of the loop.
    #[test]
    fn a_change_during_the_wait_ends_it_early() {
        let (watcher, path) = watcher_for("changed");
        let dir = path.parent().unwrap().to_path_buf();

        let writer = std::thread::spawn(move || {
            // Long enough that the wait is already sleeping, short enough that a
            // missed slice would be visible against the 30s timeout below.
            sleep(Duration::from_millis(150));
            std::fs::write(&path, "interval = 30\n").unwrap();
        });

        let started = Instant::now();
        let changed = wait_for_config_change(&watcher, Duration::from_secs(30));
        let elapsed = started.elapsed();

        writer.join().unwrap();

        assert_eq!(
            changed,
            WakeReason::ConfigChanged,
            "the wait has to notice the change"
        );
        assert!(
            elapsed < Duration::from_secs(10),
            "the wait must not run out the interval: {elapsed:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── Resume detection ────────────────────────────────────────────────────

    /// A five-second slice is the shape the wait uses; the slack exists so a busy
    /// machine is not mistaken for a suspended one, and the gap has to be a real
    /// sleep to count.
    #[test]
    fn a_slice_that_took_far_too_long_is_a_resume() {
        let slice = Duration::from_secs(5);

        assert!(!slice_was_a_resume(slice, Duration::from_secs(5)));
        assert!(!slice_was_a_resume(slice, Duration::from_secs(20)));
        assert!(!slice_was_a_resume(slice, slice + Duration::from_secs(30)));
        assert!(slice_was_a_resume(slice, slice + Duration::from_secs(31)));
        // An overnight sleep is the case this exists for.
        assert!(slice_was_a_resume(slice, Duration::from_secs(8 * 3600)));
    }

    /// A configuration file that disappears is a change too, and the same wait
    /// notices it.
    #[test]
    fn a_removed_configuration_file_ends_the_wait() {
        let (watcher, path) = watcher_for("removed");
        let dir = path.parent().unwrap().to_path_buf();

        let remover = std::thread::spawn(move || {
            sleep(Duration::from_millis(150));
            std::fs::remove_file(&path).unwrap();
        });

        let started = Instant::now();
        let changed = wait_for_config_change(&watcher, Duration::from_secs(30));
        let elapsed = started.elapsed();

        remover.join().unwrap();

        assert_eq!(changed, WakeReason::ConfigChanged);
        assert!(elapsed < Duration::from_secs(10), "{elapsed:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
