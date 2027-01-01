//! Automatic light/dark color scheme switching at sunrise and sunset.

use std::cell::Cell;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use time::{OffsetDateTime, UtcDateTime};

use crate::color_scheme_pause::{self, ColorSchemePause, PauseCause};
use crate::config::Config;
use crate::error::DwallResult;
use crate::solar::SolarPosition;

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

// ── Sunrise and sunset ──────────────────────────────────────────────────────

/// Geometric altitude of the sun's centre at sunrise and sunset (degrees).
///
/// This is the NOAA/USNO standard sunrise/sunset definition: the sun's upper limb
/// is tangent to the horizon when its centre's *geometric* altitude is −50′
/// (34′ mean atmospheric refraction at the horizon + 16′ mean solar semidiameter).
/// It is a convention for a sea-level observer under average conditions, not an
/// exact astronomical instant; real refraction (weather, pressure) and the observer's
/// horizon can move the visible sunrise by minutes.
///
/// `SolarPosition::altitude()` is *apparent* altitude and already includes this
/// model's atmospheric refraction. The decision therefore compares
/// `SolarPosition::geometric_altitude()` — the true altitude — against this constant
/// directly. Refraction is accounted for once: adding it again, or comparing the
/// apparent altitude with −0.833°, would move the switch by minutes.
///
/// The same line decides the applied scheme and the schedule's search for the next
/// change. It does not vary with latitude, date or time of day.
pub(crate) const SUNRISE_SUNSET_ALTITUDE_DEG: f64 = -0.833;

/// The scheme the sun calls for at a geometric altitude.
///
/// At or above the standard sunrise/sunset altitude the scheme is Light; below it,
/// Dark. There is no hysteresis, no latitude-dependent threshold and no clock-hour
/// rule. A day without a crossing (polar day or polar night) stays Light or Dark
/// for the same reason: the sun's altitude never changes side.
pub(crate) fn color_scheme_for_geometric_altitude(geometric_altitude: f64) -> ColorScheme {
    if geometric_altitude >= SUNRISE_SUNSET_ALTITUDE_DEG {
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
    /// Whether a pause has been seen or started and not yet seen to end.
    ///
    /// Set when a cycle sees an active pause, and when the cycle itself records an
    /// external change as a pause. The settings window's Resume button deletes the
    /// pause file behind the daemon's back; remembering that a pause existed lets the
    /// next cycle drop the pre-pause baseline before comparing schemes, otherwise the
    /// choice the user made during the pause would look like a fresh manual change
    /// and start another pause.
    pause_was_observed: Cell<bool>,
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
            pause_was_observed: Cell::new(false),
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

impl<T: ColorSchemeProvider> ColorSchemeApplier<T> {
    /// The scheme the sun calls for at `solar_position`.
    ///
    /// Split out of the applied path so the schedule can ask the same question about
    /// a future instant. Both the cycle and the schedule's look-ahead call this
    /// function, so they cannot disagree about when the next switch is due.
    pub(crate) fn scheme_at(&self, solar_position: &SolarPosition) -> ColorScheme {
        color_scheme_for_geometric_altitude(solar_position.geometric_altitude())
    }

    /// Applies the colour scheme for the current solar position, with battery state.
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
                sun_altitude = solar_position.geometric_altitude(),
                "Running on battery; forcing the dark color scheme"
            );
            ColorScheme::Dark
        } else {
            let solar_based_color_scheme = self.scheme_at(solar_position);

            debug!(
                color_scheme = ?solar_based_color_scheme,
                sun_altitude = solar_position.geometric_altitude(),
                "Automatically updating system color scheme at sunrise or sunset"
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
        // A pause this applier saw or started is over when the file is gone, whether
        // natural expiry cleared it or the settings window's Resume button deleted it. Drop
        // the pre-pause baseline before comparing the scheme again, or the choice the
        // user made during the pause would be read as a fresh manual change and start
        // another hour-long pause. Natural expiry and replacement flow into the same
        // flag once the old pause is cleared.
        let mut pause_ended = self.pause_was_observed.get();

        loop {
            let pause = match color_scheme_pause::read_from(&self.state_dir) {
                Ok(Some(pause)) => pause,
                Ok(None) => {
                    if pause_ended {
                        self.finish_pause();
                    }
                    return false;
                }
                Err(e) => {
                    warn!(
                        error = %e,
                        "Failed to read the colour-scheme pause; automatic switching goes on"
                    );
                    if pause_ended {
                        self.finish_pause();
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
                    self.pause_was_observed.set(true);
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
                    pause_ended = true;
                    continue;
                }
                Err(e) => {
                    warn!(error = %e, "Failed to clear the expired colour-scheme pause");
                    self.finish_pause();
                    return false;
                }
            }
        }
    }

    /// Ends a pause and forgets the scheme baseline it was protecting.
    ///
    /// After any pause the system scheme may legitimately differ from what this applier
    /// last wrote (the user picked it while switching was paused). Keeping that old
    /// baseline would make the first resumed cycle mistake the difference for a fresh
    /// manual change and write another pause.
    fn finish_pause(&self) {
        self.last_applied.set(None);
        self.pause_was_observed.set(false);
        info!("Colour-scheme pause ended; automatic switching resumes");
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
                // The user can hit Resume before the next cycle sees this file; the
                // applier still has to know a pause happened so that cycle clears the
                // baseline instead of misreading the user's choice as a fresh change.
                self.pause_was_observed.set(true);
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
    use crate::solar::Position;

    fn position(latitude: f64, longitude: f64) -> Position {
        Position::from_raw_position(latitude, longitude, 0.0)
    }

    fn scheme_at_time(latitude: f64, longitude: f64, time: OffsetDateTime) -> ColorScheme {
        let sun = SolarPosition::new(&position(latitude, longitude), &time.assume_utc());
        color_scheme_for_geometric_altitude(sun.geometric_altitude())
    }

    fn local_time(
        month: Month,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
        offset: &str,
    ) -> OffsetDateTime {
        OffsetDateTime::new(
            2026,
            month,
            day,
            hour,
            minute,
            second,
            offset.parse().expect("a valid UTC offset"),
        )
        .expect("a valid local time")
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

    // ── The sunrise/sunset threshold ────────────────────────────────────────

    #[test]
    fn the_threshold_is_the_noaa_standard_geometric_centre_altitude() {
        // 50′ = 34′ mean refraction at the horizon + 16′ mean solar semidiameter.
        // At or above it the sun's upper limb is visible; below it the upper limb is
        // down. The boundary belongs to the light side.
        assert_eq!(SUNRISE_SUNSET_ALTITUDE_DEG, -0.833);
        assert_eq!(
            color_scheme_for_geometric_altitude(SUNRISE_SUNSET_ALTITUDE_DEG),
            ColorScheme::Light
        );
        assert_eq!(
            color_scheme_for_geometric_altitude(SUNRISE_SUNSET_ALTITUDE_DEG - 0.001),
            ColorScheme::Dark
        );
        assert_eq!(
            color_scheme_for_geometric_altitude(SUNRISE_SUNSET_ALTITUDE_DEG + 0.001),
            ColorScheme::Light
        );
        assert_eq!(
            color_scheme_for_geometric_altitude(35.0),
            ColorScheme::Light
        );
        assert_eq!(
            color_scheme_for_geometric_altitude(-35.0),
            ColorScheme::Dark
        );
    }

    /// −0.833° is a *geometric* centre altitude. SolarPosition::altitude() is
    /// apparent and already includes this model's refraction, so comparing it with
    /// the same threshold would switch before the actual sunrise.
    #[test]
    fn the_decision_compares_true_altitude_not_the_apparent_altitude() {
        // Beijing, 36 seconds before its standard sunrise on 2026-03-20.
        let time = local_time(Month::March, 20, 6, 18, 0, "+08:00");
        let sun = SolarPosition::new(&position(39.9042, 116.4074), &time.assume_utc());

        assert!(
            sun.geometric_altitude() < SUNRISE_SUNSET_ALTITUDE_DEG,
            "the true sun is still below the standard sunrise altitude: {}",
            sun.geometric_altitude()
        );
        assert!(
            sun.altitude() > SUNRISE_SUNSET_ALTITUDE_DEG,
            "the apparent altitude is already above it: comparing that would switch early"
        );
        assert_eq!(
            color_scheme_for_geometric_altitude(sun.geometric_altitude()),
            ColorScheme::Dark
        );
    }

    /// The decision depends on the instant's solar geometry only: the same UTC
    /// instant written in another timezone offset is the same point in time.
    #[test]
    fn the_same_instant_in_two_timezones_gets_the_same_scheme() {
        let beijing = local_time(Month::March, 20, 6, 18, 0, "+08:00");
        let utc = local_time(Month::March, 19, 22, 18, 0, "+00:00");
        assert_eq!(
            beijing.assume_utc().timestamp(),
            utc.assume_utc().timestamp()
        );

        let from_beijing = SolarPosition::new(&position(39.9042, 116.4074), &beijing.assume_utc());
        let from_utc = SolarPosition::new(&position(39.9042, 116.4074), &utc.assume_utc());

        assert_eq!(
            from_beijing.geometric_altitude(),
            from_utc.geometric_altitude()
        );
        assert_eq!(
            color_scheme_for_geometric_altitude(from_beijing.geometric_altitude()),
            color_scheme_for_geometric_altitude(from_utc.geometric_altitude()),
        );
    }

    // ── Regions: crossing the standard sunrise/sunset line ──────────────────

    struct Region {
        name: &'static str,
        latitude: f64,
        longitude: f64,
        offset: &'static str,
        month: Month,
        day: u8,
        sunrise: (u8, u8, u8),
        sunset: (u8, u8, u8),
    }

    fn region_time(region: &Region, (hour, minute, second): (u8, u8, u8)) -> OffsetDateTime {
        local_time(
            region.month,
            region.day,
            hour,
            minute,
            second,
            region.offset,
        )
    }

    /// One row per band and hemisphere: equator, tropics, northern and southern
    /// mid-latitudes, the arctic circle, the high arctic and Antarctica.
    ///
    /// The golden sunrise/sunset times are the instants when the geometric centre
    /// reaches −0.833° for these coordinates on 2026-03-20 (local date), refined
    /// by bisection to the nearest second. The 0.03° tolerance allows for that
    /// rounding and for arithmetic differences in the solar model.
    #[test]
    fn regions_switch_at_the_standard_sunrise_and_sunset() {
        let regions = [
            Region {
                name: "Quito (equator)",
                latitude: -0.1807,
                longitude: -78.4678,
                offset: "-05:00",
                month: Month::March,
                day: 20,
                sunrise: (6, 18, 2),
                sunset: (18, 24, 33),
            },
            Region {
                name: "Singapore (tropics)",
                latitude: 1.3521,
                longitude: 103.8198,
                offset: "+08:00",
                month: Month::March,
                day: 20,
                sunrise: (7, 9, 3),
                sunset: (19, 15, 33),
            },
            Region {
                name: "Beijing (northern mid-latitude)",
                latitude: 39.9042,
                longitude: 116.4074,
                offset: "+08:00",
                month: Month::March,
                day: 20,
                sunrise: (6, 18, 36),
                sunset: (18, 26, 0),
            },
            Region {
                name: "London (northern mid-latitude)",
                latitude: 51.5074,
                longitude: -0.1278,
                offset: "+00:00",
                month: Month::March,
                day: 20,
                sunrise: (6, 3, 26),
                sunset: (18, 13, 36),
            },
            Region {
                name: "Reykjavik (high north)",
                latitude: 64.1466,
                longitude: -21.9426,
                offset: "+00:00",
                month: Month::March,
                day: 20,
                sunrise: (7, 28, 38),
                sunset: (19, 43, 32),
            },
            Region {
                name: "Tromso (arctic)",
                latitude: 69.6492,
                longitude: 18.9553,
                offset: "+01:00",
                month: Month::March,
                day: 20,
                sunrise: (5, 43, 56),
                sunset: (18, 1, 38),
            },
            Region {
                name: "Longyearbyen (Svalbard)",
                latitude: 78.2232,
                longitude: 15.6469,
                offset: "+01:00",
                month: Month::March,
                day: 20,
                sunrise: (5, 51, 43),
                sunset: (18, 22, 4),
            },
            Region {
                name: "Alert (high arctic)",
                latitude: 82.5018,
                longitude: -62.3481,
                offset: "-04:00",
                month: Month::March,
                day: 20,
                sunrise: (5, 53, 39),
                sunset: (18, 46, 29),
            },
            Region {
                name: "New York (northern mid-latitude, DST)",
                latitude: 40.7128,
                longitude: -74.006,
                offset: "-04:00",
                month: Month::March,
                day: 20,
                sunrise: (6, 59, 20),
                sunset: (19, 8, 16),
            },
            Region {
                name: "Tokyo (northern mid-latitude)",
                latitude: 35.6762,
                longitude: 139.6503,
                offset: "+09:00",
                month: Month::March,
                day: 20,
                sunrise: (5, 45, 49),
                sunset: (17, 52, 46),
            },
            Region {
                name: "Cape Town (southern mid-latitude)",
                latitude: -33.9249,
                longitude: 18.4241,
                offset: "+02:00",
                month: Month::March,
                day: 20,
                sunrise: (6, 49, 26),
                sunset: (18, 57, 38),
            },
            Region {
                name: "Sydney (southern mid-latitude)",
                latitude: -33.8688,
                longitude: 151.2093,
                offset: "+11:00",
                month: Month::March,
                day: 20,
                sunrise: (6, 58, 2),
                sunset: (19, 7, 0),
            },
            Region {
                name: "Auckland (southern mid-latitude)",
                latitude: -36.8485,
                longitude: 174.7633,
                offset: "+13:00",
                month: Month::March,
                day: 20,
                sunrise: (7, 23, 29),
                sunset: (19, 33, 3),
            },
            Region {
                name: "Ushuaia (southern high latitude)",
                latitude: -54.8019,
                longitude: -68.303,
                offset: "-03:00",
                month: Month::March,
                day: 20,
                sunrise: (7, 34, 34),
                sunset: (19, 45, 36),
            },
            Region {
                name: "McMurdo (Antarctic)",
                latitude: -77.8419,
                longitude: 166.6863,
                offset: "+13:00",
                month: Month::March,
                day: 20,
                sunrise: (7, 39, 2),
                sunset: (20, 18, 52),
            },
        ];

        for region in &regions {
            let at = |time: OffsetDateTime| scheme_at_time(region.latitude, region.longitude, time);
            let sunrise = region_time(region, region.sunrise);
            let sunset = region_time(region, region.sunset);

            assert_eq!(
                at(sunrise.sub_seconds(120).unwrap()),
                ColorScheme::Dark,
                "{}: still dark two minutes before sunrise",
                region.name
            );
            assert_eq!(
                at(sunrise.add_seconds(120).unwrap()),
                ColorScheme::Light,
                "{}: light two minutes after sunrise",
                region.name
            );
            assert_eq!(
                at(sunset.sub_seconds(120).unwrap()),
                ColorScheme::Light,
                "{}: still light two minutes before sunset",
                region.name
            );
            assert_eq!(
                at(sunset.add_seconds(120).unwrap()),
                ColorScheme::Dark,
                "{}: dark two minutes after sunset",
                region.name
            );
            assert_eq!(
                at(region_time(region, (12, 0, 0))),
                ColorScheme::Light,
                "{}: midday is light",
                region.name
            );
            assert_eq!(
                at(region_time(region, (0, 0, 0))),
                ColorScheme::Dark,
                "{}: local midnight is dark",
                region.name
            );

            let at_sunrise = SolarPosition::new(
                &position(region.latitude, region.longitude),
                &sunrise.assume_utc(),
            );
            assert!(
                (at_sunrise.geometric_altitude() - SUNRISE_SUNSET_ALTITUDE_DEG).abs() < 0.03,
                "{}: golden sunrise should sit on the threshold, got {}",
                region.name,
                at_sunrise.geometric_altitude()
            );

            let at_sunset = SolarPosition::new(
                &position(region.latitude, region.longitude),
                &sunset.assume_utc(),
            );
            assert!(
                (at_sunset.geometric_altitude() - SUNRISE_SUNSET_ALTITUDE_DEG).abs() < 0.03,
                "{}: golden sunset should sit on the threshold, got {}",
                region.name,
                at_sunset.geometric_altitude()
            );
        }
    }

    /// The crossing moves with the season, and the southern hemisphere is opposite
    /// to the north: the rule follows the sun rather than a calendar.
    #[test]
    fn sunrise_and_sunset_move_with_the_seasons() {
        // Beijing: June sunrise 04:45:59 / sunset 19:46:22; December 07:32:09 / 16:52:28.
        for (month, day, before_sunrise, after_sunrise, before_sunset, after_sunset) in [
            (
                Month::June,
                21,
                (4, 30, 0),
                (4, 50, 0),
                (19, 40, 0),
                (19, 50, 0),
            ),
            (
                Month::December,
                21,
                (7, 20, 0),
                (7, 40, 0),
                (16, 45, 0),
                (17, 0, 0),
            ),
        ] {
            for (time, expected) in [
                (before_sunrise, ColorScheme::Dark),
                (after_sunrise, ColorScheme::Light),
                (before_sunset, ColorScheme::Light),
                (after_sunset, ColorScheme::Dark),
            ] {
                let (hour, minute, second) = time;
                assert_eq!(
                    scheme_at_time(
                        39.9042,
                        116.4074,
                        local_time(month, day, hour, minute, second, "+08:00"),
                    ),
                    expected,
                    "Beijing {month:?} {day} at {time:?}"
                );
            }
        }

        // Sydney: June sunrise 06:59:59 / sunset 16:53:53 (+10:00); December
        // sunrise 05:40:40 / sunset 20:05:26 (+11:00).
        for (month, day, offset, before_sunrise, after_sunrise, before_sunset, after_sunset) in [
            (
                Month::June,
                21,
                "+10:00",
                (6, 50, 0),
                (7, 10, 0),
                (16, 45, 0),
                (17, 0, 0),
            ),
            (
                Month::December,
                21,
                "+11:00",
                (5, 30, 0),
                (5, 50, 0),
                (20, 0, 0),
                (20, 15, 0),
            ),
        ] {
            for (time, expected) in [
                (before_sunrise, ColorScheme::Dark),
                (after_sunrise, ColorScheme::Light),
                (before_sunset, ColorScheme::Light),
                (after_sunset, ColorScheme::Dark),
            ] {
                let (hour, minute, second) = time;
                assert_eq!(
                    scheme_at_time(
                        -33.8688,
                        151.2093,
                        local_time(month, day, hour, minute, second, offset),
                    ),
                    expected,
                    "Sydney {month:?} {day} at {time:?}"
                );
            }
        }
    }

    // ── Polar day and night ─────────────────────────────────────────────────

    #[test]
    fn polar_day_and_night_stay_light_or_dark_all_day_without_a_clock_rule() {
        let cases = [
            (
                "Longyearbyen in June",
                78.2232,
                15.6469,
                "+02:00",
                Month::June,
                21,
                ColorScheme::Light,
            ),
            (
                "Longyearbyen in December",
                78.2232,
                15.6469,
                "+01:00",
                Month::December,
                21,
                ColorScheme::Dark,
            ),
            (
                "Tromso in June",
                69.6492,
                18.9553,
                "+02:00",
                Month::June,
                21,
                ColorScheme::Light,
            ),
            (
                "Tromso in December",
                69.6492,
                18.9553,
                "+01:00",
                Month::December,
                21,
                ColorScheme::Dark,
            ),
            (
                "Alert in June",
                82.5018,
                -62.3481,
                "-04:00",
                Month::June,
                21,
                ColorScheme::Light,
            ),
            (
                "Alert in December",
                82.5018,
                -62.3481,
                "-04:00",
                Month::December,
                21,
                ColorScheme::Dark,
            ),
            (
                "McMurdo in December",
                -77.8419,
                166.6863,
                "+13:00",
                Month::December,
                21,
                ColorScheme::Light,
            ),
            (
                "McMurdo in June",
                -77.8419,
                166.6863,
                "+12:00",
                Month::June,
                21,
                ColorScheme::Dark,
            ),
        ];

        for (name, latitude, longitude, offset, month, day, expected) in cases {
            for hour in 0..24 {
                let time = local_time(month, day, hour, 0, 0, offset);
                let scheme = scheme_at_time(latitude, longitude, time);

                assert_eq!(scheme, expected, "{name}: hour {hour} local");
            }
        }

        // The old polar-night branch made midday light regardless of the sun for
        // 07:00–17:59. A sunrise/sunset rule has no such clock: Alert's December
        // noon is still polar night, and therefore dark.
        assert_eq!(
            scheme_at_time(
                82.5018,
                -62.3481,
                local_time(Month::December, 21, 12, 0, 0, "-04:00")
            ),
            ColorScheme::Dark
        );
    }

    /// Reykjavik's summer solstice is close enough to the polar circle that the
    /// sun does dip below the standard threshold for a short night: the old
    /// midnight-sun branch made this whole day light.
    #[test]
    fn a_high_latitude_summer_solstice_can_still_have_a_short_night() {
        let latitude = 64.1466;
        let longitude = -21.9426;

        assert_eq!(
            scheme_at_time(
                latitude,
                longitude,
                local_time(Month::June, 21, 0, 0, 0, "+00:00")
            ),
            ColorScheme::Light,
            "midnight is still light just after the late sunset"
        );
        assert_eq!(
            scheme_at_time(
                latitude,
                longitude,
                local_time(Month::June, 21, 0, 10, 0, "+00:00")
            ),
            ColorScheme::Dark,
            "the sun does dip below the threshold for a short night"
        );
        assert_eq!(
            scheme_at_time(
                latitude,
                longitude,
                local_time(Month::June, 21, 3, 0, 0, "+00:00")
            ),
            ColorScheme::Light,
            "and it is light again after the early sunrise"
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
    use crate::solar::Position;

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
            .update_color_scheme_with_power(&config(), now, &sun, on_battery)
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

    /// The settings window's Resume button deletes the pause file; it does not tell
    /// the daemon directly. The next cycle must apply the sun's scheme instead of
    /// treating the system scheme the user chose during the pause as a fresh manual
    /// change and starting another hour-long pause.
    #[test]
    fn deleting_an_external_pause_resumes_switching_without_pausing_again() {
        let dir = scratch("external_resume");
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
        assert!(
            color_scheme_pause::read_from(&dir).unwrap().is_some(),
            "the manual change starts the one-hour pause"
        );

        // What set_color_scheme_pause(0) does: no pause left, and no message to the
        // daemon that already applied its baseline.
        color_scheme_pause::clear_from(&dir).unwrap();
        run(&applier, &night());

        assert!(
            color_scheme_pause::read_from(&dir).unwrap().is_none(),
            "resuming must not write a new pause"
        );
        assert_eq!(
            applier.color_scheme_provider.applied(),
            vec![ColorScheme::Dark, ColorScheme::Dark],
            "the sun's scheme is applied again after Resume"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// The same resume, after at least one cycle has actually seen the external pause
    /// in force: the stored baseline has to be dropped on the resumed cycle too.
    #[test]
    fn deleting_a_pause_seen_in_force_resumes_without_pausing_again() {
        let dir = scratch("observed_resume");
        let applier = ColorSchemeApplier::new(ControlledScheme::showing(ColorScheme::Light), &dir);

        run(&applier, &night());
        applier
            .color_scheme_provider
            .switched_by_hand_to(ColorScheme::Light);
        run(&applier, &night());
        // A cycle while the pause is in force leaves the user's choice alone.
        run(&applier, &night());
        assert_eq!(
            applier.color_scheme_provider.applied(),
            vec![ColorScheme::Dark]
        );

        color_scheme_pause::clear_from(&dir).unwrap();
        run(&applier, &night());

        assert!(
            color_scheme_pause::read_from(&dir).unwrap().is_none(),
            "resuming must not write a new pause"
        );
        assert_eq!(
            applier.color_scheme_provider.applied(),
            vec![ColorScheme::Dark, ColorScheme::Dark],
            "the sun's scheme is applied again after Resume"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// A manual pause is written by the settings window, so the applier can only
    /// learn about it by observing it in force. Resume still has to drop the baseline
    /// set before the pause; otherwise the scheme chosen during the pause looks like a
    /// fresh manual change and starts another pause.
    #[test]
    fn resuming_a_manually_paused_cycle_resumes_without_pausing_again() {
        let dir = scratch("manual_resume");
        let applier = ColorSchemeApplier::new(ControlledScheme::showing(ColorScheme::Light), &dir);

        run(&applier, &night());
        assert_eq!(
            applier.color_scheme_provider.applied(),
            vec![ColorScheme::Dark]
        );

        // Written by the settings window, not by the applier; only the active-pause
        // branch of pause_in_force can record that a pause happened.
        pause_for(&dir, PauseCause::Manual, 3_600);
        applier
            .color_scheme_provider
            .switched_by_hand_to(ColorScheme::Light);
        run(&applier, &night());
        assert_eq!(
            applier.color_scheme_provider.applied(),
            vec![ColorScheme::Dark]
        );

        color_scheme_pause::clear_from(&dir).unwrap();
        run(&applier, &night());

        assert!(
            color_scheme_pause::read_from(&dir).unwrap().is_none(),
            "resuming must not write a new pause"
        );
        assert_eq!(
            applier.color_scheme_provider.applied(),
            vec![ColorScheme::Dark, ColorScheme::Dark],
            "the sun's scheme is applied again after Resume"
        );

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
        let solar_position = SolarPosition::new(&position(), &now.assume_utc());

        applier
            .update_color_scheme_with_power(&config(), &now, &solar_position, false)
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
