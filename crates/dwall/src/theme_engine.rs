//! Theme update engine: applies wallpapers and color scheme for a single cycle.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use time::OffsetDateTime;

use crate::DwallResult;
use crate::color_scheme::{ColorSchemeApplier, ColorSchemeProvider};
use crate::config::Config;
use crate::monitor::{MonitorProvider, MonitorSnapshot, monitor_targets};
use crate::solar::{Position, PositionProvider, SolarPosition};
use crate::theme::{
    ThemeData, ThemeError, get_theme_directory_path, load_cached_theme_data, wallpaper_image_path,
};
use crate::wallpaper::WallpaperProvider;

/// What the engine last applied to a monitor or the lock screen, beyond the path
/// Windows reports.
///
/// `GetWallpaper` and the lock-screen URI comparison only answer with a path. An in-place
/// theme update keeps the folder name and every frame filename, so the path matches
/// while the image bytes differ; a re-read of `theme.toml`/`solar.json` produces a new
/// `Rc`, which is what tells the engine to force a set. The battery wallpaper is a plain
/// file, so its path is its identity.
#[derive(Clone)]
enum AppliedImage {
    Theme(Rc<ThemeData>),
    Battery(PathBuf),
}

/// A borrowed view of the image a cycle is about to apply, so an unchanged cycle can
/// compare without allocating a stored record (the map holds the owned form above).
#[derive(Clone, Copy)]
enum ImageRef<'a> {
    Theme(&'a Rc<ThemeData>),
    Battery(&'a Path),
}

impl AppliedImage {
    fn matches(&self, current: ImageRef<'_>) -> bool {
        match (self, current) {
            (Self::Theme(applied), ImageRef::Theme(current)) => Rc::ptr_eq(applied, current),
            (Self::Battery(applied), ImageRef::Battery(current)) => applied == current,
            _ => false,
        }
    }
}

/// Orchestrates the solar-based theme update cycle.
///
/// Generic over what it drives rather than fixed to the Windows backends, so the
/// cycle — which monitor gets which theme, what happens when one of them fails, what
/// the lock screen shows — can be tested against doubles. It used to take the
/// concrete `WallpaperSetter`/`DisplayMonitorProvider`/`ColorSchemeScheduler`, which
/// left the entire orchestration layer untestable: nothing outside
/// [`crate::daemon`] could build one.
pub(crate) struct ThemeEngine<'a, M, W, C, P>
where
    M: MonitorProvider,
    W: WallpaperProvider,
    C: ColorSchemeProvider,
    P: PositionProvider,
{
    config: &'a Config,
    position_provider: P,
    wallpaper_setter: W,
    /// Shared with the wallpaper setter in production, so both see one snapshot of
    /// the displays.
    monitor_provider: Rc<M>,
    color_scheme_applier: ColorSchemeApplier<C>,
    /// The position the last cycle ran with.
    ///
    /// The schedule needs the same position the cycle used; asking the provider again
    /// would re-read the location sensor just to decide when to wake up.
    last_position: Cell<Option<Position>>,
    /// AC/battery state, injected so the cycle is testable.
    power_status: fn() -> bool,
    /// Whether a cycle has already reported that the configuration names no monitor.
    ///
    /// A fresh install has no monitor map at all, and the default interval is 15
    /// seconds: reporting that state every cycle filled the log (and rotated its five
    /// backups away) for a condition that is not a failure. Once per engine generation
    /// at INFO, then DEBUG.
    empty_cycle_reported: Cell<bool>,
    /// Set when the machine has just resumed, so the next cycle re-applies the lock
    /// screen even though the comparison says it is already right.
    ///
    /// Windows does not reliably repaint the lock screen after a resume; the setting
    /// still names the image while the screen draws black. Only writing it again
    /// clears that, and the comparison would otherwise skip it until the theme's frame
    /// changes — hours later.
    reapply_lock_screen: Cell<bool>,
    /// What this engine last applied to each monitor, keyed by device path.
    ///
    /// The platform comparison only knows the path; this is how the engine tells a
    /// still-valid path from a theme whose data was reloaded or a target it has not
    /// applied since starting. A successful set records it; a failure does not, so the
    /// next cycle still forces. An unchanged cycle compares by reference and allocates
    /// nothing.
    applied_monitors: RefCell<HashMap<String, AppliedImage>>,
    /// What this engine last applied to the lock screen, if anything.
    applied_lock_screen: RefCell<Option<AppliedImage>>,
    /// Reports the solar and lock-screen failures of a cycle once per distinct set.
    ///
    /// A theme that cannot be applied fails on every cycle (a deleted frame, a
    /// manifest that no longer parses), and a partial failure does not take the
    /// daemon's backoff — `process_theme_cycle_at` only errors when every configured
    /// monitor failed. Repeating the same warning every interval rotated the log
    /// through its whole budget, so the set is reported once and repeats are demoted
    /// to `debug!` until it changes or a cycle succeeds.
    failures: FailureReporter,
    /// Reports the failure that has no cycle of its own: a configured
    /// `battery_wallpaper` that no longer exists. It is resolved before either cycle
    /// runs, so sharing the reporter above would let the solar cycle that follows
    /// clear its signature every interval.
    battery_failures: FailureReporter,
}

impl<'a, M, W, C, P> ThemeEngine<'a, M, W, C, P>
where
    M: MonitorProvider,
    W: WallpaperProvider,
    C: ColorSchemeProvider,
    P: PositionProvider,
{
    pub(crate) fn new(
        config: &'a Config,
        state_dir: &Path,
        wallpaper_setter: W,
        monitor_provider: Rc<M>,
        color_scheme_provider: C,
        position_provider: P,
        power_status: fn() -> bool,
    ) -> Self {
        info!(
            auto_detect_color_mode = config.auto_detect_color_scheme(),
            image_format = ?config.image_format(),
            update_interval_seconds = config.interval(),
            "Initializing theme engine"
        );

        Self {
            config,
            position_provider,
            wallpaper_setter,
            monitor_provider,
            color_scheme_applier: ColorSchemeApplier::new(color_scheme_provider, state_dir),
            last_position: Cell::new(None),
            power_status,
            empty_cycle_reported: Cell::new(false),
            reapply_lock_screen: Cell::new(false),
            applied_monitors: RefCell::new(HashMap::new()),
            applied_lock_screen: RefCell::new(None),
            failures: FailureReporter::default(),
            battery_failures: FailureReporter::default(),
        }
    }

    /// Returns the update interval in seconds
    pub(crate) fn update_interval(&self) -> u16 {
        self.config.interval()
    }

    /// Runs a single theme update cycle.
    ///
    /// A configured battery wallpaper short-circuits the solar path entirely: on
    /// battery there is nothing to compute, only an image to keep in place.
    pub(crate) fn run_once(&self) -> DwallResult<()> {
        if let Some(path) = self.active_battery_wallpaper() {
            return self.run_battery_cycle(path);
        }

        let position = self.position_provider.get_current_position()?;
        self.process_theme_cycle(&position)
    }

    /// The configured battery wallpaper, when the machine is on battery and the
    /// file is still readable.
    fn active_battery_wallpaper(&self) -> Option<&Path> {
        let path = self.config.battery_wallpaper()?;
        if !(self.power_status)() {
            // The condition is gone; a failure recorded on battery must not linger.
            self.battery_failures.clear();
            return None;
        }

        if !path.is_file() {
            self.battery_failures.report(&[WallpaperFailure::for_target(
                "battery wallpaper",
                &format_args!("{} does not exist", path.display()),
            )]);
            return None;
        }

        self.battery_failures.clear();
        Some(path)
    }

    /// Applies the battery wallpaper without touching the solar/theme path.
    fn run_battery_cycle(&self, path: &Path) -> DwallResult<()> {
        // The solar schedule must not be computed from the position of the last
        // pre-battery cycle; the next AC cycle records a fresh one.
        self.last_position.set(None);

        let now_local = OffsetDateTime::now_local()?;
        self.color_scheme_applier
            .apply_battery_scheme(self.config, &now_local)?;

        let monitors = self.monitor_provider.get_monitors()?;
        self.retain_present_monitors(&monitors);
        let mut failures = Vec::new();

        for monitor_id in monitors.keys() {
            let force = self.monitor_needs_force(monitor_id, ImageRef::Battery(path));

            if let Err(e) = self
                .wallpaper_setter
                .set_monitor_wallpaper(monitor_id, path, force)
            {
                failures.push(WallpaperFailure::for_monitor(
                    monitor_id,
                    None,
                    &format_args!("{e} (battery wallpaper {})", path.display()),
                ));
            } else if force {
                self.remember_monitor_applied(
                    monitor_id,
                    AppliedImage::Battery(path.to_path_buf()),
                );
            }
        }

        // Monitor failures only: a lock-screen failure does not mean the monitors are
        // covered, so it must not change the cycle's outcome.
        let failed = failures.len();

        if self.config.lock_screen_wallpaper_enabled() {
            let force = self.reapply_lock_screen.get()
                || self.lock_screen_needs_force(ImageRef::Battery(path));
            match self.wallpaper_setter.set_lock_screen_image(path, force) {
                Ok(()) => {
                    self.reapply_lock_screen.set(false);
                    if force {
                        self.remember_lock_screen_applied(AppliedImage::Battery(
                            path.to_path_buf(),
                        ));
                    }
                }
                Err(e) => failures.push(WallpaperFailure::for_target(
                    "lock screen",
                    &format_args!("{e} (battery wallpaper {})", path.display()),
                )),
            }
        }

        // One report for the set: the battery cycle repeats every interval, so the same
        // missing file or unwritable monitor must not warn every time.
        self.failures.report(&failures);

        if failed > 0 && failed == monitors.len() {
            return Err(ThemeError::AllConfiguredMonitorsFailed { failed }.into());
        }

        Ok(())
    }

    /// Checks if monitor configuration has changed and reloads if necessary
    pub(crate) fn reload_if_monitors_changed(&self) -> bool {
        let changed = match self.monitor_provider.has_configuration_changed() {
            Ok(changed) => changed,
            Err(e) => {
                // The only place a monitor-enumeration failure used to disappear
                // without a trace.
                warn!(
                    error = %e,
                    "Failed to check the display configuration, keeping the current one"
                );
                false
            }
        };

        if changed {
            info!("Monitor configuration changed, reapplying wallpapers");
            if let Some(path) = self.active_battery_wallpaper() {
                if let Err(e) = self.run_battery_cycle(path) {
                    error!(error = %e, "Failed to reapply the battery wallpaper after monitor change");
                }
            } else if let Ok(position) = self.position_provider.get_current_position()
                && let Err(e) = self.process_theme_cycle(&position)
            {
                error!(error = %e, "Failed to reapply after monitor change");
            }
        }

        changed
    }

    /// Process theme cycle for the current geographic position
    pub(crate) fn process_theme_cycle(&self, position: &Position) -> DwallResult<()> {
        let now_local = OffsetDateTime::now_local()?;

        self.process_theme_cycle_at(position, &now_local)
    }

    /// [`process_theme_cycle`](Self::process_theme_cycle) for an explicit local time.
    ///
    /// The frame a theme shows is chosen from the sun's position at that instant, so
    /// testing the choice means naming the instant rather than depending on when the
    /// test happens to run.
    fn process_theme_cycle_at(
        &self,
        position: &Position,
        now_local: &OffsetDateTime,
    ) -> DwallResult<()> {
        let now = now_local.assume_utc();
        let solar_position = SolarPosition::new(position, &now);
        let available_monitors = self.monitor_provider.get_monitors()?;
        self.retain_present_monitors(&available_monitors);

        // Recorded before anything can fail: the schedule only needs to know which
        // position the daemon is reasoning about, and a failed wallpaper write does not
        // change that.
        self.last_position.set(Some(*position));

        // The lock screen shows the theme of the first monitor that applied
        // successfully, in monitor order. A HashMap has no order, so taking the first
        // configured theme instead would let the lock screen change every cycle when
        // each monitor maps to a different theme.
        let mut lock_screen_theme = None;
        let mut failures = Vec::new();
        let outcome = apply_monitor_targets(
            monitor_targets(
                self.config.monitor_specific_wallpapers(),
                &available_monitors,
            ),
            |monitor_id, theme_id| {
                let result = self.process_single(monitor_id, theme_id, &solar_position);
                if result.is_ok() && lock_screen_theme.is_none() {
                    lock_screen_theme = Some(theme_id.to_string());
                }

                result
            },
            &mut failures,
        );

        if let Some(theme_id) = lock_screen_theme.as_deref()
            && let Err(e) = self.process_lock_screen(&solar_position, theme_id)
        {
            failures.push(WallpaperFailure::for_target_theme(
                "lock screen",
                theme_id,
                &e,
            ));
        }

        // One report per cycle: the monitors and the lock screen share one signature,
        // so a cycle that keeps failing the same way warns once and then stays quiet.
        self.failures.report(&failures);

        // Runs even when no wallpaper could be applied: the light/dark switch is
        // driven by the sun and has nothing to do with a broken theme.
        self.color_scheme_applier.update_color_scheme_with_power(
            self.config,
            now_local,
            &solar_position,
            (self.power_status)(),
        )?;

        if outcome.applied == 0 && outcome.failed == 0 && !available_monitors.is_empty() {
            // Nothing was configured for these monitors, which is not a failure:
            // a default configuration has no monitor map at all, and `dwall --once`
            // has to keep exiting 0 there. Reported once per configuration rather
            // than once per interval: at the 15 s default this was 5 760 WARN lines a
            // day for the state every fresh installation starts in.
            if self.empty_cycle_reported.replace(true) {
                debug!(
                    total_monitors = available_monitors.len(),
                    "No monitor received a wallpaper in this cycle"
                );
            } else {
                info!(
                    total_monitors = available_monitors.len(),
                    "No monitor is configured for a wallpaper yet"
                );
            }
        }

        debug!(
            successful_monitors = outcome.applied,
            failed_monitors = outcome.failed,
            total_monitors = available_monitors.len(),
            "Theme cycle completed"
        );

        // Fail the cycle only now that everything else has run, so the caller's
        // backoff and the log entry stand for "the wallpapers could not be
        // applied" rather than "the whole update failed".
        if outcome.every_configured_monitor_failed() {
            return Err(ThemeError::AllConfiguredMonitorsFailed {
                failed: outcome.failed,
            }
            .into());
        }

        Ok(())
    }

    fn process_single(
        &self,
        monitor_id: &str,
        theme_id: &str,
        solar_position: &SolarPosition,
    ) -> DwallResult<()> {
        let (theme_dir, is_customized) = get_theme_directory_path(self.config, theme_id);

        debug!(
            theme_dir = %theme_dir.display(),
            is_customized = is_customized,
            theme_id = theme_id,
            "Using theme directory"
        );

        let (image_path, theme_data) =
            self.select_wallpaper_path(&theme_dir, solar_position, is_customized, theme_id)?;

        let force = self.monitor_needs_force(monitor_id, ImageRef::Theme(&theme_data));

        self.wallpaper_setter
            .set_monitor_wallpaper(monitor_id, &image_path, force)
            .map_err(|e| ThemeError::WallpaperApplyFailed {
                path: image_path.display().to_string(),
                source: Box::new(e),
            })?;
        if force {
            self.remember_monitor_applied(monitor_id, AppliedImage::Theme(theme_data));
        }

        debug!(
            monitor_id = monitor_id,
            wallpaper_path = %image_path.display(),
            "Successfully applied solar wallpaper to monitor"
        );

        Ok(())
    }

    /// Re-applies the lock screen on the next cycle, comparison or not.
    ///
    /// Called once after the machine resumes; the flag is cleared only after a
    /// lock-screen set succeeds, so a failed cycle retries it.
    pub(crate) fn reapply_lock_screen_on_next_cycle(&self) {
        self.reapply_lock_screen.set(true);
    }

    /// Whether a monitor has to be written even when its current path already matches.
    ///
    /// True before this engine has applied the monitor once (a daemon restart cannot
    /// know what the previous one set), and whenever the theme data was reloaded or the
    /// battery image path changed since the last successful application.
    fn monitor_needs_force(&self, monitor_id: &str, image: ImageRef<'_>) -> bool {
        self.applied_monitors
            .borrow()
            .get(monitor_id)
            .is_none_or(|applied| !applied.matches(image))
    }

    /// Whether the lock screen has to be written even when its current path matches.
    fn lock_screen_needs_force(&self, image: ImageRef<'_>) -> bool {
        self.applied_lock_screen
            .borrow()
            .as_ref()
            .is_none_or(|applied| !applied.matches(image))
    }

    /// Records a successful monitor application that changed the monitor's image.
    fn remember_monitor_applied(&self, monitor_id: &str, image: AppliedImage) {
        self.applied_monitors
            .borrow_mut()
            .insert(monitor_id.to_string(), image);
    }

    /// Records the lock-screen image that was just applied successfully.
    fn remember_lock_screen_applied(&self, image: AppliedImage) {
        *self.applied_lock_screen.borrow_mut() = Some(image);
    }

    /// Drops remembered state for monitors that are no longer attached.
    ///
    /// The map is keyed by device path; without this, every display ever attached would
    /// keep its entry (and a strong reference to a theme's parsed data) for the life of
    /// the daemon. A monitor that comes back is a fresh target and forces a set again.
    fn retain_present_monitors(&self, monitors: &MonitorSnapshot) {
        self.applied_monitors
            .borrow_mut()
            .retain(|monitor_id, _| monitors.contains_key(monitor_id));
    }

    /// The failure set the last reported cycle went through, for the tests.
    #[cfg(test)]
    fn reported_failure_signature(&self) -> Option<String> {
        self.failures.last_signature.borrow().clone()
    }

    /// The battery failure the last resolution reported, for the tests.
    #[cfg(test)]
    fn reported_battery_signature(&self) -> Option<String> {
        self.battery_failures.last_signature.borrow().clone()
    }

    /// Applies the lock screen wallpaper if enabled
    fn process_lock_screen(
        &self,
        solar_position: &SolarPosition,
        lock_screen_theme_id: &str,
    ) -> DwallResult<()> {
        if !self.config.lock_screen_wallpaper_enabled() {
            return Ok(());
        }

        let (theme_dir, is_customized) =
            get_theme_directory_path(self.config, lock_screen_theme_id);

        let (image_path, theme_data) = self.select_wallpaper_path(
            &theme_dir,
            solar_position,
            is_customized,
            lock_screen_theme_id,
        )?;

        // The resume flag stays set until a set succeeds. Clearing it before the call
        // lost the request when that call failed: the data is unchanged, so the identity
        // check cannot ask for it again and the next cycle would trust the stale path.
        // A first application or reloaded theme data also forces one set.
        let force = self.reapply_lock_screen.get()
            || self.lock_screen_needs_force(ImageRef::Theme(&theme_data));
        self.wallpaper_setter
            .set_lock_screen_image(&image_path, force)
            .map_err(|e| ThemeError::WallpaperApplyFailed {
                path: image_path.display().to_string(),
                source: Box::new(e),
            })?;
        self.reapply_lock_screen.set(false);
        if force {
            self.remember_lock_screen_applied(AppliedImage::Theme(theme_data));
        }

        Ok(())
    }

    /// Selects the wallpaper image path matching the current solar position
    fn select_wallpaper_path(
        &self,
        theme_dir: &Path,
        solar_position: &SolarPosition,
        is_customized: bool,
        theme_id: &str,
    ) -> DwallResult<(PathBuf, Rc<ThemeData>)> {
        let theme_data = load_cached_theme_data(theme_dir)?;
        let sun_altitude_degrees = solar_position.altitude();
        let sun_azimuth_degrees = solar_position.azimuth();

        debug!(
            sun_altitude = sun_altitude_degrees,
            sun_azimuth = sun_azimuth_degrees,
            theme_directory = %theme_dir.display(),
            "Calculated current solar position for wallpaper selection"
        );

        let optimal_image_index = theme_data
            .frames
            .find_closest_image(sun_altitude_degrees, sun_azimuth_degrees)
            .ok_or(ThemeError::ImageSolarConfigurationMismatch {
                expected: theme_data.angles.len(),
                found: 0,
            })?;

        // Custom themes declare their own image format; legacy themes use the config's.
        let image_format = theme_data
            .image_format
            .clone()
            .unwrap_or_else(|| self.config.image_format().clone());

        let image_path =
            wallpaper_image_path(theme_dir, optimal_image_index, &image_format, is_customized);

        if !image_path.exists() {
            return Err(ThemeError::WallpaperImageMissing {
                path: image_path.display().to_string(),
            }
            .into());
        }

        debug!(
            wallpaper_path = %image_path.display(),
            image_index = optimal_image_index,
            theme_id = theme_id,
            "Selected optimal solar wallpaper"
        );

        Ok((image_path, theme_data))
    }

    /// The themes the schedule probe will read, resolved once per probe.
    ///
    /// Delegates to `schedule::probe_targets`; the display list is read here because
    /// this type owns the monitor provider and the error log that goes with it.
    fn resolve_probe_targets(&self) -> Option<Vec<Rc<ThemeData>>> {
        let monitors = match self.monitor_provider.get_monitors() {
            Ok(monitors) => monitors,
            Err(e) => {
                // Debug rather than warn: a display list that cannot be read is
                // reported by `reload_if_monitors_changed`, which runs every cycle.
                debug!(
                    error = %e,
                    "Cannot resolve the schedule targets without the display list"
                );
                return None;
            }
        };

        Some(crate::schedule::probe_targets(self.config, &monitors))
    }

    /// How long until the daemon's output would change, within `horizon`.
    ///
    /// "Output" is both what the monitors show and the light/dark scheme, combined into
    /// one state so the loop wakes for whichever comes first. `None` when nothing
    /// changes inside the window, or when the state cannot be evaluated; the caller
    /// keeps its interval, so a missing answer only costs precision.
    pub(crate) fn next_event_within(
        &self,
        now_local: &OffsetDateTime,
        horizon: Duration,
    ) -> Option<Duration> {
        let position = self.last_position.get()?;
        let scheme_enabled = self.scheme_enabled_for_schedule();
        let targets = self.resolve_probe_targets()?;

        crate::schedule::next_event_within(
            now_local,
            horizon,
            &position,
            scheme_enabled,
            &targets,
            &self.color_scheme_applier,
        )
    }

    /// The daemon's output at `at`, as one comparable value.
    ///
    /// Kept separate from the search so a test can compare the schedule against a
    /// second-by-second scan of the very same function — the search must find the first
    /// change of *this* state, not of a re-implementation of it.
    #[cfg(test)]
    fn output_at(
        &self,
        position: &Position,
        at: &OffsetDateTime,
        targets: &[Rc<ThemeData>],
    ) -> Option<(Vec<u8>, Option<crate::color_scheme::ColorScheme>)> {
        crate::schedule::output_at(
            position,
            at,
            self.scheme_enabled_for_schedule(),
            targets,
            &self.color_scheme_applier,
        )
    }

    /// Whether the schedule should include the light/dark switch.
    ///
    /// The decision is a function of the sun's geometric altitude alone, so it no
    /// longer depends on the scheme Windows is showing. The schedule only needs to
    /// know whether automatic switching is enabled.
    fn scheme_enabled_for_schedule(&self) -> bool {
        self.config.auto_detect_color_scheme()
    }

    /// A battery/AC transition does not move the sun, so poll at least once a minute
    /// while dark-on-battery is active. The cap only applies when the scheme switch
    /// is on; with it off the option is inert and must not shorten the interval.
    pub(crate) fn cap_for_power_polling(&self, wait: Duration) -> Duration {
        let battery_mode = self.config.battery_wallpaper().is_some()
            || (self.config.auto_detect_color_scheme() && self.config.dark_on_battery());

        if battery_mode {
            wait.min(Duration::from_secs(60))
        } else {
            wait
        }
    }

    /// The wait the loop should use now that a cycle has finished.
    ///
    /// The interval stays the ceiling: it is the period after which the daemon
    /// recomputes everything anyway, which is what bounds the damage from a clock jump,
    /// a suspended machine, a theme edited on disk or a position that moved. The
    /// schedule only trims the wait when a change is due sooner.
    pub(crate) fn next_wait(&self) -> Duration {
        let interval =
            self.cap_for_power_polling(Duration::from_secs(self.update_interval().into()));

        let Ok(now_local) = OffsetDateTime::now_local() else {
            return interval;
        };

        scheduled_wait(interval, self.next_event_within(&now_local, interval))
    }
}

/// The wait for a finished cycle: the schedule's answer if it is closer, else the
/// interval, and never zero.
///
/// A zero wait would run the cycle again immediately, which is what a change that is
/// already due would otherwise produce.
fn scheduled_wait(interval: Duration, event: Option<Duration>) -> Duration {
    event.map_or(interval, |event| {
        event.clamp(crate::schedule::MIN_WAIT, interval)
    })
}

/// What one pass over the configured monitors did.
#[derive(Debug, Default, PartialEq, Eq)]
struct MonitorPassOutcome {
    /// Monitors that were given their wallpaper.
    applied: usize,
    /// Configured monitors whose wallpaper could not be applied.
    failed: usize,
}

impl MonitorPassOutcome {
    /// Whether nothing that was configured succeeded.
    ///
    /// Deliberately not "nothing was applied": a configuration that names no
    /// monitor has nothing to do and is not a failure, which is what keeps
    /// `dwall --once` on a default configuration exiting 0.
    fn every_configured_monitor_failed(&self) -> bool {
        self.applied == 0 && self.failed > 0
    }
}

/// One target whose wallpaper could not be applied in this cycle.
struct WallpaperFailure {
    /// A monitor's device path, or a named target such as `lock screen`.
    target: String,
    /// The theme the target was asked to show, when the failure belongs to a theme.
    theme_id: Option<String>,
    error: String,
}

impl WallpaperFailure {
    fn for_monitor(
        monitor_id: &str,
        theme_id: Option<&str>,
        error: &dyn std::fmt::Display,
    ) -> Self {
        Self {
            target: monitor_id.to_string(),
            theme_id: theme_id.map(str::to_string),
            error: error.to_string(),
        }
    }

    fn for_target(target: &str, error: &dyn std::fmt::Display) -> Self {
        Self {
            target: target.to_string(),
            theme_id: None,
            error: error.to_string(),
        }
    }

    /// A named target that was showing a theme, such as the lock screen.
    fn for_target_theme(target: &str, theme_id: &str, error: &dyn std::fmt::Display) -> Self {
        Self {
            target: target.to_string(),
            theme_id: Some(theme_id.to_string()),
            error: error.to_string(),
        }
    }

    /// The comparable form used to tell "the same failure again" from a new one.
    fn signature(&self) -> String {
        format!(
            "{}\u{1}{}\u{1}{}",
            self.target,
            self.theme_id.as_deref().unwrap_or(""),
            self.error
        )
    }
}

/// Reports a failure set once, demoting repeats of the same set to `debug!`.
///
/// The cycle repeats every few seconds, so a permanent failure (a deleted frame, a
/// monitor the shell will not accept a wallpaper for) would otherwise write a warning
/// per target per cycle and rotate the 5 MB log through its budget. The signature is
/// the whole set: a different failure, or another target joining a failing one, is new
/// and is reported at WARN again.
#[derive(Default)]
struct FailureReporter {
    last_signature: RefCell<Option<String>>,
}

/// What a failure set means for the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FailureDecision {
    /// Different from the set reported last time: write it at WARN.
    Report,
    /// The same set as last time: write it at DEBUG.
    Repeat,
}

impl FailureReporter {
    /// Whether this set is new, repeats the last one, or is empty (which clears).
    fn decision(&self, failures: &[WallpaperFailure]) -> Option<FailureDecision> {
        if failures.is_empty() {
            self.clear();
            return None;
        }

        // Compared as a set: whichever order the caller collected the targets in, one
        // failing target joining or leaving is what makes the report news again — not a
        // snapshot that happened to enumerate the same targets in another order.
        let mut signatures: Vec<String> =
            failures.iter().map(WallpaperFailure::signature).collect();
        signatures.sort();
        let signature = signatures.join("\u{2}");
        let mut last = self.last_signature.borrow_mut();

        if last.as_deref() == Some(signature.as_str()) {
            Some(FailureDecision::Repeat)
        } else {
            *last = Some(signature);
            Some(FailureDecision::Report)
        }
    }

    /// Logs the set: WARN the first time, DEBUG while it repeats.
    fn report(&self, failures: &[WallpaperFailure]) {
        let Some(decision) = self.decision(failures) else {
            return;
        };

        for failure in failures {
            match decision {
                FailureDecision::Report => warn!(
                    target = %failure.target,
                    theme_id = %failure.theme_id.as_deref().unwrap_or("-"),
                    error = %failure.error,
                    "Failed to apply wallpaper"
                ),
                FailureDecision::Repeat => debug!(
                    target = %failure.target,
                    theme_id = %failure.theme_id.as_deref().unwrap_or("-"),
                    error = %failure.error,
                    "Wallpaper still failing"
                ),
            }
        }
    }

    fn clear(&self) {
        *self.last_signature.borrow_mut() = None;
    }
}

/// Applies `apply` to every target, counting successes and collecting failures.
///
/// The reason is collected rather than logged here so the caller can decide how often
/// to repeat it: a monitor whose theme is broken fails on every cycle, and a warning
/// per monitor per interval is what rotated the log.
fn apply_monitor_targets<'a, I, F>(
    targets: I,
    mut apply: F,
    failures: &mut Vec<WallpaperFailure>,
) -> MonitorPassOutcome
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
    F: FnMut(&str, &str) -> DwallResult<()>,
{
    let mut outcome = MonitorPassOutcome::default();

    for (monitor_id, theme_id) in targets {
        match apply(monitor_id, theme_id) {
            Ok(()) => outcome.applied += 1,
            Err(e) => {
                failures.push(WallpaperFailure::for_monitor(
                    monitor_id,
                    Some(theme_id),
                    &e,
                ));
                outcome.failed += 1;
            }
        }
    }

    outcome
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::{HashMap, HashSet};
    use std::fs;

    use super::*;
    use crate::color_scheme::ColorScheme;
    use crate::config::{MonitorSpecificWallpapers, WallpaperMode};
    use crate::monitor::MonitorSnapshot;
    use crate::platform::DisplayMonitor;

    // ── Doubles ─────────────────────────────────────────────────────────────
    //
    // The engine is generic over what it drives so these can stand in for the
    // Windows backends. They record what they were asked to do rather than only
    // answering, because what is under test is the *orchestration*: which monitor
    // gets which theme, and what a failure in one of them changes for the others.

    /// A theme's frames, expressed as the `solar.json` a legacy theme carries.
    const TWO_FRAMES: &str = r#"[
        {"index": 0, "altitude": -30.0, "azimuth": 0.0},
        {"index": 1, "altitude": 30.0, "azimuth": 0.0}
    ]"#;

    /// A theme with one frame: its image can never change.
    const ONE_FRAME: &str = r#"[
        {"index": 0, "altitude": 0.0, "azimuth": 0.0}
    ]"#;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dwall_engine_{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        dir
    }

    /// Writes a legacy theme: `solar.json` plus one image per frame.
    fn write_theme(
        themes_directory: &Path,
        theme_id: &str,
        frames: &str,
        format: &str,
        images: &[u32],
    ) {
        let theme_dir = themes_directory.join(theme_id);
        fs::create_dir_all(theme_dir.join(format)).unwrap();
        fs::write(theme_dir.join("solar.json"), frames).unwrap();

        for index in images {
            fs::write(
                theme_dir.join(format).join(format!("{index}.{format}")),
                "image",
            )
            .unwrap();
        }
    }

    /// A configuration rooted in a scratch directory, built through `serde` because
    /// the fields are private.
    fn config_at(themes_directory: &Path, mode: WallpaperMode, lock_screen: bool) -> Config {
        let json = format!(
            r#"{{"themes_directory":{},"customized_themes_directory":{},"image_format":"jpeg","lock_screen_wallpaper_enabled":{}}}"#,
            serde_json::to_string(&themes_directory.to_string_lossy()).unwrap(),
            serde_json::to_string(&themes_directory.join("custom").to_string_lossy()).unwrap(),
            lock_screen,
        );

        let mut config: Config = serde_json::from_str(&json).unwrap();
        config.set_wallpaper_mode(mode);
        config
    }

    struct StaticMonitors {
        monitors: HashMap<String, DisplayMonitor>,
    }

    impl MonitorProvider for StaticMonitors {
        fn get_monitors(&self) -> DwallResult<MonitorSnapshot> {
            Ok(MonitorSnapshot::new(self.monitors.clone()))
        }

        fn refresh_monitors(&self) -> DwallResult<MonitorSnapshot> {
            Ok(MonitorSnapshot::new(self.monitors.clone()))
        }

        fn has_configuration_changed(&self) -> DwallResult<bool> {
            Ok(false)
        }
    }

    /// What the cycle asked the wallpaper backend for.
    ///
    /// The state is shared rather than owned so the test keeps a handle while the
    /// engine owns its own: the engine takes its providers by value.
    #[derive(Default)]
    struct WallpaperCalls {
        applied: RefCell<Vec<(String, String)>>,
        applied_forced: RefCell<Vec<(String, bool)>>,
        lock_screen: RefCell<Vec<String>>,
        lock_screen_forced: RefCell<Vec<bool>>,
        failing_monitors: HashSet<String>,
        lock_screen_fails: Cell<bool>,
    }

    #[derive(Clone, Default)]
    struct RecordingWallpapers {
        calls: Rc<WallpaperCalls>,
    }

    impl RecordingWallpapers {
        fn failing_for(monitors: &[&str]) -> Self {
            Self {
                calls: Rc::new(WallpaperCalls {
                    failing_monitors: monitors.iter().map(|id| (*id).to_string()).collect(),
                    ..Default::default()
                }),
            }
        }

        fn failing_lock_screen() -> Self {
            Self {
                calls: Rc::new(WallpaperCalls {
                    lock_screen_fails: Cell::new(true),
                    ..Default::default()
                }),
            }
        }

        /// Lets the lock screen succeed again after a failing cycle.
        fn set_lock_screen_fails(&self, fails: bool) {
            self.calls.lock_screen_fails.set(fails);
        }

        /// The image file names applied to `monitor_id`, in order.
        fn images_for(&self, monitor_id: &str) -> Vec<String> {
            self.calls
                .applied
                .borrow()
                .iter()
                .filter(|(monitor, _)| monitor == monitor_id)
                .map(|(_, image)| image.clone())
                .collect()
        }

        fn monitors_touched(&self) -> Vec<String> {
            let mut monitors: Vec<String> = self
                .calls
                .applied
                .borrow()
                .iter()
                .map(|(monitor, _)| monitor.clone())
                .collect();
            monitors.sort();
            monitors.dedup();

            monitors
        }

        fn lock_screen_images(&self) -> Vec<String> {
            self.calls.lock_screen.borrow().clone()
        }

        /// Whether each monitor set asked to skip the path comparison.
        fn monitor_forces(&self, monitor_id: &str) -> Vec<bool> {
            self.calls
                .applied_forced
                .borrow()
                .iter()
                .filter(|(monitor, _)| monitor == monitor_id)
                .map(|(_, force)| *force)
                .collect()
        }

        /// Whether each lock-screen set asked to skip the comparison.
        fn lock_screen_forces(&self) -> Vec<bool> {
            self.calls.lock_screen_forced.borrow().clone()
        }
    }

    impl WallpaperProvider for RecordingWallpapers {
        fn set_monitor_wallpaper(
            &self,
            monitor_id: &str,
            image_path: &Path,
            force: bool,
        ) -> DwallResult<()> {
            self.calls
                .applied_forced
                .borrow_mut()
                .push((monitor_id.to_string(), force));

            if self.calls.failing_monitors.contains(monitor_id) {
                return Err(ThemeError::WallpaperImageMissing {
                    path: image_path.display().to_string(),
                }
                .into());
            }

            self.calls.applied.borrow_mut().push((
                monitor_id.to_string(),
                image_path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
            ));

            Ok(())
        }

        fn set_lock_screen_image(&self, image_path: &Path, force: bool) -> DwallResult<()> {
            if self.calls.lock_screen_fails.get() {
                return Err(ThemeError::WallpaperImageMissing {
                    path: image_path.display().to_string(),
                }
                .into());
            }

            self.calls.lock_screen.borrow_mut().push(
                image_path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
            );
            self.calls.lock_screen_forced.borrow_mut().push(force);

            Ok(())
        }
    }

    struct FixedPosition(Position);

    impl PositionProvider for FixedPosition {
        fn get_current_position(&self) -> DwallResult<Position> {
            Ok(self.0)
        }

        fn check_location_permission(&self) -> DwallResult<()> {
            Ok(())
        }
    }

    /// A machine where the user has switched location off, or denied it for this app.
    struct DeniedPosition;

    impl PositionProvider for DeniedPosition {
        fn get_current_position(&self) -> DwallResult<Position> {
            Err(crate::solar::GeolocationAccessError::Denied.into())
        }

        fn check_location_permission(&self) -> DwallResult<()> {
            Err(crate::solar::GeolocationAccessError::Denied.into())
        }
    }

    /// Records the color schemes the cycle asked for.
    #[derive(Clone, Default)]
    struct RecordingScheme {
        applied: Rc<RefCell<Vec<ColorScheme>>>,
    }

    impl RecordingScheme {
        fn applied(&self) -> Vec<ColorScheme> {
            self.applied.borrow().clone()
        }
    }

    impl ColorSchemeProvider for RecordingScheme {
        fn get_current_scheme(&self) -> DwallResult<ColorScheme> {
            Ok(ColorScheme::Light)
        }

        fn set_color_scheme(&self, scheme: ColorScheme) -> DwallResult<()> {
            self.applied.borrow_mut().push(scheme);

            Ok(())
        }
    }

    /// Everything one cycle needs, kept alive together.
    struct Fixture {
        config: Config,
        wallpapers: RecordingWallpapers,
        monitors: Rc<StaticMonitors>,
        scheme: RecordingScheme,
        position: Position,
        directory: PathBuf,
        themes_directory: PathBuf,
    }

    impl Fixture {
        fn new(
            name: &str,
            monitors: &[&str],
            mode: WallpaperMode,
            themes: &[(&str, &[u32])],
        ) -> Self {
            Self::new_with_frames(name, monitors, mode, themes, TWO_FRAMES)
        }

        /// [`new`](Self::new) with the frames every theme declares.
        ///
        /// A test that needs other frames has to hand them over here rather than
        /// rewriting `solar.json` afterwards: the theme cache is invalidated on the
        /// file's modification time, which has a one-second resolution, so a rewrite in
        /// the same second keeps serving the old angles.
        fn new_with_frames(
            name: &str,
            monitors: &[&str],
            mode: WallpaperMode,
            themes: &[(&str, &[u32])],
            frames: &str,
        ) -> Self {
            let themes: Vec<(&str, &str, &[u32])> = themes
                .iter()
                .map(|(theme_id, images)| (*theme_id, frames, *images))
                .collect();

            Self::new_with_theme_frames(name, monitors, mode, &themes)
        }

        /// [`new`](Self::new) with frames chosen per theme.
        ///
        /// A test that has to tell two themes apart by the image a frame selects needs
        /// this: with shared frames every theme resolves to the same image.
        fn new_with_theme_frames(
            name: &str,
            monitors: &[&str],
            mode: WallpaperMode,
            themes: &[(&str, &str, &[u32])],
        ) -> Self {
            let directory = scratch(name);
            let themes_directory = directory.join("themes");
            fs::create_dir_all(&themes_directory).unwrap();

            for (theme_id, frames, images) in themes {
                write_theme(&themes_directory, theme_id, frames, "jpg", images);
            }

            Self {
                config: config_at(&themes_directory, mode, false),
                wallpapers: RecordingWallpapers::default(),
                monitors: Rc::new(StaticMonitors {
                    monitors: tests::monitors(monitors),
                }),
                scheme: RecordingScheme::default(),
                position: beijing(),
                directory,
                themes_directory,
            }
        }

        fn fail_for(mut self, monitors: &[&str]) -> Self {
            self.wallpapers = RecordingWallpapers::failing_for(monitors);

            self
        }

        /// Rebuilds the configuration with the lock screen enabled, which is a field
        /// without a setter.
        fn with_lock_screen(mut self) -> Self {
            self.config = config_at(
                &self.themes_directory,
                self.config.wallpaper_mode().clone(),
                true,
            );

            self
        }

        /// Rebuilds the configuration with the light/dark switch off, so a schedule
        /// test only has the wallpapers to watch.
        fn without_color_scheme(mut self) -> Self {
            self.config = self.config_with_extra(r#""auto_detect_color_scheme":false"#);

            self
        }

        /// The fixture's configuration plus raw JSON keys, through `serde` again
        /// because those fields have no setter.
        fn config_with_extra(&self, extra: &str) -> Config {
            let json = format!(
                r#"{{"themes_directory":{},"customized_themes_directory":{},"image_format":"jpeg","lock_screen_wallpaper_enabled":false,{extra}}}"#,
                serde_json::to_string(&self.themes_directory.to_string_lossy()).unwrap(),
                serde_json::to_string(&self.themes_directory.join("custom").to_string_lossy())
                    .unwrap(),
            );

            let mut config: Config = serde_json::from_str(&json).unwrap();
            config.set_wallpaper_mode(self.config.wallpaper_mode().clone());

            config
        }

        fn engine(
            &self,
        ) -> ThemeEngine<'_, StaticMonitors, RecordingWallpapers, RecordingScheme, FixedPosition>
        {
            ThemeEngine::new(
                &self.config,
                &self.directory,
                self.wallpapers.clone(),
                Rc::clone(&self.monitors),
                self.scheme.clone(),
                FixedPosition(self.position),
                || false,
            )
        }

        fn run(&self) -> DwallResult<()> {
            self.engine()
                .process_theme_cycle_at(&self.position, &summer_noon())
        }

        fn cleanup(&self) {
            let _ = fs::remove_dir_all(&self.directory);
        }
    }

    /// A position in Beijing.
    fn beijing() -> Position {
        Position::new(39.9, 116.4, 50.0).unwrap()
    }

    /// A local time with the offset `+08:00`.
    fn local_time(hour: u8) -> OffsetDateTime {
        OffsetDateTime::new(
            2026,
            time::Month::June,
            21,
            hour,
            0,
            0,
            "+08:00".parse().unwrap(),
        )
        .unwrap()
    }

    /// Midday at the summer solstice: the sun is high above Beijing, so a theme's
    /// daylight frame is the one selected.
    fn summer_noon() -> OffsetDateTime {
        local_time(12)
    }

    /// The same day at midnight, when the sun is well below the horizon.
    fn summer_midnight() -> OffsetDateTime {
        local_time(0)
    }

    // ── monitor_targets / apply_monitor_targets (pure) ──────────────────────

    fn monitors(ids: &[&str]) -> HashMap<String, DisplayMonitor> {
        ids.iter()
            .enumerate()
            .map(|(index, id)| {
                (
                    (*id).to_string(),
                    DisplayMonitor::new_test(
                        (*id).to_string(),
                        format!("Display {}", index + 1),
                        Some(index as u32),
                    ),
                )
            })
            .collect()
    }

    fn config_with(mode: WallpaperMode) -> Config {
        let mut config = Config::default();
        config.set_wallpaper_mode(mode);

        config
    }

    fn individual(pairs: &[(&str, &str)]) -> WallpaperMode {
        WallpaperMode::Fixed {
            monitor_specific_wallpapers: MonitorSpecificWallpapers::Individual(
                pairs
                    .iter()
                    .map(|(monitor, theme)| ((*monitor).to_string(), (*theme).to_string()))
                    .collect(),
            ),
        }
    }

    fn targets(
        config: &Config,
        monitors: &HashMap<String, DisplayMonitor>,
    ) -> Vec<(String, String)> {
        monitor_targets(config.monitor_specific_wallpapers(), monitors)
            .map(|(monitor, theme)| (monitor.to_string(), theme.to_string()))
            .collect()
    }

    #[test]
    fn a_monitor_without_a_configured_theme_is_not_a_target() {
        let config = config_with(individual(&[("MON-A", "Big Sur")]));
        let monitors = monitors(&["MON-A", "MON-B"]);

        assert_eq!(
            targets(&config, &monitors),
            vec![("MON-A".to_string(), "Big Sur".to_string())]
        );
    }

    #[test]
    fn every_monitor_is_a_target_of_the_all_variant() {
        let config = config_with(WallpaperMode::Fixed {
            monitor_specific_wallpapers: MonitorSpecificWallpapers::All("Catalina".to_string()),
        });
        let monitors = monitors(&["MON-A", "MON-B"]);

        let mut targets = targets(&config, &monitors);
        targets.sort();

        assert_eq!(
            targets,
            vec![
                ("MON-A".to_string(), "Catalina".to_string()),
                ("MON-B".to_string(), "Catalina".to_string()),
            ]
        );
    }

    #[test]
    fn a_configuration_without_a_monitor_map_has_no_targets() {
        let config = Config::default();
        let monitors = monitors(&["MON-A"]);

        assert!(targets(&config, &monitors).is_empty());
    }

    #[test]
    fn every_configured_monitor_failure_is_counted() {
        let outcome = apply_monitor_targets(
            [("MON-A", "Broken"), ("MON-B", "Broken")],
            |_, _| {
                Err(crate::error::DwallError::ThemeProcessing(
                    ThemeError::ThemeDirectoryNotFound("Broken".to_string()),
                ))
            },
            &mut Vec::new(),
        );

        assert_eq!(
            outcome,
            MonitorPassOutcome {
                applied: 0,
                failed: 2
            }
        );
        assert!(outcome.every_configured_monitor_failed());
    }

    #[test]
    fn one_successful_monitor_keeps_the_cycle_from_failing() {
        let outcome = apply_monitor_targets(
            [("MON-A", "Broken"), ("MON-B", "Fine")],
            |_, theme| {
                if theme == "Fine" {
                    Ok(())
                } else {
                    Err(crate::error::DwallError::ThemeProcessing(
                        ThemeError::ThemeDirectoryNotFound(theme.to_string()),
                    ))
                }
            },
            &mut Vec::new(),
        );

        assert_eq!(
            outcome,
            MonitorPassOutcome {
                applied: 1,
                failed: 1
            }
        );
        assert!(!outcome.every_configured_monitor_failed());
    }

    #[test]
    fn nothing_to_do_is_not_a_failure() {
        // An empty monitor map, or a configuration that names none, must not fail
        // the cycle: `dwall --once` exits 0 in both cases.
        let empty = apply_monitor_targets([], |_, _| Ok(()), &mut Vec::new());
        assert_eq!(empty, MonitorPassOutcome::default());
        assert!(!empty.every_configured_monitor_failed());

        let applied = apply_monitor_targets([("MON-A", "Big Sur")], |_, _| Ok(()), &mut Vec::new());
        assert_eq!(
            applied,
            MonitorPassOutcome {
                applied: 1,
                failed: 0
            }
        );
        assert!(!applied.every_configured_monitor_failed());
    }

    // ── The cycle, driven through the providers ─────────────────────────────

    #[test]
    fn every_configured_monitor_is_attempted_even_when_one_fails() {
        let fixture = Fixture::new(
            "one_fails",
            &["MON-A", "MON-B"],
            individual(&[("MON-A", "Broken"), ("MON-B", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        )
        .fail_for(&["MON-A"]);

        // MON-A's theme does not exist, so its wallpaper fails; that must not stop
        // MON-B, which is the next target.
        assert!(fixture.run().is_ok(), "one success keeps the cycle alive");
        assert_eq!(fixture.wallpapers.monitors_touched(), vec!["MON-B"]);
    }

    #[test]
    fn a_cycle_where_every_configured_monitor_fails_is_a_failure() {
        let fixture = Fixture::new(
            "all_fail",
            &["MON-A", "MON-B"],
            individual(&[("MON-A", "Missing One"), ("MON-B", "Missing Two")]),
            &[],
        );

        // Before this, a per-monitor failure was only a warning and the cycle always
        // reported success: a broken theme was neither retried with a backoff nor
        // visible as an error.
        let error = fixture.run().expect_err("nothing was applied");

        assert!(
            error.to_string().contains("2"),
            "the error names how many monitors failed: {error}"
        );
    }

    /// The other side of the same rule: a configuration that names no monitor has
    /// nothing to do, which is not a failure — `dwall --once` has to keep exiting 0
    /// on a default configuration.
    #[test]
    fn monitors_without_a_configured_theme_are_skipped_and_do_not_fail_the_cycle() {
        let fixture = Fixture::new(
            "skipped",
            &["MON-A", "MON-B"],
            individual(&[("MON-A", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        );

        assert!(fixture.run().is_ok());
        assert_eq!(
            fixture.wallpapers.monitors_touched(),
            vec!["MON-A"],
            "MON-B has no theme configured and is left alone"
        );
    }

    #[test]
    fn a_missing_image_is_reported_per_monitor() {
        // The theme has one frame declared but no image for it: the failure is
        // attributed to the monitor that asked for it, and the other monitor with a
        // working theme still gets its wallpaper.
        let fixture = Fixture::new(
            "missing_image",
            &["MON-A", "MON-B"],
            individual(&[("MON-A", "No Image"), ("MON-B", "Big Sur")]),
            &[("No Image", &[]), ("Big Sur", &[1, 2])],
        );

        assert!(fixture.run().is_ok());
        assert_eq!(fixture.wallpapers.monitors_touched(), vec!["MON-B"]);
    }

    #[test]
    fn a_custom_theme_uses_its_manifest_image_format() {
        let directory = scratch("manifest_format");
        let themes_directory = directory.join("themes");
        let custom_directory = directory.join("custom");
        let theme_dir = custom_directory.join("My Theme");
        fs::create_dir_all(&theme_dir).unwrap();
        // A custom theme declares its frames and its format in `theme.toml`, and keeps
        // its images under `images/` rather than under the format's name.
        fs::write(
            theme_dir.join("theme.toml"),
            r#"schema = 1

[theme]
id = "my-theme"
name = "My Theme"
author = "tester"
version = 1
created_at = 1700000000
image_format = "png"

[solar]
mode = "native"

[[solar.frames]]
index = 0
altitude = -30.0
azimuth = 0.0

[[solar.frames]]
index = 1
altitude = 30.0
azimuth = 0.0
"#,
        )
        .unwrap();
        fs::create_dir_all(theme_dir.join("images")).unwrap();
        for index in [1, 2] {
            fs::write(
                theme_dir.join("images").join(format!("{index}.png")),
                "image",
            )
            .unwrap();
        }

        let json = format!(
            r#"{{"themes_directory":{},"customized_themes_directory":{},"image_format":"jpeg"}}"#,
            serde_json::to_string(&themes_directory.to_string_lossy()).unwrap(),
            serde_json::to_string(&custom_directory.to_string_lossy()).unwrap(),
        );
        let mut config: Config = serde_json::from_str(&json).unwrap();
        config.set_wallpaper_mode(individual(&[("MON-A", "My Theme")]));

        let wallpapers = RecordingWallpapers::default();
        let engine = ThemeEngine::new(
            &config,
            &themes_directory,
            wallpapers.clone(),
            Rc::new(StaticMonitors {
                monitors: tests::monitors(&["MON-A"]),
            }),
            RecordingScheme::default(),
            FixedPosition(beijing()),
            || false,
        );

        engine
            .process_theme_cycle_at(&beijing(), &summer_noon())
            .unwrap();

        // The configuration says jpeg; the manifest says png, and the manifest wins.
        assert_eq!(wallpapers.images_for("MON-A"), vec!["2.png".to_string()]);

        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn lock_screen_is_skipped_when_no_monitor_succeeded() {
        let fixture = Fixture::new(
            "lock_skipped",
            &["MON-A"],
            individual(&[("MON-A", "Missing")]),
            &[],
        )
        .with_lock_screen();

        assert!(fixture.run().is_err());
        assert!(
            fixture.wallpapers.lock_screen_images().is_empty(),
            "the lock screen must not show a theme the desktop could not apply"
        );

        fixture.cleanup();
    }

    /// The bug this exists for: after a resume the lock screen can be black while the
    /// setting still names the right image, so the setter's comparison would skip it
    /// until the theme's frame changed hours later.
    #[test]
    fn a_resumed_machine_reapplies_the_lock_screen_once() {
        let fixture = Fixture::new(
            "resume_lock_screen",
            &["MON-A"],
            individual(&[("MON-A", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        )
        .with_lock_screen();
        let engine = fixture.engine();
        let now = summer_noon();

        engine
            .process_theme_cycle_at(&fixture.position, &now)
            .unwrap();
        assert_eq!(
            fixture.wallpapers.lock_screen_forces(),
            vec![true],
            "the first cycle after the engine starts forces a set"
        );

        engine.reapply_lock_screen_on_next_cycle();
        engine
            .process_theme_cycle_at(&fixture.position, &now)
            .unwrap();
        assert_eq!(
            fixture.wallpapers.lock_screen_forces(),
            vec![true, true],
            "the resume forces one more set"
        );

        engine
            .process_theme_cycle_at(&fixture.position, &now)
            .unwrap();
        assert_eq!(
            fixture.wallpapers.lock_screen_forces(),
            vec![true, true, false],
            "and only one: the flag is consumed by that cycle"
        );

        fixture.cleanup();
    }

    /// The first cycle after the engine starts has to write the wallpaper even when
    /// Windows still reports the path the theme would choose: a theme replaced in place
    /// keeps its folder and frame filenames, so the path alone does not prove the image
    /// on screen is the current one. Later unchanged cycles trust the comparison again.
    #[test]
    fn the_first_cycle_forces_a_monitor_set_and_later_cycles_do_not() {
        let fixture = Fixture::new(
            "monitor_first_cycle_force",
            &["MON-A"],
            individual(&[("MON-A", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        );
        let engine = fixture.engine();
        let now = summer_noon();

        engine
            .process_theme_cycle_at(&fixture.position, &now)
            .unwrap();
        engine
            .process_theme_cycle_at(&fixture.position, &now)
            .unwrap();

        assert_eq!(
            fixture.wallpapers.images_for("MON-A"),
            vec!["2.jpg", "2.jpg"]
        );
        assert_eq!(
            fixture.wallpapers.monitor_forces("MON-A"),
            vec![true, false],
            "the first set bypasses the path comparison; an unchanged next cycle does not"
        );

        fixture.cleanup();
    }

    /// Replacing a theme under the same name and frame filenames has to re-set the
    /// wallpaper once even though the selected path is unchanged: the cache reloads the
    /// data on its new stamp and the engine sees a new ThemeData.
    #[test]
    fn an_in_place_theme_update_forces_the_same_image_again() {
        let fixture = Fixture::new_with_frames(
            "theme_reload_forces",
            &["MON-A"],
            individual(&[("MON-A", "Big Sur")]),
            &[("Big Sur", &[1])],
            ONE_FRAME,
        )
        .with_lock_screen();
        let engine = fixture.engine();
        let now = summer_noon();

        engine
            .process_theme_cycle_at(&fixture.position, &now)
            .unwrap();
        engine
            .process_theme_cycle_at(&fixture.position, &now)
            .unwrap();

        // Same single frame and image name, different file stamp (the length grew), so the
        // cache drops its copy and returns new data for the same path.
        fs::write(
            fixture.themes_directory.join("Big Sur").join("solar.json"),
            format!("{ONE_FRAME}\n\n"),
        )
        .unwrap();
        engine
            .process_theme_cycle_at(&fixture.position, &now)
            .unwrap();
        engine
            .process_theme_cycle_at(&fixture.position, &now)
            .unwrap();

        assert_eq!(
            fixture.wallpapers.images_for("MON-A"),
            vec!["1.jpg", "1.jpg", "1.jpg", "1.jpg"],
            "the selected image path is unchanged throughout"
        );
        assert_eq!(
            fixture.wallpapers.monitor_forces("MON-A"),
            vec![true, false, true, false],
            "the reload forces one more set, then the comparison is trusted again"
        );
        assert_eq!(
            fixture.wallpapers.lock_screen_forces(),
            vec![true, false, true, false],
            "the lock screen follows the same reload force"
        );

        fixture.cleanup();
    }

    /// A failed set must not be remembered as applied: the next cycle still forces even
    /// though the selected path is unchanged.
    #[test]
    fn a_failed_set_is_not_remembered_and_the_next_cycle_forces_again() {
        let fixture = Fixture::new(
            "failed_set_retries_forced",
            &["MON-A"],
            individual(&[("MON-A", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        )
        .fail_for(&["MON-A"]);
        let engine = fixture.engine();
        let now = summer_noon();

        assert!(
            engine
                .process_theme_cycle_at(&fixture.position, &now)
                .is_err()
        );
        assert!(
            engine
                .process_theme_cycle_at(&fixture.position, &now)
                .is_err()
        );

        assert_eq!(
            fixture.wallpapers.monitor_forces("MON-A"),
            vec![true, true],
            "the failed set was not recorded, so the second cycle still forces"
        );
        fixture.cleanup();
    }

    /// A resume request is kept until a set succeeds: the cycle that fails must not
    /// consume it, or the next cycle would trust the unchanged path while the lock
    /// screen still shows the stale (or black) image.
    #[test]
    fn a_failed_lock_screen_set_keeps_the_resume_request_for_the_next_cycle() {
        let fixture = Fixture::new(
            "resume_lock_retry",
            &["MON-A"],
            individual(&[("MON-A", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        )
        .with_lock_screen();
        let engine = fixture.engine();
        let now = summer_noon();

        // The first cycle applies and remembers the theme.
        engine
            .process_theme_cycle_at(&fixture.position, &now)
            .unwrap();
        assert_eq!(fixture.wallpapers.lock_screen_forces(), vec![true]);

        // A resume arrives, but the set fails (the screen is still black).
        fixture.wallpapers.set_lock_screen_fails(true);
        engine.reapply_lock_screen_on_next_cycle();
        engine
            .process_theme_cycle_at(&fixture.position, &now)
            .unwrap();
        assert_eq!(
            fixture.wallpapers.lock_screen_forces(),
            vec![true],
            "a failed set is not recorded"
        );

        // The next cycle has to retry the forced set even though the theme data is
        // unchanged; once it succeeds the comparison is trusted again.
        fixture.wallpapers.set_lock_screen_fails(false);
        engine
            .process_theme_cycle_at(&fixture.position, &now)
            .unwrap();
        engine
            .process_theme_cycle_at(&fixture.position, &now)
            .unwrap();
        assert_eq!(
            fixture.wallpapers.lock_screen_forces(),
            vec![true, true, false],
            "the resume request survived the failure and forced the retry"
        );

        fixture.cleanup();
    }

    /// Remembered state for a display that was disconnected is dropped, so the map is
    /// bounded by the monitors that are present; a monitor that comes back is a fresh
    /// target and forces a set again.
    #[test]
    fn remembered_monitors_are_pruned_when_a_display_disappears() {
        let fixture = Fixture::new(
            "prune_remembered_monitors",
            &["MON-A", "MON-B"],
            individual(&[("MON-A", "Big Sur"), ("MON-B", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        );
        let engine = fixture.engine();
        let now = summer_noon();
        engine
            .process_theme_cycle_at(&fixture.position, &now)
            .unwrap();
        assert_eq!(engine.applied_monitors.borrow().len(), 2);

        let only_a = MonitorSnapshot::new(HashMap::from([(
            "MON-A".to_string(),
            DisplayMonitor::new_test("MON-A".to_string(), "Display 1".to_string(), Some(0)),
        )]));
        engine.retain_present_monitors(&only_a);

        assert_eq!(
            engine.applied_monitors.borrow().len(),
            1,
            "the disconnected monitor's entry is dropped"
        );
        assert!(engine.applied_monitors.borrow().contains_key("MON-A"));
        fixture.cleanup();
    }

    #[test]
    fn lock_screen_theme_is_deterministic_for_a_multi_monitor_map() {
        // Two monitors with different themes and the lock screen enabled: the lock
        // screen has to pick the same theme every cycle, not whichever one the map
        // happens to yield first.
        for _ in 0..5 {
            // Alpha's two-frame theme selects its daylight frame at noon; Beta's
            // single-frame theme always selects its only frame, so the image name tells
            // which theme reached the lock screen.
            let fixture = Fixture::new_with_theme_frames(
                "lock_deterministic",
                &["MON-A", "MON-B"],
                individual(&[("MON-A", "Alpha"), ("MON-B", "Beta")]),
                &[("Alpha", TWO_FRAMES, &[1, 2]), ("Beta", ONE_FRAME, &[1])],
            )
            .with_lock_screen();

            fixture.run().unwrap();

            assert_eq!(
                fixture.wallpapers.images_for("MON-A"),
                vec!["2.jpg".to_string()],
                "MON-A's theme picks the daylight frame"
            );
            assert_eq!(
                fixture.wallpapers.images_for("MON-B"),
                vec!["1.jpg".to_string()],
                "MON-B's theme picks a different image, so the two are distinguishable"
            );

            let applied = fixture.wallpapers.lock_screen_images();
            assert_eq!(applied.len(), 1, "the lock screen is set once per cycle");
            assert_eq!(
                applied[0], "2.jpg",
                "the lock screen shows the first monitor's theme, not whichever one the map yields"
            );

            fixture.cleanup();
        }
    }

    #[test]
    fn a_failing_lock_screen_does_not_fail_the_cycle() {
        let mut fixture = Fixture::new(
            "lock_fails",
            &["MON-A"],
            individual(&[("MON-A", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        )
        .with_lock_screen();
        fixture.wallpapers = RecordingWallpapers::failing_lock_screen();

        // The desktop wallpaper worked; a lock screen failure is a warning, not a
        // failed cycle.
        assert!(fixture.run().is_ok());

        fixture.cleanup();
    }

    /// The light/dark switch follows the sun and must not depend on a theme being
    /// applicable: the wallpaper can be broken while the scheme still works.
    #[test]
    fn the_color_scheme_is_updated_even_when_every_monitor_fails() {
        let fixture = Fixture::new(
            "scheme_survives",
            &["MON-A"],
            individual(&[("MON-A", "Missing")]),
            &[],
        );

        assert!(fixture.run().is_err());
        assert_eq!(
            fixture.scheme.applied().len(),
            1,
            "the scheme update runs before the cycle is failed"
        );

        fixture.cleanup();
    }

    #[test]
    fn battery_forces_dark_when_the_option_is_on() {
        let mut fixture = Fixture::new(
            "battery_dark",
            &["MON-A"],
            individual(&[("MON-A", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        );
        fixture.config = fixture.config_with_extra(r#""dark_on_battery":true"#);

        let engine = ThemeEngine::new(
            &fixture.config,
            &fixture.directory,
            fixture.wallpapers.clone(),
            Rc::clone(&fixture.monitors),
            fixture.scheme.clone(),
            FixedPosition(fixture.position),
            || true,
        );

        engine
            .process_theme_cycle_at(&fixture.position, &summer_noon())
            .unwrap();

        assert_eq!(fixture.scheme.applied(), vec![ColorScheme::Dark]);
        fixture.cleanup();
    }

    #[test]
    fn battery_wallpaper_skips_solar_and_applies_the_image() {
        let mut fixture = Fixture::new(
            "battery_wallpaper",
            &["MON-A"],
            individual(&[("MON-A", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        );
        let image = fixture.directory.join("battery.jpg");
        fs::write(&image, "image").unwrap();
        let extra = format!(
            r#""battery_wallpaper":{}"#,
            serde_json::to_string(&image.to_string_lossy()).unwrap()
        );
        fixture.config = fixture.config_with_extra(&extra);

        // A denied location would fail the normal solar path; the battery cycle
        // must not ask for a position at all.
        let engine = ThemeEngine::new(
            &fixture.config,
            &fixture.directory,
            fixture.wallpapers.clone(),
            Rc::clone(&fixture.monitors),
            fixture.scheme.clone(),
            DeniedPosition,
            || true,
        );

        engine.run_once().unwrap();
        engine.run_once().unwrap();

        assert_eq!(
            fixture.wallpapers.images_for("MON-A"),
            vec!["battery.jpg".to_string(), "battery.jpg".to_string()]
        );
        assert_eq!(
            fixture.wallpapers.monitor_forces("MON-A"),
            vec![true, false],
            "the first battery application forces a set; the unchanged next one does not"
        );
        fixture.cleanup();
    }

    /// A configured battery wallpaper that has been deleted is a condition to report,
    /// not a reason to stop: the solar wallpapers come back instead.
    #[test]
    fn a_missing_battery_wallpaper_falls_back_to_the_solar_wallpapers() {
        let fixture = Fixture::new(
            "battery_missing",
            &["MON-A"],
            individual(&[("MON-A", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        );

        let missing = fixture.directory.join("gone.jpg");
        let extra = format!(
            r#""battery_wallpaper":{}"#,
            serde_json::to_string(&missing.to_string_lossy()).unwrap()
        );
        let config = fixture.config_with_extra(&extra);
        let engine = ThemeEngine::new(
            &config,
            &fixture.directory,
            fixture.wallpapers.clone(),
            Rc::clone(&fixture.monitors),
            fixture.scheme.clone(),
            FixedPosition(fixture.position),
            || true,
        );

        engine.run_once().unwrap();

        let applied = fixture.wallpapers.images_for("MON-A");
        assert_eq!(
            applied.len(),
            1,
            "the missing battery wallpaper must fall back to the solar cycle"
        );
        assert!(
            applied[0].ends_with(".jpg") && applied[0] != "gone.jpg",
            "the applied image has to be the solar frame, not the missing battery file: {applied:?}"
        );

        fixture.cleanup();
    }

    /// The lock screen is part of the same reported set as the monitors: with the
    /// backend no longer logging, a lock-screen failure that is not folded in would be
    /// invisible.
    #[test]
    fn a_failing_lock_screen_is_reported_with_the_monitor_failures() {
        let mut fixture = Fixture::new(
            "lock_screen_failure",
            &["MON-A"],
            individual(&[("MON-A", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        )
        .with_lock_screen();
        fixture.wallpapers = RecordingWallpapers::failing_lock_screen();

        let engine = fixture.engine();
        engine
            .process_theme_cycle_at(&fixture.position, &summer_noon())
            .unwrap();

        let signature = engine
            .reported_failure_signature()
            .expect("a failing lock screen has to be reported");
        assert!(
            signature.contains("lock screen"),
            "the lock-screen failure has to join the monitor set: {signature}"
        );
        assert!(
            signature.contains("Failed to apply wallpaper"),
            "the report has to wrap the failed set with the image: {signature}"
        );

        fixture.cleanup();
    }

    /// A failed monitor apply names the image it could not set: the backend no longer
    /// logs, and the theme id alone does not say which frame failed.
    #[test]
    fn a_failed_monitor_apply_names_the_image() {
        let fixture = Fixture::new(
            "failed_image_path",
            &["MON-A"],
            individual(&[("MON-A", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        )
        .fail_for(&["MON-A"]);

        let engine = fixture.engine();
        // Every configured monitor failed, so the cycle reports the error after the
        // failure set has been recorded.
        let _ = engine.process_theme_cycle_at(&fixture.position, &summer_noon());

        let signature = engine
            .reported_failure_signature()
            .expect("the failing monitor has to be reported");
        assert!(
            signature.contains("Failed to apply wallpaper"),
            "the failed image has to be named: {signature}"
        );

        fixture.cleanup();
    }

    /// A battery wallpaper that fails on one monitor while the other applies is a
    /// partial failure: it has to be reported (the backend no longer logs it) and the
    /// cycle still succeeds, so the daemon keeps its normal cadence.
    #[test]
    fn a_partially_failing_battery_wallpaper_is_reported_but_does_not_fail_the_cycle() {
        let fixture = Fixture::new(
            "battery_partial",
            &["MON-A", "MON-B"],
            individual(&[("MON-A", "Big Sur"), ("MON-B", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        )
        .fail_for(&["MON-A"]);

        let image = fixture.directory.join("battery.jpg");
        fs::write(&image, "image").unwrap();
        let extra = format!(
            r#""battery_wallpaper":{}"#,
            serde_json::to_string(&image.to_string_lossy()).unwrap()
        );
        let config = fixture.config_with_extra(&extra);
        let engine = ThemeEngine::new(
            &config,
            &fixture.directory,
            fixture.wallpapers.clone(),
            Rc::clone(&fixture.monitors),
            fixture.scheme.clone(),
            FixedPosition(fixture.position),
            || true,
        );

        engine
            .run_once()
            .expect("one failing monitor must not fail the cycle");

        let signature = engine
            .reported_failure_signature()
            .expect("the failing monitor has to be reported");
        assert!(signature.contains("MON-A"), "{signature}");
        assert!(
            signature.contains("battery.jpg"),
            "the report has to name the battery wallpaper: {signature}"
        );
        assert_eq!(
            fixture.wallpapers.images_for("MON-B"),
            vec!["battery.jpg".to_string()],
            "the healthy monitor still received the battery wallpaper"
        );

        fixture.cleanup();
    }

    /// A battery cycle whose lock screen fails must not fail the cycle either: the
    /// outcome rule is monitor-only, as it is on the solar path.
    #[test]
    fn a_failing_battery_lock_screen_does_not_fail_the_cycle() {
        let mut fixture = Fixture::new(
            "battery_lock_screen",
            &["MON-A"],
            individual(&[("MON-A", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        )
        .with_lock_screen();
        fixture.wallpapers = RecordingWallpapers::failing_lock_screen();

        let image = fixture.directory.join("battery.jpg");
        fs::write(&image, "image").unwrap();
        let json = format!(
            r#"{{"themes_directory":{},"customized_themes_directory":{},"image_format":"jpeg","lock_screen_wallpaper_enabled":true,"battery_wallpaper":{}}}"#,
            serde_json::to_string(&fixture.themes_directory.to_string_lossy()).unwrap(),
            serde_json::to_string(&fixture.themes_directory.join("custom").to_string_lossy())
                .unwrap(),
            serde_json::to_string(&image.to_string_lossy()).unwrap(),
        );
        let mut config: Config = serde_json::from_str(&json).unwrap();
        config.set_wallpaper_mode(fixture.config.wallpaper_mode().clone());

        let engine = ThemeEngine::new(
            &config,
            &fixture.directory,
            fixture.wallpapers.clone(),
            Rc::clone(&fixture.monitors),
            fixture.scheme.clone(),
            FixedPosition(fixture.position),
            || true,
        );

        engine
            .run_once()
            .expect("a failing battery lock screen must not fail the cycle");

        let signature = engine
            .reported_failure_signature()
            .expect("the failing lock screen has to be reported");
        assert!(signature.contains("lock screen"), "{signature}");

        fixture.cleanup();
    }

    /// A missing battery wallpaper is its own reported condition: the solar cycle that
    /// runs afterwards must not clear it, which is why the two reporters are separate.
    #[test]
    fn a_missing_battery_wallpaper_is_reported_on_its_own() {
        let fixture = Fixture::new(
            "battery_missing_report",
            &["MON-A"],
            individual(&[("MON-A", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        );
        let missing = fixture.directory.join("gone.jpg");
        let extra = format!(
            r#""battery_wallpaper":{}"#,
            serde_json::to_string(&missing.to_string_lossy()).unwrap()
        );
        let config = fixture.config_with_extra(&extra);
        let engine = ThemeEngine::new(
            &config,
            &fixture.directory,
            fixture.wallpapers.clone(),
            Rc::clone(&fixture.monitors),
            fixture.scheme.clone(),
            FixedPosition(fixture.position),
            || true,
        );

        engine.run_once().unwrap();

        let signature = engine
            .reported_battery_signature()
            .expect("a missing battery wallpaper has to be reported");
        assert!(signature.contains("battery wallpaper"), "{signature}");
        assert!(
            signature.contains("gone.jpg"),
            "the report has to name the file: {signature}"
        );
        assert!(
            engine.reported_failure_signature().is_none(),
            "the solar fallback succeeded, so the monitor set reports nothing"
        );

        fixture.cleanup();
    }

    #[test]
    fn battery_polling_caps_only_while_auto_detection_is_on() {
        let mut fixture = Fixture::new(
            "battery_poll",
            &["MON-A"],
            individual(&[("MON-A", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        );

        fixture.config =
            fixture.config_with_extra(r#""dark_on_battery":true,"auto_detect_color_scheme":true"#);
        {
            let engine = fixture.engine();
            assert!(
                engine.next_wait() <= Duration::from_secs(60),
                "the charger reconnect must be noticed within a minute"
            );
        }

        fixture.config =
            fixture.config_with_extra(r#""dark_on_battery":true,"auto_detect_color_scheme":false"#);
        {
            let engine = fixture.engine();
            assert_eq!(
                engine.next_wait(),
                Duration::from_secs(fixture.config.interval().into()),
                "the option is inert while automatic switching is off"
            );
        }

        fixture.cleanup();
    }

    #[test]
    fn the_image_format_comes_from_the_configuration_for_a_legacy_theme() {
        let fixture = Fixture::new(
            "legacy_format",
            &["MON-A"],
            individual(&[("MON-A", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        );

        assert!(fixture.run().is_ok());
        assert_eq!(
            fixture.wallpapers.images_for("MON-A"),
            vec!["2.jpg".to_string()],
            "midday selects the second frame, named 1-based"
        );

        fixture.cleanup();
    }

    #[test]
    fn the_frame_follows_the_sun_at_the_given_time() {
        let fixture = Fixture::new(
            "frames",
            &["MON-A"],
            individual(&[("MON-A", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        );
        let engine = fixture.engine();

        engine
            .process_theme_cycle_at(&fixture.position, &summer_noon())
            .unwrap();
        engine
            .process_theme_cycle_at(&fixture.position, &summer_midnight())
            .unwrap();

        // `TWO_FRAMES` declares altitude -30 then +30, and the files are 1-based:
        // the high sun picks the second frame, the night picks the first.
        assert_eq!(
            fixture.wallpapers.images_for("MON-A"),
            vec!["2.jpg".to_string(), "1.jpg".to_string()]
        );

        fixture.cleanup();
    }

    #[test]
    fn the_all_variant_applies_one_theme_to_every_monitor() {
        let fixture = Fixture::new(
            "all_variant",
            &["MON-A", "MON-B"],
            WallpaperMode::Fixed {
                monitor_specific_wallpapers: MonitorSpecificWallpapers::All("Big Sur".to_string()),
            },
            &[("Big Sur", &[1, 2])],
        );

        assert!(fixture.run().is_ok());
        assert_eq!(
            fixture.wallpapers.monitors_touched(),
            vec!["MON-A", "MON-B"]
        );

        fixture.cleanup();
    }

    // ── Auto location unavailable ───────────────────────────────────────────

    /// The daemon decides to stop based on the error the *engine* returns, so the whole
    /// chain has to classify: the concrete provider, the caching wrapper that resolves
    /// manual versus automatic coordinates, and the cycle.
    #[test]
    fn a_denied_location_reaches_the_caller_as_a_location_failure() {
        let fixture = Fixture::new(
            "denied_location",
            &["MON-A"],
            individual(&[("MON-A", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        );

        // Always fresh, so the thread-local position cache cannot answer instead.
        let source = crate::config::PositionSource::Automatic { cache_minutes: 0 };
        let engine = ThemeEngine::new(
            &fixture.config,
            &fixture.directory,
            fixture.wallpapers.clone(),
            Rc::clone(&fixture.monitors),
            fixture.scheme.clone(),
            crate::solar::GeographicPositionProvider::new(&source, DeniedPosition),
            || false,
        );

        let error = engine.run_once().unwrap_err();

        assert!(
            error.location_unavailable(),
            "the daemon stops on this error, so it has to be classified: {error}"
        );

        fixture.cleanup();
    }

    // ── schedule (solar events) ─────────────────────────────────────────────
    //
    // The schedule exists so a frame or light/dark change is applied at the instant it
    // happens instead of up to one interval later. What has to hold is that it finds
    // the *first* change of exactly the state the cycle produces, so these compare it
    // against a second-by-second scan of the same function rather than against
    // hand-picked times.

    /// The first second at which the daemon's output differs from what it is at `now`.
    fn first_change_second_by_second(
        engine: &ThemeEngine<
            '_,
            StaticMonitors,
            RecordingWallpapers,
            RecordingScheme,
            FixedPosition,
        >,
        position: &Position,
        now: &OffsetDateTime,
        horizon: Duration,
    ) -> Option<u64> {
        let targets = engine.resolve_probe_targets()?;
        let initial = engine.output_at(position, now, &targets);

        for second in 1..=horizon.as_secs() {
            let at = now.add_seconds(second).unwrap();

            if engine.output_at(position, &at, &targets) != initial {
                return Some(second);
            }
        }

        None
    }

    #[test]
    fn the_schedule_finds_the_first_change_a_second_by_second_scan_finds() {
        let fixture = Fixture::new(
            "schedule_matches",
            &["MON-A"],
            individual(&[("MON-A", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        );
        let engine = fixture.engine();

        // Twelve hours from midday: the sun crosses this theme's frame boundary at
        // sunset, well beyond six hours, and the sunrise/sunset threshold shortly after.
        let horizon = Duration::from_secs(12 * 3600);
        let now = summer_noon();

        engine
            .process_theme_cycle_at(&fixture.position, &now)
            .unwrap();

        let scheduled = engine.next_event_within(&now, horizon);
        let scanned = first_change_second_by_second(&engine, &fixture.position, &now, horizon);

        assert_eq!(
            scheduled,
            scanned.map(Duration::from_secs),
            "the schedule has to agree with a second-by-second scan of the same state"
        );
        assert!(scheduled.is_some(), "something changes within twelve hours");

        fixture.cleanup();
    }

    /// A one-frame theme has no frame boundary to wake for; the schedule must still
    /// find the sunrise crossing that changes the scheme. At Beijing on the equinox
    /// the standard sunrise is 06:18:36 local time, so from 05:30 the wait is
    /// 48 min 36 s (2916 s).
    #[test]
    fn the_schedule_finds_the_sunrise_threshold_crossing() {
        let fixture = Fixture::new_with_frames(
            "schedule_sunrise",
            &["MON-A"],
            individual(&[("MON-A", "Single")]),
            &[("Single", &[1])],
            ONE_FRAME,
        );
        let engine = fixture.engine();
        let now = OffsetDateTime::new(
            2026,
            time::Month::March,
            20,
            5,
            30,
            0,
            "+08:00".parse().unwrap(),
        )
        .unwrap();
        let horizon = Duration::from_secs(3 * 3600);

        engine
            .process_theme_cycle_at(&fixture.position, &now)
            .unwrap();

        let scheduled = engine.next_event_within(&now, horizon);
        let scanned = first_change_second_by_second(&engine, &fixture.position, &now, horizon);

        assert_eq!(scheduled, scanned.map(Duration::from_secs));
        assert_eq!(
            scheduled,
            Some(Duration::from_secs(2_916)),
            "the sunrise crossing is 06:18:36 +08:00, 48 min 36 s after now"
        );

        fixture.cleanup();
    }

    /// The probe visits an instant every 30 seconds of the horizon, and resolving a
    /// theme means canonicalizing a directory and stat-ing the manifest: inside the
    /// search that was a few thousand filesystem round trips for an answer that cannot
    /// change between two instants. One resolution per monitor is the contract.
    /// The light/dark switch is part of the schedule even when no monitor is configured
    /// for a wallpaper — a fresh install, or the moment before a theme is applied. An
    /// empty target list used to answer "nothing to schedule", so the switch waited for
    /// the configured interval, up to an hour.
    #[test]
    fn the_scheme_is_scheduled_without_any_wallpaper() {
        let fixture = Fixture::new("schedule_no_wallpaper", &["MON-A"], individual(&[]), &[]);
        let engine = fixture.engine();
        let now = summer_noon();

        engine
            .process_theme_cycle_at(&fixture.position, &now)
            .unwrap();

        assert!(
            engine
                .next_event_within(&now, Duration::from_secs(12 * 3600))
                .is_some(),
            "the light/dark switch is still due within twelve hours"
        );

        fixture.cleanup();
    }

    /// A monitor whose theme directory was removed must not take the schedule down
    /// with it: the readable monitor still has frame changes worth waking for.
    #[test]
    fn one_unreadable_theme_does_not_disable_the_schedule() {
        let fixture = Fixture::new(
            "schedule_broken_target",
            &["MON-A", "MON-B"],
            individual(&[("MON-A", "Big Sur"), ("MON-B", "Gone")]),
            &[("Big Sur", &[1, 2])],
        );
        let engine = fixture.engine();
        let now = summer_noon();

        engine
            .process_theme_cycle_at(&fixture.position, &now)
            .unwrap();

        assert!(
            engine
                .next_event_within(&now, Duration::from_secs(12 * 3600))
                .is_some(),
            "the readable monitor's frame changes must still be scheduled"
        );

        fixture.cleanup();
    }

    #[test]
    fn the_schedule_resolves_each_theme_once_per_probe() {
        let fixture = Fixture::new(
            "schedule_resolves_once",
            &["MON-A", "MON-B"],
            individual(&[("MON-A", "Big Sur"), ("MON-B", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        );
        let engine = fixture.engine();
        let now = summer_noon();

        engine
            .process_theme_cycle_at(&fixture.position, &now)
            .unwrap();

        let before = crate::theme::loads::read();
        let _ = engine.next_event_within(&now, Duration::from_secs(24 * 3600));
        let loads = crate::theme::loads::read() - before;

        assert_eq!(
            loads, 2,
            "one load per configured monitor, not one per probe instant"
        );

        fixture.cleanup();
    }
    #[test]
    fn the_schedule_agrees_with_the_scan_from_midnight_too() {
        let fixture = Fixture::new(
            "schedule_midnight",
            &["MON-A"],
            individual(&[("MON-A", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        );
        let engine = fixture.engine();

        let horizon = Duration::from_secs(6 * 3600);
        let now = summer_midnight();

        engine
            .process_theme_cycle_at(&fixture.position, &now)
            .unwrap();

        assert_eq!(
            engine.next_event_within(&now, horizon),
            first_change_second_by_second(&engine, &fixture.position, &now, horizon)
                .map(Duration::from_secs)
        );

        fixture.cleanup();
    }

    #[test]
    fn a_single_frame_theme_without_the_color_switch_schedules_nothing() {
        let fixture = Fixture::new_with_frames(
            "schedule_one_frame",
            &["MON-A"],
            individual(&[("MON-A", "Single")]),
            &[("Single", &[1])],
            ONE_FRAME,
        )
        .without_color_scheme();
        let engine = fixture.engine();
        let now = summer_noon();

        engine
            .process_theme_cycle_at(&fixture.position, &now)
            .unwrap();

        assert_eq!(
            engine.next_event_within(&now, Duration::from_secs(24 * 3600)),
            None,
            "one frame and no light/dark switch means nothing ever changes"
        );

        fixture.cleanup();
    }

    #[test]
    fn a_theme_that_disappeared_schedules_nothing() {
        let fixture = Fixture::new(
            "schedule_missing_theme",
            &["MON-A"],
            individual(&[("MON-A", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        );
        let engine = fixture.engine();
        let now = summer_noon();

        engine
            .process_theme_cycle_at(&fixture.position, &now)
            .unwrap();

        std::fs::remove_dir_all(fixture.themes_directory.join("Big Sur")).unwrap();

        assert_eq!(
            engine.next_event_within(&now, Duration::from_secs(3600)),
            None,
            "an unreadable theme is not a reason to wake early"
        );

        fixture.cleanup();
    }

    /// The interval stays the ceiling: with the default fifteen seconds and the next
    /// change hours away, the loop waits its interval.
    #[test]
    fn the_wait_is_the_interval_when_no_change_is_due_sooner() {
        let fixture = Fixture::new(
            "schedule_capped",
            &["MON-A"],
            individual(&[("MON-A", "Big Sur")]),
            &[("Big Sur", &[1, 2])],
        );
        let engine = fixture.engine();

        engine
            .process_theme_cycle_at(&fixture.position, &summer_noon())
            .unwrap();

        assert_eq!(engine.next_wait(), Duration::from_secs(15));

        fixture.cleanup();
    }

    // ── scheduled_wait (pure) ───────────────────────────────────────────────

    #[test]
    fn a_closer_change_shortens_the_wait() {
        assert_eq!(
            scheduled_wait(Duration::from_secs(600), Some(Duration::from_secs(300))),
            Duration::from_secs(300)
        );
    }

    #[test]
    fn a_change_beyond_the_interval_cannot_extend_the_wait() {
        assert_eq!(
            scheduled_wait(Duration::from_secs(60), Some(Duration::from_secs(600))),
            Duration::from_secs(60)
        );
    }

    #[test]
    fn a_change_that_is_already_due_does_not_produce_a_zero_wait() {
        assert_eq!(
            scheduled_wait(Duration::from_secs(600), Some(Duration::ZERO)),
            crate::schedule::MIN_WAIT
        );
    }

    /// A sub-second event is raised to the one-second floor rather than being
    /// truncated towards zero.
    #[test]
    fn a_sub_second_change_is_clamped_up_to_the_minimum_wait() {
        assert_eq!(
            scheduled_wait(Duration::from_secs(600), Some(Duration::from_millis(250))),
            crate::schedule::MIN_WAIT
        );
    }

    #[test]
    fn no_scheduled_change_means_the_plain_interval() {
        assert_eq!(
            scheduled_wait(Duration::from_secs(600), None),
            Duration::from_secs(600)
        );
    }

    /// The frame boundary of this theme lies on the sun's own path, a bit over an hour
    /// after local noon — inside the longest interval the configuration allows, so this
    /// is the case the schedule exists for.
    ///
    /// The frames are derived from the sun rather than written down because a theme's
    /// frames have to sit where the sun actually goes: Beijing's summer noon sun is at
    /// 167° of azimuth and swings past 213° within the hour, so two frames that differ
    /// only in altitude are compared mostly by that azimuth gap.
    #[test]
    fn an_event_inside_a_short_horizon_is_reported() {
        let horizon = Duration::from_secs(90 * 60);
        let now = summer_noon();
        let position = beijing();

        let at = |seconds: u64| {
            let instant = now.add_seconds(seconds).unwrap();
            let solar = SolarPosition::new(&position, &instant.assume_utc());

            (solar.altitude(), solar.azimuth())
        };
        let (first, second) = (at(0), at(horizon.as_secs()));
        let frames = format!(
            r#"[{{"index": 0, "altitude": {:.2}, "azimuth": {:.2}}}, {{"index": 1, "altitude": {:.2}, "azimuth": {:.2}}}]"#,
            first.0, first.1, second.0, second.1
        );

        let fixture = Fixture::new_with_frames(
            "schedule_inside",
            &["MON-A"],
            individual(&[("MON-A", "Midday")]),
            &[("Midday", &[1, 2])],
            &frames,
        )
        .without_color_scheme();
        let engine = fixture.engine();

        engine
            .process_theme_cycle_at(&fixture.position, &now)
            .unwrap();

        let scheduled = engine.next_event_within(&now, horizon);

        assert_eq!(
            scheduled,
            first_change_second_by_second(&engine, &fixture.position, &now, horizon)
                .map(Duration::from_secs),
            "the schedule has to agree with the scan inside a short horizon too"
        );
        assert!(
            scheduled.is_some_and(|event| event < horizon),
            "the sun crosses this theme's frame boundary within ninety minutes of noon"
        );

        fixture.cleanup();
    }

    // ── FailureReporter ─────────────────────────────────────────────────────

    fn target_failure(target: &str, error: &str) -> WallpaperFailure {
        WallpaperFailure::for_target(target, &error)
    }

    /// A clean cycle has to make the same failure reportable again, otherwise a theme
    /// that broke, was repaired and broke the same way would stay silent after the
    /// first warning.
    #[test]
    fn an_empty_failure_set_clears_the_signature() {
        let reporter = FailureReporter::default();
        let failure = || target_failure("lock screen", "access denied");

        assert_eq!(
            reporter.decision(&[failure()]),
            Some(FailureDecision::Report)
        );
        assert_eq!(reporter.decision(&[]), None);
        assert_eq!(
            reporter.decision(&[failure()]),
            Some(FailureDecision::Report),
            "after a clean cycle the same failure is news again"
        );
    }

    /// The same set is reported once and then demoted; a changed set — a different
    /// error, or another target joining — is reported at WARN again.
    #[test]
    fn a_repeated_failure_set_is_demoted_and_a_changed_one_is_not() {
        let reporter = FailureReporter::default();
        let one = || [target_failure("MON-A", "missing frame")];
        let too = || {
            [
                target_failure("MON-A", "missing frame"),
                target_failure("lock screen", "access denied"),
            ]
        };

        assert_eq!(reporter.decision(&one()), Some(FailureDecision::Report));
        assert_eq!(reporter.decision(&one()), Some(FailureDecision::Repeat));
        assert_eq!(
            reporter.decision(&too()),
            Some(FailureDecision::Report),
            "a target joining the failing set makes it a new set"
        );
        assert_eq!(reporter.decision(&too()), Some(FailureDecision::Repeat));
        assert_eq!(
            reporter.decision(&one()),
            Some(FailureDecision::Report),
            "a target leaving the failing set also makes it a new set"
        );
    }

    /// Two targets failing in the same cycle are one set. The order the caller happens
    /// to collect them in is not information: a snapshot that enumerates the same
    /// targets differently must not turn the same failure into "news" and re-warn.
    #[test]
    fn the_signature_is_order_insensitive() {
        let reporter = FailureReporter::default();
        let mut swapped = [
            target_failure("MON-A", "missing frame"),
            target_failure("MON-B", "missing frame"),
        ];

        assert_eq!(reporter.decision(&swapped), Some(FailureDecision::Report));

        swapped.swap(0, 1);
        assert_eq!(
            reporter.decision(&swapped),
            Some(FailureDecision::Repeat),
            "reordering the same failure set is not a new failure"
        );
        assert_eq!(reporter.decision(&swapped), Some(FailureDecision::Repeat));
    }
}
