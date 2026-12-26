//! Automatic light/dark color scheme switching based on solar position.

use std::cell::Cell;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use time::{Date, Offset, OffsetDateTime, UtcDateTime};

use crate::color_scheme_pause::{self, ColorSchemePause, PauseCause};
use crate::config::Config;
use crate::error::DwallResult;
use crate::solar::{Position, SolarPosition};
use crate::utils::get_cache;

// ── Color scheme ────────────────────────────────────────────────────────────

/// Trait for managing system color scheme
///
/// Implemented by the platform backend (Windows registry + broadcast).
pub trait ColorSchemeProvider {
    /// Retrieves the current system color scheme
    fn get_current_scheme(&self) -> DwallResult<ColorScheme>;

    /// Sets the system color scheme
    fn set_color_scheme(&self, scheme: ColorScheme) -> DwallResult<()>;
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(export))]
#[derive(Debug, PartialEq, Deserialize, Copy, Clone)]
#[serde(rename_all = "UPPERCASE")]
pub enum ColorScheme {
    Light,
    Dark,
}

impl ColorScheme {
    #[inline]
    const fn as_u32(&self) -> u32 {
        match self {
            ColorScheme::Light => 1,
            ColorScheme::Dark => 0,
        }
    }

    #[inline]
    pub(crate) const fn to_le_bytes(self) -> [u8; 4] {
        self.as_u32().to_le_bytes()
    }
}

impl fmt::Display for ColorScheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ColorScheme::Light => write!(f, "Light"),
            ColorScheme::Dark => write!(f, "Dark"),
        }
    }
}

// ── Astronomical constants ──────────────────────────────────────────────────

/// Civil twilight threshold (degrees). When the center of the sun is 6° below
/// the horizon the scattered light has largely disappeared; this is the
/// baseline used by macOS/GNOME for automatic switching.
const CIVIL_TWILIGHT_DEG: f64 = -6.0;

/// Hysteresis half-bandwidth (degrees): the switching line is
/// `base_threshold ± HYSTERESIS_BAND`, giving a 1° dead zone (~10 min of sun
/// travel around sunrise/sunset).
const HYSTERESIS_BAND: f64 = 0.5;

/// White-night amplitude trigger threshold (degrees).
const WHITE_NIGHT_AMPLITUDE_MARGIN: f64 = 4.0;

/// Polar-night clock fallback: waking hours start hour (local, inclusive)
const WAKING_HOUR_START: u8 = 7;

/// Polar-night clock fallback: waking hours end hour (local, exclusive)
const WAKING_HOUR_END: u8 = 18;

/// Arctic / Antarctic Circle latitude (degrees)
const ARCTIC_CIRCLE_LAT: f64 = 66.5;

/// High-latitude boundary (degrees)
const HIGH_LAT_BOUNDARY: f64 = 45.0;

/// Tropic latitude (degrees)
const TROPIC_LAT: f64 = 23.5;

/// Polar base threshold (degrees): adjusted deeper from this value
const POLAR_BASE_THRESHOLD: f64 = -8.0;

/// Maximum deepening inside polar circles (degrees)
const POLAR_MAX_ADJUSTMENT: f64 = 4.0;

/// Maximum deepening at high latitudes (degrees)
const HIGH_LAT_MAX_ADJUSTMENT: f64 = 3.0;

/// Maximum shallowing in the tropics (degrees)
const TROPICAL_MAX_ADJUSTMENT: f64 = 1.5;

/// Lower clamp for the threshold (degrees)
const THRESHOLD_MIN: f64 = -12.0;

/// Upper clamp for the threshold (degrees)
const THRESHOLD_MAX: f64 = -4.5;

// ── Dynamic threshold ───────────────────────────────────────────────────────

/// Dynamic switching threshold based on geographic location.
///
/// Twilight duration varies significantly across latitudes:
/// - **Tropics** (< 23.5°): the sun crosses the horizon nearly vertically,
///   twilight is very short. The threshold is raised toward -4.5°.
/// - **Mid-latitudes** (23.5°–45°): standard civil twilight threshold of -6°.
/// - **High latitudes** (45°–66.5°): the sun crosses at a shallow angle; the
///   threshold is deepened toward -9°.
/// - **Inside the polar circles** (> 66.5°): deepest threshold (-8° to -12°).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ThresholdConfig {
    pub(crate) base_threshold: f64,
    pub(crate) hysteresis_band: f64,
}

impl ThresholdConfig {
    /// Automatically compute the threshold based on geographic location
    pub fn from_position(position: &Position) -> Self {
        Self {
            base_threshold: Self::calculate_threshold(position),
            hysteresis_band: HYSTERESIS_BAND,
        }
    }

    /// Use the default civil twilight threshold (suitable when location is unknown)
    pub fn default_civil() -> Self {
        Self {
            base_threshold: CIVIL_TWILIGHT_DEG,
            hysteresis_band: HYSTERESIS_BAND,
        }
    }

    /// Compute the base threshold by latitude zone.
    ///
    /// Uses `cos(lat)` as the latitude factor: 1.0 at the equator, 0.0 at the
    /// poles, which reflects how the sun's path angle relative to the horizon
    /// varies with latitude.
    fn calculate_threshold(position: &Position) -> f64 {
        let abs_lat = position.latitude().abs();
        let lat_rad = abs_lat.to_radians();
        let latitude_factor = lat_rad.cos();

        let threshold = if abs_lat > ARCTIC_CIRCLE_LAT {
            let extreme_factor = (abs_lat - ARCTIC_CIRCLE_LAT) / TROPIC_LAT;
            POLAR_BASE_THRESHOLD - extreme_factor * POLAR_MAX_ADJUSTMENT
        } else if abs_lat > HIGH_LAT_BOUNDARY {
            let adjustment = (1.0 - latitude_factor) * HIGH_LAT_MAX_ADJUSTMENT;
            CIVIL_TWILIGHT_DEG - adjustment
        } else if abs_lat < TROPIC_LAT {
            let tropical_factor = (TROPIC_LAT - abs_lat) / TROPIC_LAT;
            CIVIL_TWILIGHT_DEG + tropical_factor * TROPICAL_MAX_ADJUSTMENT
        } else {
            CIVIL_TWILIGHT_DEG
        };

        threshold.clamp(THRESHOLD_MIN, THRESHOLD_MAX)
    }

    /// Lower altitude bound for switching to Light
    #[inline]
    pub(crate) fn light_switch_point(&self) -> f64 {
        self.base_threshold + self.hysteresis_band
    }

    /// Upper altitude bound for switching to Dark
    #[inline]
    pub(crate) fn dark_switch_point(&self) -> f64 {
        self.base_threshold - self.hysteresis_band
    }
}

// ── Extreme daylight state ──────────────────────────────────────────────────

/// The extreme daylight state for a given day.
///
/// Determined by sampling [`SolarPosition::altitude()`] (which already includes
/// refraction correction) at 24 whole hours of the day. Should be updated once
/// a day and cached.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DaylightState {
    /// Normal day/night cycle, using standard hysteresis logic
    Normal,

    /// Midnight sun: the lowest altitude of the day is still above the base
    /// threshold. Force light mode.
    MidnightSun,

    /// Polar night: the highest altitude of the day is still below the base
    /// threshold. Fall back to local clock waking-hour range judgement.
    PolarNight,

    /// White night: the sun oscillates near the base threshold without fully
    /// crossing the hysteresis dead zone.
    WhiteNight {
        /// Minimum apparent altitude of the day (degrees, including refraction)
        min_altitude: f64,
        /// Maximum apparent altitude of the day (degrees, including refraction)
        max_altitude: f64,
    },
}

impl DaylightState {
    /// Detect the extreme state by sampling solar altitudes at 24 whole hours.
    ///
    /// The 24 samples are taken on the local clock, so the caller passes the offset of
    /// the local time it is asking about (the same offset as `now`). Reading the system
    /// zone here would sample a different clock whenever that offset failed to load,
    /// and a failed query used to be indistinguishable from UTC.
    pub fn detect(
        position: &Position,
        date: Date,
        config: &ThresholdConfig,
        offset: Offset,
    ) -> Self {
        let altitudes: Vec<f64> = (0u8..24)
            .filter_map(|h| {
                date.with_hms_offset(h, 0, 0, offset)
                    .ok()
                    .map(|dt| SolarPosition::new(position, &dt.assume_utc()).altitude())
            })
            .collect();

        if altitudes.is_empty() {
            return DaylightState::Normal;
        }

        let min_alt = altitudes.iter().cloned().fold(f64::INFINITY, f64::min);
        let max_alt = altitudes.iter().cloned().fold(f64::NEG_INFINITY, f64::max);

        if min_alt >= config.base_threshold {
            return DaylightState::MidnightSun;
        }

        if max_alt < config.base_threshold {
            return DaylightState::PolarNight;
        }

        let amplitude = max_alt - min_alt;
        if amplitude < WHITE_NIGHT_AMPLITUDE_MARGIN
            && max_alt < config.base_threshold + WHITE_NIGHT_AMPLITUDE_MARGIN
        {
            return DaylightState::WhiteNight {
                min_altitude: min_alt,
                max_altitude: max_alt,
            };
        }

        DaylightState::Normal
    }
}

// ── Decision engine ─────────────────────────────────────────────────────────

/// Determine the color scheme to apply based on solar altitude and hysteresis.
///
/// Handles three extreme states (midnight sun, polar night, white night) before
/// falling back to a Schmitt-trigger hysteresis in the normal case. This
/// function does not apply any additional refraction correction:
/// `solar_position.altitude()` already includes it.
pub(crate) fn determine_color_scheme_with_hysteresis(
    solar_position: &SolarPosition,
    current_scheme: &ColorScheme,
    config: &ThresholdConfig,
    local_time: &OffsetDateTime,
    daylight_state: &DaylightState,
) -> ColorScheme {
    match daylight_state {
        DaylightState::MidnightSun => return ColorScheme::Light,

        DaylightState::PolarNight => {
            let hour = local_time.hour();
            return if (WAKING_HOUR_START..WAKING_HOUR_END).contains(&hour) {
                ColorScheme::Light
            } else {
                ColorScheme::Dark
            };
        }

        DaylightState::WhiteNight {
            min_altitude,
            max_altitude,
        } => {
            let midpoint = (min_altitude + max_altitude) / 2.0;
            let half_band = WHITE_NIGHT_AMPLITUDE_MARGIN / 2.0;
            let altitude = solar_position.altitude();

            return if altitude >= midpoint + half_band {
                ColorScheme::Light
            } else if altitude < midpoint - half_band {
                ColorScheme::Dark
            } else {
                *current_scheme
            };
        }

        DaylightState::Normal => {}
    }

    // Schmitt trigger hysteresis:
    //   Dark  → Light: altitude must exceed base_threshold + HYSTERESIS_BAND
    //   Light → Dark : altitude must fall below base_threshold - HYSTERESIS_BAND
    let altitude = solar_position.altitude();

    let switch_point = match current_scheme {
        ColorScheme::Dark => config.light_switch_point(),
        ColorScheme::Light => config.dark_switch_point(),
    };

    if altitude > switch_point {
        ColorScheme::Light
    } else {
        ColorScheme::Dark
    }
}

// ── Applier ─────────────────────────────────────────────────────────────────

/// How often a failed pause write is logged at WARN; repeats inside the window are DEBUG.
const PAUSE_WRITE_FAILURE_WARN_INTERVAL_SECONDS: u64 = 5 * 60;

/// Whether a failed pause write at `now` is due for a WARN, given the last one reported.
fn pause_write_failure_is_due(last_report: Option<u64>, now: u64) -> bool {
    last_report
        .is_none_or(|last| now.saturating_sub(last) >= PAUSE_WRITE_FAILURE_WARN_INTERVAL_SECONDS)
}

/// Applies the system color scheme based on solar position.
pub(crate) struct ColorSchemeApplier<T: ColorSchemeProvider> {
    color_scheme_provider: T,
    /// Where the pause file lives, so a test can point it at a scratch directory.
    state_dir: PathBuf,
    /// The scheme this applier last put in place, if any.
    ///
    /// A scheme that differs from it was changed by someone else. Without this the
    /// daemon cannot tell its own write from the user's, and the two look the same: a
    /// value it did not choose.
    last_applied: Cell<Option<ColorScheme>>,
    /// A pinned wall clock for tests; production always reads the system clock.
    ///
    /// The pause tests build their instants from fixed dates, and a real clock would
    /// read those pauses as being months away. Pinned per instance, so a test that
    /// panics cannot leak the pin into another.
    #[cfg(test)]
    now_override: Cell<Option<u64>>,
    /// Wall-clock second of the last WARN for a failed pause write, for rate limiting.
    pause_write_failure_reported_at: Cell<Option<u64>>,
    /// A test-only step run between reading a pause to expire it and the conditional
    /// clear, to simulate the settings window writing a new pause in that window.
    #[cfg(test)]
    before_pause_clear: Cell<Option<fn(&Path)>>,
}

impl<T: ColorSchemeProvider> ColorSchemeApplier<T> {
    pub(crate) fn new(color_scheme_provider: T, state_dir: &Path) -> Self {
        Self {
            color_scheme_provider,
            state_dir: state_dir.to_path_buf(),
            last_applied: Cell::new(None),
            #[cfg(test)]
            now_override: Cell::new(None),
            pause_write_failure_reported_at: Cell::new(None),
            #[cfg(test)]
            before_pause_clear: Cell::new(None),
        }
    }

    /// The wall clock in unix seconds, for validating a stored pause.
    ///
    /// Reads UTC directly: a pause is a UTC timestamp, and deriving it from the local
    /// time made pause validation depend on the time-zone lookup. A failed offset then
    /// fell back to the cycle's older timestamp, which could make a freshly written
    /// pause look like one from a future clock jump and clear it.
    fn wall_clock_seconds(&self) -> u64 {
        #[cfg(test)]
        if let Some(now) = self.now_override.get() {
            return now;
        }

        UtcDateTime::now().timestamp()
    }

    /// Pins the wall clock this applier reads, for a test.
    #[cfg(test)]
    fn pin_now(&self, now: u64) {
        self.now_override.set(Some(now));
    }

    /// Notes a failed pause write at `now` and says whether it is due for a WARN.
    ///
    /// The timestamp advances only when a report is actually due: moving it on a
    /// suppressed attempt would keep sliding the five-minute window forward, so a
    /// continuous streak would warn once and then stay at DEBUG forever.
    fn record_pause_write_failure(&self, now: u64) -> bool {
        let due = pause_write_failure_is_due(self.pause_write_failure_reported_at.get(), now);
        if due {
            self.pause_write_failure_reported_at.set(Some(now));
        }
        due
    }
}

// ── Cached derivations ──────────────────────────────────────────────────────

/// The threshold configuration together with the position it was computed from.
///
/// Both this and [`CachedDaylightState`] exist because the cache in
/// [`crate::utils`] is keyed by *type* alone. Storing only the value meant a cached
/// derivation stayed valid for its whole TTL regardless of its inputs: the threshold
/// survived the user moving (or editing their manual coordinates), and the daylight
/// state detected for one day was still served on the next one, where the sun's
/// path — and so the state — has moved on.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CachedThreshold {
    pub(crate) position: Position,
    pub(crate) config: ThresholdConfig,
}

/// The daylight state together with the inputs it was detected from.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CachedDaylightState {
    pub(crate) position: Position,
    pub(crate) date: Date,
    pub(crate) offset: Offset,
    pub(crate) state: DaylightState,
}

/// How long a derived value may stay cached before it is recomputed.
///
/// The inputs are checked on every read, so this is only a ceiling for a value whose
/// inputs never change.
const DERIVED_TTL: Duration = Duration::from_secs(24 * 3600);

/// How many times a value was really recomputed on this thread.
///
/// Thread-local, like the cache it measures, so a test observes its own work.
#[cfg(test)]
mod counters {
    use std::cell::Cell;

    thread_local! {
        pub(super) static THRESHOLDS: Cell<u32> = const { Cell::new(0) };
        pub(super) static DAYLIGHT_STATES: Cell<u32> = const { Cell::new(0) };
    }

    pub(super) fn bump(counter: &'static std::thread::LocalKey<Cell<u32>>) {
        counter.with(|value| value.set(value.get() + 1));
    }

    pub(super) fn read(counter: &'static std::thread::LocalKey<Cell<u32>>) -> u32 {
        counter.with(Cell::get)
    }
}

/// The threshold for `position`, recomputed when the position changes.
fn cached_threshold(position: &Position) -> ThresholdConfig {
    let cache = get_cache();

    if let Some(cached) = cache.get::<CachedThreshold>()
        && cached.position == *position
    {
        return cached.config;
    }

    let config = ThresholdConfig::from_position(position);
    cache.set(
        CachedThreshold {
            position: *position,
            config,
        },
        DERIVED_TTL,
    );

    #[cfg(test)]
    counters::bump(&counters::THRESHOLDS);

    config
}

/// The daylight state for `position` on `date` at `offset`, recomputed when any of
/// those inputs changes.
fn cached_daylight_state(
    position: &Position,
    date: Date,
    offset: Offset,
    threshold: &ThresholdConfig,
) -> DaylightState {
    let cache = get_cache();

    if let Some(cached) = cache.get::<CachedDaylightState>()
        && cached.position == *position
        && cached.date == date
        && cached.offset == offset
    {
        return cached.state;
    }

    let state = DaylightState::detect(position, date, threshold, offset);
    cache.set(
        CachedDaylightState {
            position: *position,
            date,
            offset,
            state,
        },
        DERIVED_TTL,
    );

    #[cfg(test)]
    counters::bump(&counters::DAYLIGHT_STATES);

    state
}

impl<T: ColorSchemeProvider> ColorSchemeApplier<T> {
    /// The scheme the applier would choose at `now`, without applying anything.
    ///
    /// Split out of [`update_color_scheme`](Self::update_color_scheme) so the schedule
    /// can ask the same question about a future instant. A schedule that decided
    /// differently from the cycle would wake at the wrong times, which is worse than
    /// having no schedule at all.
    pub(crate) fn scheme_at(
        &self,
        now: &OffsetDateTime,
        geographic_position: &Position,
        solar_position: &SolarPosition,
        current_scheme: ColorScheme,
    ) -> ColorScheme {
        let threshold_config = cached_threshold(geographic_position);
        let daylight_state = cached_daylight_state(
            geographic_position,
            now.date(),
            now.offset(),
            &threshold_config,
        );

        determine_color_scheme_with_hysteresis(
            solar_position,
            &current_scheme,
            &threshold_config,
            now,
            &daylight_state,
        )
    }

    /// The scheme the system is showing now, as far as this applier can tell.
    pub(crate) fn current_scheme(&self) -> DwallResult<ColorScheme> {
        self.color_scheme_provider.get_current_scheme()
    }

    /// Like update_color_scheme, with battery state.
    ///
    /// When the user asked for dark on battery, that decision wins over the sun; the
    /// next cycle after reconnecting AC restores the solar choice.
    ///
    /// A pause, however it started, wins over both: the user's choice is the one thing
    /// the daemon must not overrule, and it is the reason the pause exists.
    pub(crate) fn update_color_scheme_with_power(
        &self,
        config: &Config,
        now: &OffsetDateTime,
        geographic_position: &Position,
        solar_position: &SolarPosition,
        on_battery: bool,
    ) -> DwallResult<()> {
        if !config.auto_detect_color_scheme() {
            return Ok(());
        }

        let now_seconds = now.timestamp();
        if self.pause_in_force() {
            return Ok(());
        }

        // A manual change is checked before the battery override: "dark on battery" is
        // this applier's own policy, not a licence to overrule the user. The existing
        // pause path records the one-hour truce here too.
        //
        // A scheme that cannot be read is not a reason to fail the cycle: the wallpapers
        // have already been applied, and the caller turns a cycle error into its
        // backoff — and, in random mode, into abandoning a theme that is working. The
        // battery path has always made this decision; the AC path used to propagate the
        // read error instead.
        let current_color_scheme = match self.color_scheme_provider.get_current_scheme() {
            Ok(scheme) => scheme,
            Err(e) => {
                warn!(
                    error = %e,
                    "Could not read the colour scheme; leaving it alone for this cycle"
                );
                return Ok(());
            }
        };
        if self.someone_else_changed(current_color_scheme, now_seconds) {
            return Ok(());
        }

        let color_scheme = if config.dark_on_battery() && on_battery {
            debug!(
                sun_altitude = solar_position.altitude(),
                "Running on battery; forcing the dark color scheme"
            );
            ColorScheme::Dark
        } else {
            let solar_based_color_scheme = self.scheme_at(
                now,
                geographic_position,
                solar_position,
                current_color_scheme,
            );

            debug!(
                color_scheme = ?solar_based_color_scheme,
                sun_altitude = solar_position.altitude(),
                "Automatically updating system color scheme based on solar position"
            );
            solar_based_color_scheme
        };

        self.apply(color_scheme);

        Ok(())
    }

    /// Whether a pause is in force, clearing one that has run out.
    ///
    /// The pause is judged by a wall clock sampled after the file was read, from UTC
    /// rather than from the local offset: the settings window can write a pause while
    /// this cycle is doing its monitor work, so the cycle's own timestamp can be older
    /// than the pause — and judging the pause by it made a fresh request look like one
    /// written before a backward clock jump, which the cycle then deleted.
    fn pause_in_force(&self) -> bool {
        // Set once a pause we judged has been replaced by a different file, so a
        // following "no file" is still the end of the paused period (drop the baseline).
        let mut replaced = false;

        loop {
            let pause = match color_scheme_pause::read_from(&self.state_dir) {
                Ok(Some(pause)) => pause,
                Ok(None) => {
                    if replaced {
                        self.last_applied.set(None);
                        info!("Colour-scheme pause expired; automatic switching resumes");
                    }
                    return false;
                }
                Err(e) => {
                    warn!(
                        error = %e,
                        "Failed to read the colour-scheme pause; automatic switching goes on"
                    );
                    if replaced {
                        self.last_applied.set(None);
                        info!("Colour-scheme pause expired; automatic switching resumes");
                    }
                    return false;
                }
            };

            let read_at = self.wall_clock_seconds();

            if pause.is_active(read_at) {
                let remaining = pause.remaining(read_at);

                // A pause can last an hour at most, so a remainder beyond that means the
                // file was written before the clock moved backwards — a dead CMOS battery,
                // or a state file copied between profiles. Honouring it switched automatic
                // light/dark off for the whole offset, days or years, with no log line and
                // no way for the window to say why.
                if remaining <= color_scheme_pause::PAUSE_SECONDS {
                    debug!(
                        remaining_seconds = remaining,
                        cause = ?pause.cause,
                        "Automatic colour switching is paused"
                    );
                    return true;
                }

                warn!(
                    remaining_seconds = remaining,
                    "Ignoring a colour-scheme pause further in the future than a pause can last"
                );
            }

            // The truce is over, and forgetting it matters twice over: an uncleared pause
            // would be read as a fresh manual change and start another hour, and the theme
            // the user picked *during* the pause differs from the last scheme this applier
            // set, so the baseline has to be dropped or that choice would be mistaken for
            // yet another change and extend the pause indefinitely.
            //
            // Remove only the pause just judged: the settings window can write a new
            // pause while this cycle is running, and that request must not be deleted
            // with the old one. If the file changed, judge the new pause instead of
            // switching while it is in force.
            #[cfg(test)]
            if let Some(hook) = self.before_pause_clear.take() {
                hook(&self.state_dir);
            }

            match color_scheme_pause::clear_if_unchanged(&self.state_dir, &pause) {
                // The pause was removed, or the file changed before the conditional
                // delete. Re-read either way: a pause written after the delete's read
                // survives at the path and must be judged, not skipped for a cycle.
                Ok(_) => {
                    debug!("Colour-scheme pause cleared or changed while expiring; re-reading it");
                    replaced = true;
                    continue;
                }
                Err(e) => {
                    warn!(error = %e, "Failed to clear the expired colour-scheme pause");
                    self.last_applied.set(None);
                    info!("Colour-scheme pause expired; automatic switching resumes");
                    return false;
                }
            }
        }
    }

    /// Records a pause when the scheme changed without this applier changing it.
    ///
    /// This is what makes "the user just toggled dark mode" a handled case: instead of
    /// switching back on the next cycle, the daemon leaves the choice alone for an hour.
    fn someone_else_changed(&self, current: ColorScheme, now_seconds: u64) -> bool {
        let Some(last_applied) = self.last_applied.get() else {
            // Nothing applied yet, so there is no baseline to compare against.
            return false;
        };
        if current == last_applied {
            return false;
        }

        let pause = ColorSchemePause::for_seconds(
            now_seconds,
            color_scheme_pause::PAUSE_SECONDS,
            PauseCause::External,
        );

        match color_scheme_pause::write_to(&self.state_dir, &pause) {
            Ok(()) => {
                self.pause_write_failure_reported_at.set(None);
                info!(
                    pause_seconds = color_scheme_pause::PAUSE_SECONDS,
                    "The colour scheme was changed outside the daemon; leaving it alone for now"
                );
                true
            }
            Err(e) => {
                // Without the file there is no pause to honour. Returning true anyway
                // left last_applied stale, so every later cycle saw the same "manual
                // change", failed to record it again and never applied the sun's
                // scheme: an unrecorded pause silently disabled automatic switching
                // for good. Apply the scheme instead and let the baseline advance.
                let report = self.record_pause_write_failure(self.wall_clock_seconds());

                if report {
                    warn!(
                        error = %e,
                        "Failed to record the colour-scheme pause; applying the scheme instead"
                    );
                } else {
                    debug!(
                        error = %e,
                        "Still could not record the colour-scheme pause; applying the scheme instead"
                    );
                }

                false
            }
        }
    }

    /// Writes the scheme, remembering it as the baseline for the next comparison.
    fn apply(&self, color_scheme: ColorScheme) {
        match self.color_scheme_provider.set_color_scheme(color_scheme) {
            Ok(()) => self.last_applied.set(Some(color_scheme)),
            Err(e) => warn!(
                error = %e,
                "Failed to update system color scheme, continuing with other operations"
            ),
        }
    }

    /// Applies the battery scheme without asking for a solar position.
    ///
    /// Used by the dedicated battery-wallpaper cycle, which deliberately skips all
    /// solar math; the normal update path would need a SolarPosition it does not
    /// have.
    pub(crate) fn apply_battery_scheme(
        &self,
        config: &Config,
        now: &OffsetDateTime,
    ) -> DwallResult<()> {
        if !config.auto_detect_color_scheme() || !config.dark_on_battery() {
            return Ok(());
        }

        let now_seconds = now.timestamp();
        if self.pause_in_force() {
            return Ok(());
        }

        // The same check the AC path makes: the battery wallpaper cycle runs on its
        // own, without a solar position, but "dark on battery" is still this
        // applier's policy rather than permission to overrule a switch the user just
        // made by hand. Without this, the choice was flipped back on the next cycle
        // (the battery wallpaper path runs every interval) and no pause was written,
        // so the settings window could not even show that the daemon had noticed.
        //
        // A scheme that cannot be read is not a reason to skip the wallpaper: this
        // runs before the monitors are touched, and the previous code logged the same
        // failure from apply() and carried on with the cycle.
        let current_color_scheme = match self.color_scheme_provider.get_current_scheme() {
            Ok(scheme) => scheme,
            Err(e) => {
                warn!(
                    error = %e,
                    "Could not read the colour scheme; leaving it alone for this cycle"
                );
                return Ok(());
            }
        };
        if self.someone_else_changed(current_color_scheme, now_seconds) {
            return Ok(());
        }

        debug!("Running on battery; forcing the dark color scheme");
        self.apply(ColorScheme::Dark);

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use time::Month;

    use super::*;

    fn make_config(base: f64) -> ThresholdConfig {
        ThresholdConfig {
            base_threshold: base,
            hysteresis_band: 0.5,
        }
    }

    // ── ColorScheme basics ──────────────────────────────────────────────────

    // ── Derived-value caches ────────────────────────────────────────────────
    //
    // The cache in `utils` is keyed by type, so these check what the cached
    // derivation is allowed to be reused for. Each test reads its thread-local
    // counter before and after, because the cache itself is thread-local.

    fn date(year: u16, month: Month, day: u8) -> Date {
        Date::new(year, month, day)
    }

    /// A fixed zone for the detection tests: the machine's own zone would move
    /// the 24-sample grid and make the expected state depend on where this runs.
    fn utc() -> Offset {
        "+00:00".parse().unwrap()
    }

    #[test]
    fn the_threshold_is_reused_while_the_position_is_unchanged() {
        let position = mock_position(35.0);
        let before = counters::read(&counters::THRESHOLDS);

        let first = cached_threshold(&position);
        let second = cached_threshold(&position);

        assert_eq!(first.base_threshold, second.base_threshold);
        assert_eq!(
            counters::read(&counters::THRESHOLDS) - before,
            1,
            "the second lookup has to come from the cache"
        );
    }

    /// The regression test for a moved user: the cached threshold stayed valid for
    /// its whole 24-hour TTL, so the switching threshold kept describing the old
    /// latitude.
    #[test]
    fn the_threshold_cache_is_dropped_when_the_position_changes() {
        let before = counters::read(&counters::THRESHOLDS);

        let tropics = cached_threshold(&mock_position(5.0));
        let polar = cached_threshold(&mock_position(70.0));

        assert_ne!(
            tropics.base_threshold, polar.base_threshold,
            "the two latitudes need different thresholds"
        );
        assert_eq!(
            polar.base_threshold,
            ThresholdConfig::from_position(&mock_position(70.0)).base_threshold
        );
        assert_eq!(
            counters::read(&counters::THRESHOLDS) - before,
            2,
            "a new position has to be recomputed"
        );
    }

    #[test]
    fn the_daylight_state_is_reused_for_the_same_day_and_position() {
        let position = mock_position(35.0);
        let threshold = cached_threshold(&position);
        let today = date(2026, Month::June, 21);
        let before = counters::read(&counters::DAYLIGHT_STATES);

        let first = cached_daylight_state(&position, today, utc(), &threshold);
        let second = cached_daylight_state(&position, today, utc(), &threshold);

        assert_eq!(first, second);
        assert_eq!(
            counters::read(&counters::DAYLIGHT_STATES) - before,
            1,
            "the same day must not be detected twice"
        );
    }

    /// The regression test for the day rolling over: the state detected yesterday
    /// stayed cached for up to 24 more hours, although the sun's path — and so the
    /// extreme state — belongs to the date it was computed for.
    #[test]
    fn daylight_state_is_recomputed_on_a_new_day() {
        let position = mock_position(66.0);
        let threshold = cached_threshold(&position);
        let before = counters::read(&counters::DAYLIGHT_STATES);

        cached_daylight_state(&position, date(2026, Month::June, 21), utc(), &threshold);
        cached_daylight_state(&position, date(2026, Month::June, 22), utc(), &threshold);

        assert_eq!(
            counters::read(&counters::DAYLIGHT_STATES) - before,
            2,
            "a new date has to be detected again"
        );

        // And the cached entry now describes the new date.
        assert_eq!(
            get_cache().get::<CachedDaylightState>().unwrap().date,
            date(2026, Month::June, 22)
        );
    }

    #[test]
    fn the_daylight_state_is_recomputed_when_the_position_changes() {
        let threshold = ThresholdConfig::default_civil();
        let today = date(2026, Month::June, 21);
        let before = counters::read(&counters::DAYLIGHT_STATES);

        cached_daylight_state(&mock_position(35.0), today, utc(), &threshold);
        cached_daylight_state(&mock_position(78.0), today, utc(), &threshold);

        assert_eq!(
            counters::read(&counters::DAYLIGHT_STATES) - before,
            2,
            "another latitude is another day's sun path"
        );
    }

    /// The zone is part of the cache key: the same day at another offset samples a
    /// different local clock, so the state must not be reused across a zone change.
    #[test]
    fn the_daylight_state_is_recomputed_when_the_offset_changes() {
        let position = mock_position(66.0);
        let threshold = cached_threshold(&position);
        let today = date(2026, Month::June, 21);
        let before = counters::read(&counters::DAYLIGHT_STATES);

        cached_daylight_state(&position, today, utc(), &threshold);
        cached_daylight_state(&position, today, "+08:00".parse().unwrap(), &threshold);

        assert_eq!(
            counters::read(&counters::DAYLIGHT_STATES) - before,
            2,
            "another offset is another local clock"
        );
    }

    // ── Latitude zone boundaries ────────────────────────────────────────────

    /// The three documented boundaries: 23.5 (tropics end), 45 (high latitudes
    /// start) and 66.5 (polar circles).
    #[test]
    fn threshold_at_the_documented_latitude_boundaries() {
        // Below the tropics the threshold is raised, at the boundary it is the plain
        // civil twilight value.
        assert!(
            ThresholdConfig::from_position(&mock_position(23.4)).base_threshold
                > CIVIL_TWILIGHT_DEG
        );
        assert_eq!(
            ThresholdConfig::from_position(&mock_position(TROPIC_LAT)).base_threshold,
            CIVIL_TWILIGHT_DEG
        );

        // 45 itself is still mid-latitude; just above it the threshold deepens.
        assert_eq!(
            ThresholdConfig::from_position(&mock_position(HIGH_LAT_BOUNDARY)).base_threshold,
            CIVIL_TWILIGHT_DEG
        );
        assert!(
            ThresholdConfig::from_position(&mock_position(45.1)).base_threshold
                < CIVIL_TWILIGHT_DEG
        );

        // 66.5 itself uses the high-latitude branch; just above it the polar branch
        // takes over and the threshold drops below it.
        let high = ThresholdConfig::from_position(&mock_position(ARCTIC_CIRCLE_LAT)).base_threshold;
        let polar = ThresholdConfig::from_position(&mock_position(66.6)).base_threshold;
        assert!(
            polar < high,
            "the polar branch is deeper: {polar} vs {high}"
        );
        assert!(polar >= THRESHOLD_MIN);
        assert!(high >= THRESHOLD_MIN);
    }

    #[test]
    fn the_threshold_never_leaves_the_documented_range() {
        for latitude in [
            -90.0, -70.0, -45.0, -23.5, 0.0, 23.5, 45.0, 66.5, 70.0, 90.0,
        ] {
            let threshold = ThresholdConfig::from_position(&mock_position(latitude)).base_threshold;

            assert!(
                (THRESHOLD_MIN..=THRESHOLD_MAX).contains(&threshold),
                "latitude {latitude} produced {threshold}"
            );
        }
    }

    /// The southern hemisphere is judged by the same rules; the sign of the latitude
    /// must not change the threshold.
    #[test]
    fn the_threshold_is_symmetric_about_the_equator() {
        for latitude in [10.0, 35.0, 50.0, 70.0] {
            assert_eq!(
                ThresholdConfig::from_position(&mock_position(latitude)).base_threshold,
                ThresholdConfig::from_position(&mock_position(-latitude)).base_threshold,
            );
        }
    }

    // ── Extreme daylight states at real locations ───────────────────────────

    /// Svalbard in June: the sun does not set, so the state is midnight sun at any
    /// hour and the scheme is forced to light.
    #[test]
    fn midnight_sun_at_svalbard_in_june() {
        let position = Position::from_raw_position(78.22, 15.65, 0.0);
        let threshold = ThresholdConfig::from_position(&position);
        let day = date(2026, Month::June, 21);

        let state = DaylightState::detect(&position, day, &threshold, utc());

        assert_eq!(state, DaylightState::MidnightSun);
    }

    /// Alert in December: the sun stays far below the threshold all day.
    #[test]
    fn polar_night_at_alert_in_december() {
        let position = Position::from_raw_position(82.5, -62.35, 0.0);
        let threshold = ThresholdConfig::from_position(&position);
        let day = date(2026, Month::December, 21);

        let state = DaylightState::detect(&position, day, &threshold, utc());

        assert_eq!(state, DaylightState::PolarNight);
    }

    /// The polar-night fallback is a waking-hours judgement: dark before 7, light
    /// between 7 and 18, dark again after.
    #[test]
    fn polar_night_falls_back_to_the_local_clock() {
        let config = make_config(-9.0);
        let position = Position::from_raw_position(82.5, -62.35, 0.0);

        for (hour, expected) in [
            (0, ColorScheme::Dark),
            (6, ColorScheme::Dark),
            (7, ColorScheme::Light),
            (12, ColorScheme::Light),
            (17, ColorScheme::Light),
            (18, ColorScheme::Dark),
            (23, ColorScheme::Dark),
        ] {
            let time = OffsetDateTime::new(
                2026,
                Month::December,
                21,
                hour,
                0,
                0,
                "+00:00".parse().unwrap(),
            )
            .unwrap();
            let sun = solar_position(&position, time);

            let actual = determine_color_scheme_with_hysteresis(
                &sun,
                &ColorScheme::Dark,
                &config,
                &time,
                &DaylightState::PolarNight,
            );

            assert_eq!(actual, expected, "hour {hour}");
        }
    }

    /// Mid-latitudes keep the plain day/night cycle: the states are not triggered.
    #[test]
    fn a_mid_latitude_day_is_normal() {
        let position = Position::from_raw_position(39.9, 116.4, 0.0);
        let threshold = ThresholdConfig::from_position(&position);

        for (month, day) in [
            (Month::March, 21),
            (Month::June, 21),
            (Month::September, 21),
            (Month::December, 21),
        ] {
            assert_eq!(
                DaylightState::detect(&position, date(2026, month, day), &threshold, utc()),
                DaylightState::Normal,
                "{month:?} {day}"
            );
        }
    }

    // ── ColorScheme basics ──────────────────────────────────────────────────

    #[test]
    fn color_scheme_display_light() {
        assert_eq!(ColorScheme::Light.to_string(), "Light");
    }

    #[test]
    fn color_scheme_display_dark() {
        assert_eq!(ColorScheme::Dark.to_string(), "Dark");
    }

    #[test]
    fn color_scheme_to_le_bytes_light() {
        assert_eq!(ColorScheme::Light.to_le_bytes(), [1, 0, 0, 0]);
    }

    #[test]
    fn color_scheme_to_le_bytes_dark() {
        assert_eq!(ColorScheme::Dark.to_le_bytes(), [0, 0, 0, 0]);
    }

    #[test]
    fn color_scheme_equality() {
        assert_eq!(ColorScheme::Light, ColorScheme::Light);
        assert_eq!(ColorScheme::Dark, ColorScheme::Dark);
        assert_ne!(ColorScheme::Light, ColorScheme::Dark);
    }

    // ── ThresholdConfig ─────────────────────────────────────────────────────

    fn mock_position(lat: f64) -> Position {
        Position::from_raw_position(lat, 0.0, 0.)
    }

    #[test]
    fn threshold_tropical_is_shallower_than_civil() {
        let t_tropical = ThresholdConfig::from_position(&mock_position(10.0)).base_threshold;
        let t_midlat = ThresholdConfig::from_position(&mock_position(35.0)).base_threshold;
        assert!(
            t_tropical > t_midlat,
            "Tropical threshold {t_tropical} should be higher than mid-latitude {t_midlat}"
        );
    }

    #[test]
    fn threshold_high_latitude_is_deeper_than_civil() {
        let t_high = ThresholdConfig::from_position(&mock_position(60.0)).base_threshold;
        let t_mid = ThresholdConfig::from_position(&mock_position(35.0)).base_threshold;
        assert!(
            t_high < t_mid,
            "High-latitude threshold {t_high} should be lower than mid-latitude {t_mid}"
        );
    }

    #[test]
    fn threshold_clamped_within_bounds() {
        let t = ThresholdConfig::from_position(&mock_position(90.0)).base_threshold;
        assert!((THRESHOLD_MIN..=THRESHOLD_MAX).contains(&t));
    }

    #[test]
    fn default_civil_threshold() {
        let config = ThresholdConfig::default_civil();
        assert_eq!(config.base_threshold, CIVIL_TWILIGHT_DEG);
        assert_eq!(config.hysteresis_band, HYSTERESIS_BAND);
    }

    #[test]
    fn switch_points_symmetric_around_base() {
        let config = make_config(-6.0);
        assert_eq!(config.light_switch_point(), -5.5);
        assert_eq!(config.dark_switch_point(), -6.5);
    }

    // ── DaylightState ───────────────────────────────────────────────────────

    #[test]
    fn white_night_variant_holds_altitudes() {
        let state = DaylightState::WhiteNight {
            min_altitude: -7.0,
            max_altitude: -5.0,
        };
        match state {
            DaylightState::WhiteNight {
                min_altitude,
                max_altitude,
            } => {
                assert_eq!(min_altitude, -7.0);
                assert_eq!(max_altitude, -5.0);
            }
            _ => panic!("Expected WhiteNight variant"),
        }
    }

    #[test]
    fn daylight_state_copy_semantics() {
        let state = DaylightState::Normal;
        let copied = state;
        assert_eq!(state, copied);
    }

    // ── Decision engine: Schmitt trigger ────────────────────────────────────

    #[test]
    fn schmitt_dark_to_light_requires_crossing_upper_point() {
        let config = make_config(-6.0);
        assert_altitude_scheme(-5.6, ColorScheme::Dark, &config, ColorScheme::Dark);
        assert_altitude_scheme(-5.4, ColorScheme::Dark, &config, ColorScheme::Light);
    }

    #[test]
    fn schmitt_light_to_dark_requires_crossing_lower_point() {
        let config = make_config(-6.0);
        assert_altitude_scheme(-6.4, ColorScheme::Light, &config, ColorScheme::Light);
        assert_altitude_scheme(-6.6, ColorScheme::Light, &config, ColorScheme::Dark);
    }

    #[test]
    fn hysteresis_band_prevents_oscillation_in_dead_zone() {
        let config = make_config(-6.0);
        for &alt in &[-6.4, -6.0, -5.6] {
            assert_altitude_scheme(alt, ColorScheme::Light, &config, ColorScheme::Light);
            assert_altitude_scheme(alt, ColorScheme::Dark, &config, ColorScheme::Dark);
        }
    }

    // ── Decision engine: extreme states ─────────────────────────────────────

    #[test]
    fn midnight_sun_always_returns_light() {
        let config = make_config(-6.0);
        let state = DaylightState::MidnightSun;
        for current in [ColorScheme::Light, ColorScheme::Dark] {
            let result = call_with_state(-5.0, &current, &config, 14, &state);
            assert_eq!(result, ColorScheme::Light);
        }
    }

    #[test]
    fn polar_night_follows_waking_hours() {
        let config = make_config(-6.0);
        let state = DaylightState::PolarNight;
        assert_eq!(
            call_with_state(-30.0, &ColorScheme::Dark, &config, 10, &state),
            ColorScheme::Light
        );
        assert_eq!(
            call_with_state(-30.0, &ColorScheme::Light, &config, 23, &state),
            ColorScheme::Dark
        );
    }

    #[test]
    fn white_night_uses_midpoint_with_wide_band() {
        let config = make_config(-6.0);
        let state = DaylightState::WhiteNight {
            min_altitude: -7.0,
            max_altitude: -5.0,
        };

        assert_eq!(
            call_with_state(-3.9, &ColorScheme::Dark, &config, 12, &state),
            ColorScheme::Light
        );
        assert_eq!(
            call_with_state(-8.1, &ColorScheme::Light, &config, 12, &state),
            ColorScheme::Dark
        );
        assert_eq!(
            call_with_state(-6.0, &ColorScheme::Light, &config, 12, &state),
            ColorScheme::Light
        );
        assert_eq!(
            call_with_state(-6.0, &ColorScheme::Dark, &config, 12, &state),
            ColorScheme::Dark
        );
    }

    // ── Decision helpers ────────────────────────────────────────────────────

    fn assert_altitude_scheme(
        altitude: f64,
        current: ColorScheme,
        config: &ThresholdConfig,
        expected: ColorScheme,
    ) {
        let result = call_with_state(altitude, &current, config, 12, &DaylightState::Normal);
        assert_eq!(
            result, expected,
            "altitude={altitude}, current={current:?} → expected {expected:?}, got {result:?}"
        );
    }

    fn call_with_state(
        altitude: f64,
        current: &ColorScheme,
        config: &ThresholdConfig,
        hour: u8,
        state: &DaylightState,
    ) -> ColorScheme {
        mock_determine(altitude, current, config, hour, state)
    }

    /// Same logic as `determine_color_scheme_with_hysteresis`, but taking a raw
    /// altitude so the decision can be tested without constructing a
    /// `SolarPosition`.
    fn mock_determine(
        altitude: f64,
        current_scheme: &ColorScheme,
        config: &ThresholdConfig,
        hour: u8,
        daylight_state: &DaylightState,
    ) -> ColorScheme {
        match daylight_state {
            DaylightState::MidnightSun => return ColorScheme::Light,
            DaylightState::PolarNight => {
                return if (WAKING_HOUR_START..WAKING_HOUR_END).contains(&hour) {
                    ColorScheme::Light
                } else {
                    ColorScheme::Dark
                };
            }
            DaylightState::WhiteNight {
                min_altitude,
                max_altitude,
            } => {
                let midpoint = (min_altitude + max_altitude) / 2.0;
                let half_band = WHITE_NIGHT_AMPLITUDE_MARGIN / 2.0;
                return if altitude >= midpoint + half_band {
                    ColorScheme::Light
                } else if altitude < midpoint - half_band {
                    ColorScheme::Dark
                } else {
                    *current_scheme
                };
            }
            DaylightState::Normal => {}
        }

        let switch_point = match current_scheme {
            ColorScheme::Dark => config.light_switch_point(),
            ColorScheme::Light => config.dark_switch_point(),
        };

        if altitude > switch_point {
            ColorScheme::Light
        } else {
            ColorScheme::Dark
        }
    }

    // ── Geographic integration tests ────────────────────────────────────────

    fn threshold(lat: f64, lon: f64) -> ThresholdConfig {
        ThresholdConfig::from_position(&Position::from_raw_position(lat, lon, 0.))
    }

    fn solar_position(position: &Position, local: OffsetDateTime) -> SolarPosition {
        let utc = local.utc().unwrap();
        SolarPosition::new(position, &utc)
    }

    fn test_location(
        lat: f64,
        lon: f64,
        year: u16,
        month: Month,
        day: u8,
        offset: &str,
        cases: &[((u8, u8, u8), ColorScheme)],
    ) {
        let config = threshold(lat, lon);
        for &((hour, minute, second), expected) in cases {
            let time = OffsetDateTime::new(
                year,
                month,
                day,
                hour,
                minute,
                second,
                offset.parse().unwrap(),
            )
            .unwrap();
            let position = Position::from_raw_position(lat, lon, 0.);
            let sun = solar_position(&position, time);
            let daylight_state =
                DaylightState::detect(&position, time.date(), &config, time.offset());
            let actual = determine_color_scheme_with_hysteresis(
                &sun,
                &ColorScheme::Dark,
                &config,
                &time,
                &daylight_state,
            );
            assert_eq!(
                actual, expected,
                "Location ({lat}, {lon}) at {time}: expected {expected:?}, got {actual:?}"
            );
        }
    }

    #[test]
    fn test_huocheng_midday_night() {
        test_location(
            44.3037058,
            80.9801647,
            2026,
            Month::May,
            15,
            "+08:00",
            &[
                ((6, 30, 0), ColorScheme::Dark),
                ((7, 15, 0), ColorScheme::Light),
                ((12, 0, 0), ColorScheme::Light),
                ((21, 0, 0), ColorScheme::Light),
                ((22, 40, 0), ColorScheme::Dark),
                ((3, 0, 0), ColorScheme::Dark),
            ],
        );
    }

    #[test]
    fn test_greenland_midday_night() {
        test_location(
            61.,
            -45.,
            2026,
            Month::January,
            1,
            "-01:00",
            &[
                ((10, 00, 0), ColorScheme::Dark),
                ((10, 45, 0), ColorScheme::Light),
                ((12, 0, 0), ColorScheme::Light),
                ((15, 0, 0), ColorScheme::Light),
                ((18, 10, 0), ColorScheme::Dark),
                ((23, 0, 0), ColorScheme::Dark),
            ],
        );
    }

    #[test]
    fn test_iceland_midday_night() {
        test_location(
            66.3617958,
            -22.4390253,
            2026,
            Month::March,
            1,
            "+00:00",
            &[
                ((7, 30, 0), ColorScheme::Dark),
                ((9, 00, 0), ColorScheme::Light),
                ((12, 0, 0), ColorScheme::Light),
                ((18, 30, 0), ColorScheme::Light),
                ((18, 50, 0), ColorScheme::Light),
                ((23, 0, 0), ColorScheme::Dark),
            ],
        );
    }

    #[test]
    fn test_paris_midday_night() {
        test_location(
            48.8728329,
            2.3281715,
            2026,
            Month::May,
            1,
            "+02:00",
            &[
                ((5, 40, 0), ColorScheme::Dark),
                ((6, 35, 0), ColorScheme::Light),
                ((12, 0, 0), ColorScheme::Light),
                ((21, 00, 0), ColorScheme::Light),
                ((21, 30, 0), ColorScheme::Light),
                ((23, 0, 0), ColorScheme::Dark),
            ],
        );
    }

    #[test]
    fn test_kenya_midday_night() {
        test_location(
            0.3488742,
            40.1127608,
            2026,
            Month::December,
            1,
            "+03:00",
            &[
                ((5, 20, 0), ColorScheme::Dark),
                ((6, 3, 0), ColorScheme::Light),
                ((12, 0, 0), ColorScheme::Light),
                ((18, 10, 0), ColorScheme::Light),
                ((19, 00, 0), ColorScheme::Dark),
                ((23, 0, 0), ColorScheme::Dark),
            ],
        );
    }

    // ── White-night half band ───────────────────────────────────────────────

    /// The white-night branch is a three-way decision: at or above the midpoint plus
    /// half the amplitude margin it is Light, strictly below the midpoint minus that
    /// half band it is Dark, and inside the band the current scheme is kept. The band
    /// is built around a real SolarPosition's altitude so the boundaries are exact.
    #[test]
    fn white_night_band_endpoints_decide_light_dark_or_keep() {
        let position = mock_position(0.0);
        let time = OffsetDateTime::new(2026, Month::March, 20, 12, 0, 0, "+00:00".parse().unwrap())
            .unwrap();
        let sun = solar_position(&position, time);
        let altitude = sun.altitude();
        let config = ThresholdConfig::default_civil();

        // altitude == midpoint + half band: the Light comparison is inclusive.
        let light_edge = DaylightState::WhiteNight {
            min_altitude: altitude - 4.0,
            max_altitude: altitude,
        };
        assert_eq!(
            determine_color_scheme_with_hysteresis(
                &sun,
                &ColorScheme::Dark,
                &config,
                &time,
                &light_edge,
            ),
            ColorScheme::Light
        );

        // altitude == midpoint - half band: the Dark comparison is strict, so the
        // current scheme survives at the edge.
        let dark_edge = DaylightState::WhiteNight {
            min_altitude: altitude + 1.0,
            max_altitude: altitude + 3.0,
        };
        assert_eq!(
            determine_color_scheme_with_hysteresis(
                &sun,
                &ColorScheme::Light,
                &config,
                &time,
                &dark_edge,
            ),
            ColorScheme::Light
        );

        // Just past the lower edge: Dark, even from a Light scheme.
        let below = DaylightState::WhiteNight {
            min_altitude: altitude + 2.0,
            max_altitude: altitude + 4.0,
        };
        assert_eq!(
            determine_color_scheme_with_hysteresis(
                &sun,
                &ColorScheme::Light,
                &config,
                &time,
                &below,
            ),
            ColorScheme::Dark
        );
    }
}

#[cfg(test)]
mod pause_tests {
    use std::cell::{Cell, RefCell};
    use std::fs;
    use std::path::PathBuf;

    use time::Month;

    use super::*;

    /// A provider the test can change behind the applier's back, which is what a
    /// manual switch looks like from the daemon's side.
    struct ControlledScheme {
        current: Cell<ColorScheme>,
        applied: RefCell<Vec<ColorScheme>>,
    }

    impl ControlledScheme {
        fn showing(scheme: ColorScheme) -> Self {
            Self {
                current: Cell::new(scheme),
                applied: RefCell::new(Vec::new()),
            }
        }

        /// The schemes written to Windows, in order.
        fn applied(&self) -> Vec<ColorScheme> {
            self.applied.borrow().clone()
        }

        /// Someone else changing the theme, without going through the applier.
        fn switched_by_hand_to(&self, scheme: ColorScheme) {
            self.current.set(scheme);
        }
    }

    impl ColorSchemeProvider for ControlledScheme {
        fn get_current_scheme(&self) -> DwallResult<ColorScheme> {
            Ok(self.current.get())
        }

        fn set_color_scheme(&self, scheme: ColorScheme) -> DwallResult<()> {
            // Like the Windows backend: an unchanged value is not written again.
            if self.current.get() != scheme {
                self.applied.borrow_mut().push(scheme);
                self.current.set(scheme);
            }

            Ok(())
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dwall_scheme_pause_{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        dir
    }

    fn config() -> Config {
        serde_json::from_str(
            r#"{"themes_directory":".","customized_themes_directory":"./custom","image_format":"jpeg","auto_detect_color_scheme":true,"dark_on_battery":true}"#,
        )
        .unwrap()
    }

    /// Late evening at the equator: the sun is down, so the solar answer is Dark.
    fn night() -> OffsetDateTime {
        OffsetDateTime::new(
            2026,
            Month::December,
            21,
            23,
            0,
            0,
            "+00:00".parse().unwrap(),
        )
        .unwrap()
    }

    fn position() -> Position {
        Position::from_raw_position(0.0, 0.0, 0.0)
    }

    fn run(applier: &ColorSchemeApplier<ControlledScheme>, now: &OffsetDateTime) {
        run_with_power(applier, now, false);
    }

    fn run_on_battery(applier: &ColorSchemeApplier<ControlledScheme>, now: &OffsetDateTime) {
        run_with_power(applier, now, true);
    }

    fn run_with_power(
        applier: &ColorSchemeApplier<ControlledScheme>,
        now: &OffsetDateTime,
        on_battery: bool,
    ) {
        // The cycle's instants are synthetic; pin the wall clock the pause validation
        // reads to the same instant.
        applier.pin_now(now.timestamp());

        let sun = SolarPosition::new(&position(), &now.assume_utc());
        applier
            .update_color_scheme_with_power(&config(), now, &position(), &sun, on_battery)
            .unwrap();
    }

    fn pause_for(dir: &std::path::Path, cause: PauseCause, seconds: u64) {
        color_scheme_pause::write_to(
            dir,
            &ColorSchemePause::for_seconds(night().timestamp(), seconds, cause),
        )
        .unwrap();
    }

    /// Without the pause the daemon would switch to Dark here; that is the behaviour
    /// the user is overriding, so the test is only meaningful if the switch happens.
    #[test]
    fn without_a_pause_the_night_switches_to_dark() {
        let dir = scratch("baseline");
        let applier = ColorSchemeApplier::new(ControlledScheme::showing(ColorScheme::Light), &dir);

        run(&applier, &night());

        assert_eq!(
            applier.color_scheme_provider.applied(),
            vec![ColorScheme::Dark]
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pause_leaves_the_scheme_alone() {
        let dir = scratch("holds");
        let applier = ColorSchemeApplier::new(ControlledScheme::showing(ColorScheme::Light), &dir);
        pause_for(&dir, PauseCause::Manual, 3_600);

        run(&applier, &night());

        assert!(
            applier.color_scheme_provider.applied().is_empty(),
            "a paused cycle must not touch the theme"
        );
        // Still paused, so the file stays put.
        assert!(color_scheme_pause::read_from(&dir).unwrap().is_some());

        let _ = fs::remove_dir_all(&dir);
    }

    /// The battery override is this applier's policy, not permission to overwrite a
    /// switch the user made by hand: the one-hour pause wins over both.
    #[test]
    fn a_manual_switch_on_battery_wins_over_the_forced_dark() {
        let dir = scratch("battery_manual");
        let applier = ColorSchemeApplier::new(ControlledScheme::showing(ColorScheme::Light), &dir);

        // Establish a baseline on AC: the solar answer at night is Dark.
        run(&applier, &night());
        assert_eq!(
            applier.color_scheme_provider.applied(),
            vec![ColorScheme::Dark]
        );

        // The user switches to Light while the machine is on battery.
        applier
            .color_scheme_provider
            .switched_by_hand_to(ColorScheme::Light);
        run_on_battery(&applier, &night());

        assert_eq!(
            applier.color_scheme_provider.applied(),
            vec![ColorScheme::Dark],
            "the forced dark must not overwrite the manual switch"
        );
        assert_eq!(
            applier.color_scheme_provider.current.get(),
            ColorScheme::Light
        );
        assert!(
            color_scheme_pause::read_from(&dir).unwrap().is_some(),
            "the manual change starts the one-hour truce"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// Without a manual change the battery policy still applies.
    #[test]
    fn battery_still_forces_dark_without_a_manual_change() {
        let dir = scratch("battery_forced");
        let applier = ColorSchemeApplier::new(ControlledScheme::showing(ColorScheme::Light), &dir);

        run_on_battery(&applier, &night());

        assert_eq!(
            applier.color_scheme_provider.applied(),
            vec![ColorScheme::Dark]
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// Leaving the file behind would make the first resumed cycle read the user's
    /// choice as a fresh manual change and pause for another hour.
    #[test]
    fn an_expired_pause_is_cleared_and_switching_resumes() {
        let dir = scratch("expires");
        let applier = ColorSchemeApplier::new(ControlledScheme::showing(ColorScheme::Light), &dir);
        color_scheme_pause::write_to(
            &dir,
            &ColorSchemePause::for_seconds(night().timestamp() - 60, 60, PauseCause::Manual),
        )
        .unwrap();

        run(&applier, &night());

        assert_eq!(
            applier.color_scheme_provider.applied(),
            vec![ColorScheme::Dark]
        );
        assert!(color_scheme_pause::read_from(&dir).unwrap().is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    /// The manual toggle the review was about: the user switches to Light at night and
    /// the daemon has to stop switching back, not fight them every interval.
    #[test]
    fn a_change_the_daemon_did_not_make_pauses_switching() {
        let dir = scratch("external");
        let applier = ColorSchemeApplier::new(ControlledScheme::showing(ColorScheme::Light), &dir);

        run(&applier, &night());
        assert_eq!(
            applier.color_scheme_provider.applied(),
            vec![ColorScheme::Dark]
        );

        applier
            .color_scheme_provider
            .switched_by_hand_to(ColorScheme::Light);
        run(&applier, &night());

        assert_eq!(
            applier.color_scheme_provider.applied(),
            vec![ColorScheme::Dark],
            "the manual choice must survive the cycle"
        );
        let pause = color_scheme_pause::read_from(&dir)
            .unwrap()
            .expect("the change has to be recorded as a pause");
        assert_eq!(pause.cause, PauseCause::External);
        assert!(pause.is_active(night().timestamp()));

        let _ = fs::remove_dir_all(&dir);
    }

    /// A theme changed *during* a pause is exactly what the pause was for: when it
    /// expires, that choice must not be read as a fresh manual change that starts
    /// another hour.
    /// A clock that jumped backwards leaves the stored `until` weeks away; a pause can
    /// never last longer than an hour, so the file must not switch automatic switching
    /// off until the clock catches up.
    #[test]
    fn a_pause_from_a_clock_that_moved_backwards_is_expired() {
        let dir = scratch("backwards");
        let applier = ColorSchemeApplier::new(ControlledScheme::showing(ColorScheme::Light), &dir);
        pause_for(&dir, PauseCause::Manual, 3_600);

        let thirty_days_earlier = OffsetDateTime::new(
            2026,
            Month::November,
            21,
            23,
            0,
            0,
            "+00:00".parse().unwrap(),
        )
        .unwrap();
        run(&applier, &thirty_days_earlier);

        assert_eq!(
            applier.color_scheme_provider.applied(),
            vec![ColorScheme::Dark],
            "the sun takes over again"
        );
        assert!(color_scheme_pause::read_from(&dir).unwrap().is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    /// The settings window can write a pause while a cycle is doing its monitor work.
    /// The cycle's timestamp then predates the pause, and judging the pause by it made
    /// a fresh request look like one written before a backward clock jump — so the
    /// cycle deleted it and resumed switching.
    #[test]
    fn a_pause_written_while_the_cycle_was_running_is_kept() {
        let dir = scratch("pause_race");
        let applier = ColorSchemeApplier::new(ControlledScheme::showing(ColorScheme::Light), &dir);

        // The cycle started, then the settings window wrote a pause two minutes later;
        // the clock the pause is validated against reads that later instant.
        let cycle_start = night().timestamp();
        applier.pin_now(cycle_start + 120);
        color_scheme_pause::write_to(
            &dir,
            &ColorSchemePause::for_seconds(
                cycle_start + 120,
                color_scheme_pause::PAUSE_SECONDS,
                PauseCause::Manual,
            ),
        )
        .unwrap();

        assert!(
            applier.pause_in_force(),
            "a pause written after the cycle started is still in force"
        );
        assert!(
            color_scheme_pause::read_from(&dir).unwrap().is_some(),
            "and must not be cleared"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// The other half of the bound: a pause more than a full pause ahead of the clock
    /// that reads it really was written before the clock moved backwards.
    #[test]
    fn a_pause_further_ahead_than_a_pause_can_last_is_cleared() {
        let dir = scratch("pause_backwards");
        let applier = ColorSchemeApplier::new(ControlledScheme::showing(ColorScheme::Light), &dir);

        let written_at = night().timestamp();
        // The clock now reads an hour before the file was written.
        applier.pin_now(written_at - 3_600);
        color_scheme_pause::write_to(
            &dir,
            &ColorSchemePause::for_seconds(
                written_at,
                color_scheme_pause::PAUSE_SECONDS,
                PauseCause::Manual,
            ),
        )
        .unwrap();

        assert!(!applier.pause_in_force());
        assert!(color_scheme_pause::read_from(&dir).unwrap().is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_change_during_the_pause_does_not_extend_it() {
        let dir = scratch("extend");
        let applier = ColorSchemeApplier::new(ControlledScheme::showing(ColorScheme::Light), &dir);

        run(&applier, &night());
        applier
            .color_scheme_provider
            .switched_by_hand_to(ColorScheme::Light);

        // The pause the daemon would have written, already run out.
        color_scheme_pause::write_to(
            &dir,
            &ColorSchemePause::for_seconds(night().timestamp() - 60, 60, PauseCause::External),
        )
        .unwrap();

        run(&applier, &night());

        assert!(
            color_scheme_pause::read_from(&dir).unwrap().is_none(),
            "the expired pause must not be replaced by a new one"
        );
        assert_eq!(
            applier.color_scheme_provider.applied(),
            vec![ColorScheme::Dark, ColorScheme::Dark],
            "the sun takes over again"
        );

        let _ = fs::remove_dir_all(&dir);
    }
    /// The daemon's own write must not look like a manual change, or every cycle
    /// would pause itself.
    #[test]
    fn the_daemons_own_write_does_not_pause() {
        let dir = scratch("own");
        let applier = ColorSchemeApplier::new(ControlledScheme::showing(ColorScheme::Light), &dir);

        run(&applier, &night());
        run(&applier, &night());

        assert_eq!(
            applier.color_scheme_provider.applied(),
            vec![ColorScheme::Dark]
        );
        assert!(color_scheme_pause::read_from(&dir).unwrap().is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    /// The battery wallpaper cycle is a second colour path: it used to skip the
    /// manual-change check the AC path makes, so the user's switch survived on AC but
    /// was flipped back within one interval whenever a battery wallpaper was configured.
    #[test]
    fn a_manual_switch_also_holds_the_battery_wallpaper_cycle() {
        let dir = scratch("battery_wallpaper_manual");
        let applier = ColorSchemeApplier::new(ControlledScheme::showing(ColorScheme::Light), &dir);
        applier.pin_now(night().timestamp());

        applier.apply_battery_scheme(&config(), &night()).unwrap();
        assert_eq!(
            applier.color_scheme_provider.applied(),
            vec![ColorScheme::Dark]
        );

        applier
            .color_scheme_provider
            .switched_by_hand_to(ColorScheme::Light);
        applier.apply_battery_scheme(&config(), &night()).unwrap();

        assert_eq!(
            applier.color_scheme_provider.applied(),
            vec![ColorScheme::Dark],
            "the forced dark must not overwrite the manual switch"
        );
        assert_eq!(
            applier.color_scheme_provider.current.get(),
            ColorScheme::Light
        );
        let pause = color_scheme_pause::read_from(&dir)
            .unwrap()
            .expect("the change has to be recorded as a pause");
        assert_eq!(pause.cause, PauseCause::External);

        let _ = fs::remove_dir_all(&dir);
    }

    /// A provider whose current scheme cannot be read, like an inaccessible key.
    struct UnreadableScheme;

    impl ColorSchemeProvider for UnreadableScheme {
        fn get_current_scheme(&self) -> DwallResult<ColorScheme> {
            Err(crate::RegistryError::Query(windows::Win32::Foundation::ERROR_ACCESS_DENIED).into())
        }

        fn set_color_scheme(&self, _scheme: ColorScheme) -> DwallResult<()> {
            Ok(())
        }
    }

    /// This is a battery-wallpaper cycle: a scheme that cannot be read must leave the
    /// scheme alone, not keep the image off the screen.
    #[test]
    fn an_unreadable_scheme_does_not_fail_the_battery_cycle() {
        let dir = scratch("battery_unreadable");
        let applier = ColorSchemeApplier::new(UnreadableScheme, &dir);

        applier
            .apply_battery_scheme(&config(), &night())
            .expect("a scheme read failure must not fail the cycle");

        let _ = fs::remove_dir_all(&dir);
    }

    /// The solar path used to turn the same failure into a whole-cycle error, which
    /// pushed the wallpapers into the failure backoff and, in random mode, dropped a
    /// theme that had applied successfully. Wallpapers do not depend on reading the
    /// scheme.
    #[test]
    fn an_unreadable_scheme_does_not_fail_the_solar_cycle() {
        let dir = scratch("solar_unreadable");
        let applier = ColorSchemeApplier::new(UnreadableScheme, &dir);
        let now = night();
        let position = position();
        let solar_position = SolarPosition::new(&position, &now.assume_utc());

        applier
            .update_color_scheme_with_power(&config(), &now, &position, &solar_position, false)
            .expect("a scheme read failure must not fail the wallpaper cycle");

        let _ = fs::remove_dir_all(&dir);
    }

    /// The battery wallpaper cycle has to honour the same pause, or "do not switch"
    /// would only hold while on AC.
    #[test]
    fn a_pause_also_holds_the_battery_override() {
        let dir = scratch("battery");
        let applier = ColorSchemeApplier::new(ControlledScheme::showing(ColorScheme::Light), &dir);
        applier.pin_now(night().timestamp());
        pause_for(&dir, PauseCause::External, 3_600);

        applier.apply_battery_scheme(&config(), &night()).unwrap();

        assert!(applier.color_scheme_provider.applied().is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    /// A failed pause write used to return "paused" anyway, leaving the baseline stale;
    /// the next cycle saw the same manual change, failed to write again and never
    /// applied the sun's scheme. The failure must instead let the normal cycle run.
    #[test]
    fn a_pause_that_cannot_be_written_does_not_disable_switching() {
        let dir = scratch("pause_write_failure");
        let state = dir.join("state_is_a_file");
        fs::write(&state, b"x").unwrap();
        let applier =
            ColorSchemeApplier::new(ControlledScheme::showing(ColorScheme::Light), &state);

        run(&applier, &night());
        assert_eq!(
            applier.color_scheme_provider.applied(),
            vec![ColorScheme::Dark]
        );

        applier
            .color_scheme_provider
            .switched_by_hand_to(ColorScheme::Light);
        run(&applier, &night());
        assert_eq!(
            applier.color_scheme_provider.applied(),
            vec![ColorScheme::Dark, ColorScheme::Dark],
            "an unrecorded manual change must not disable automatic switching"
        );

        run(&applier, &night());
        assert_eq!(
            applier.color_scheme_provider.applied(),
            vec![ColorScheme::Dark, ColorScheme::Dark],
            "with the baseline advanced the next cycle applies normally"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pause_write_failure_warnings_are_rate_limited() {
        assert!(pause_write_failure_is_due(None, 1_000));
        assert!(!pause_write_failure_is_due(Some(1_000), 1_000));
        assert!(!pause_write_failure_is_due(Some(1_000), 1_299));
        assert!(pause_write_failure_is_due(Some(1_000), 1_300));
        // A clock that jumped backwards must not turn the warning into a flood.
        assert!(!pause_write_failure_is_due(Some(2_000), 1_000));
    }

    /// A continuous failure streak must warn again every five minutes: the timestamp may
    /// only advance on an actual report, not on the 15 s attempts that were suppressed.
    #[test]
    fn a_failing_pause_write_is_reported_again_after_the_interval() {
        let dir = scratch("pause_write_interval");
        let applier = ColorSchemeApplier::new(ControlledScheme::showing(ColorScheme::Light), &dir);

        assert!(applier.record_pause_write_failure(1_000));
        assert!(!applier.record_pause_write_failure(1_015));
        assert!(!applier.record_pause_write_failure(1_299));
        assert!(applier.record_pause_write_failure(1_300));
        assert!(!applier.record_pause_write_failure(1_315));
        assert!(applier.record_pause_write_failure(1_600));

        let _ = fs::remove_dir_all(&dir);
    }

    fn replace_with_a_fresh_pause(dir: &std::path::Path) {
        color_scheme_pause::write_to(
            dir,
            &ColorSchemePause::for_seconds(
                night().timestamp(),
                color_scheme_pause::PAUSE_SECONDS,
                PauseCause::Manual,
            ),
        )
        .unwrap();
    }

    /// Between reading a pause to expire it and clearing it, the settings window can
    /// write a new pause. The conditional clear must leave it alone, and the cycle must
    /// judge the new pause rather than switch the scheme while it is in force.
    #[test]
    fn a_new_pause_written_while_the_old_one_expires_is_kept() {
        let dir = scratch("pause_clear_race");
        let applier = ColorSchemeApplier::new(ControlledScheme::showing(ColorScheme::Light), &dir);
        applier.pin_now(night().timestamp());
        color_scheme_pause::write_to(
            &dir,
            &ColorSchemePause::for_seconds(night().timestamp() - 60, 60, PauseCause::External),
        )
        .unwrap();
        applier
            .before_pause_clear
            .set(Some(replace_with_a_fresh_pause));

        run(&applier, &night());
        assert!(
            applier.color_scheme_provider.applied().is_empty(),
            "the pause written during expiry must keep the cycle from switching"
        );
        let pause = color_scheme_pause::read_from(&dir)
            .unwrap()
            .expect("the fresh pause must not be deleted");
        assert_eq!(pause.cause, PauseCause::Manual);
        assert!(pause.is_active(night().timestamp()));

        let _ = fs::remove_dir_all(&dir);
    }
}
