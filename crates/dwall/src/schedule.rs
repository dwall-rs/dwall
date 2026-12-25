//! When the sun next changes what the daemon would do.
//!
//! The daemon used to recompute everything every `interval` seconds, which meant a
//! frame switch (and a light/dark switch) could be up to a whole interval late — ten
//! minutes for a configuration with `interval = 600`. This module answers the narrower
//! question "when does the answer next change?", so the loop can sleep exactly until
//! then and keep the interval only as the period after which it recomputes anyway.
//!
//! The search evaluates the daemon's own output function, and the cycle evaluates the
//! same one: a schedule that disagreed with the cycle would be worse than no schedule
//! at all.

use std::time::Duration;

use time::OffsetDateTime;

use std::collections::HashMap;
use std::rc::Rc;

use crate::color_scheme::{ColorScheme, ColorSchemeApplier, ColorSchemeProvider};
use crate::config::Config;
use crate::monitor::monitor_targets;
use crate::platform::DisplayMonitor;
use crate::solar::{Position, SolarPosition};
use crate::theme::{ThemeData, get_theme_directory_path, load_cached_theme_data};

/// How coarsely the search looks for a change before narrowing it down.
///
/// Changes closer together than this can be skipped, which is deliberate: the finest
/// themes switch frames as often as every fifteen seconds, and waking for a frame that
/// lasts less than half a minute would cost more than it shows.
pub(crate) const SCAN_STEP: Duration = Duration::from_secs(30);

/// The wait returned when the decision changes immediately.
///
/// A whole second, because the alternative is a loop that runs the cycle, finds the
/// change is still "now", and runs it again.
pub(crate) const MIN_WAIT: Duration = Duration::from_secs(1);

/// The time until `state` first differs from its value at `now`, within `horizon`.
///
/// `state` returns `None` when it cannot be evaluated at all (a missing theme, a
/// provider error); the search then gives up instead of guessing, and the caller falls
/// back to its plain interval.
///
/// The result is exact to the second when the decision changes once per scan step or
/// more slowly. Two changes inside one step cancel out — see [`SCAN_STEP`].
pub(crate) fn next_change<T, F>(
    now: &OffsetDateTime,
    horizon: Duration,
    state: F,
) -> Option<Duration>
where
    T: PartialEq,
    F: FnMut(&OffsetDateTime) -> Option<T>,
{
    next_change_with_step(now, horizon, SCAN_STEP, state)
}

/// [`next_change`] with an explicit scan step, so a test can pin the resolution.
pub(crate) fn next_change_with_step<T, F>(
    now: &OffsetDateTime,
    horizon: Duration,
    step: Duration,
    mut state: F,
) -> Option<Duration>
where
    T: PartialEq,
    F: FnMut(&OffsetDateTime) -> Option<T>,
{
    let horizon_seconds = horizon.as_secs();

    if horizon_seconds == 0 {
        return None;
    }

    let step_seconds = step.as_secs().max(1);
    let unchanged = state(now)?;
    let mut offset = 0;

    while offset < horizon_seconds {
        let next_offset = (offset + step_seconds).min(horizon_seconds);
        let at = now.add_seconds(next_offset).ok()?;
        let current = state(&at)?;

        if current != unchanged {
            // Narrow the step down to the second. `unchanged` is the value everything
            // below `low` still has, so this converges on the first change even when
            // the state changes again later inside the same step — but not when it
            // returns to `unchanged` before the step ends, which is the miss described
            // on `SCAN_STEP`.
            let mut low = offset;
            let mut high = next_offset;

            while high - low > 1 {
                let middle = low + (high - low) / 2;
                let at_middle = now.add_seconds(middle).ok()?;

                if state(&at_middle)? == unchanged {
                    low = middle;
                } else {
                    high = middle;
                }
            }

            return Some(Duration::from_secs(high));
        }

        offset = next_offset;
    }

    None
}

/// The themes the schedule probe will read, resolved once per probe.
///
/// Resolving a theme canonicalizes its directory and stats the manifest, and the
/// search evaluates the output a few thousand times — once per 30 seconds of the
/// horizon. Doing that inside the probe made one schedule several thousand trips to
/// the filesystem for an answer that cannot change between two probe instants.
///
/// The result may be empty: a configuration that names no wallpaper still has the
/// light/dark switch to schedule, and answering `None` there dropped it back to the
/// configured interval.
pub(crate) fn probe_targets(
    config: &Config,
    monitors: &HashMap<String, DisplayMonitor>,
) -> Vec<Rc<ThemeData>> {
    // One unreadable theme must not disable the schedule for the monitors that are
    // fine: a single deleted theme making the whole probe empty would delay every frame
    // switch on every other display until the configured interval.
    monitor_targets(config.monitor_specific_wallpapers(), monitors)
        .filter_map(|(monitor_id, theme_id)| {
            let (theme_dir, _) = get_theme_directory_path(config, theme_id);

            match load_cached_theme_data(&theme_dir) {
                Ok(data) => Some(data),
                Err(e) => {
                    debug!(
                        error = %e,
                        monitor_id = monitor_id,
                        theme_id = theme_id,
                        "Skipping an unreadable theme in the schedule probe"
                    );
                    None
                }
            }
        })
        .collect()
}

/// The image index every configured monitor would show at `solar_position`.
///
/// Read-only: nothing is applied, and the selection goes through the same
/// [`FrameIndex`](crate::wallpaper::FrameIndex) the cycle uses. `None` means the
/// question cannot be answered right now (a theme directory that moved, a monitor
/// list that could not be read) — the caller then falls back to its plain interval
/// instead of guessing.
fn images_at(targets: &[Rc<ThemeData>], solar_position: &SolarPosition) -> Option<Vec<u8>> {
    targets
        .iter()
        .map(|theme_data| {
            theme_data
                .frames
                .find_closest_image(solar_position.altitude(), solar_position.azimuth())
        })
        .collect()
}

/// The daemon's output at `at`, as one comparable value.
///
/// Kept separate from the search so the schedule can be compared against a
/// second-by-second scan of the very same function — the search must find the first
/// change of *this* state, not of a re-implementation of it.
pub(crate) fn output_at<C: ColorSchemeProvider>(
    position: &Position,
    at: &OffsetDateTime,
    current_scheme: Option<ColorScheme>,
    targets: &[Rc<ThemeData>],
    color_scheme_applier: &ColorSchemeApplier<C>,
) -> Option<(Vec<u8>, Option<ColorScheme>)> {
    let solar_position = SolarPosition::new(position, &at.assume_utc());
    let images = images_at(targets, &solar_position)?;

    let scheme = current_scheme.map(|current_scheme| {
        color_scheme_applier.scheme_at(at, position, &solar_position, current_scheme)
    });

    Some((images, scheme))
}

/// How long until the daemon's output would change, within `horizon`.
///
/// "Output" is both what the monitors show and the light/dark scheme, combined into
/// one state so the loop wakes for whichever comes first. `None` when nothing changes
/// inside the window, or when the state cannot be evaluated; the caller keeps its
/// interval, so a missing answer only costs precision.
pub(crate) fn next_event_within<C: ColorSchemeProvider>(
    now_local: &OffsetDateTime,
    horizon: Duration,
    position: &Position,
    current_scheme: Option<ColorScheme>,
    targets: &[Rc<ThemeData>],
    color_scheme_applier: &ColorSchemeApplier<C>,
) -> Option<Duration> {
    next_change(now_local, horizon, |at| {
        output_at(position, at, current_scheme, targets, color_scheme_applier)
    })
}

#[cfg(test)]
mod tests {
    use time::Month;

    use super::*;

    /// The instant the searches below start from. The offset only has to be
    /// consistent: the search works on differences.
    fn start() -> OffsetDateTime {
        OffsetDateTime::new(
            2026,
            Month::March,
            20,
            8,
            0,
            0,
            "+08:00".parse().expect("a fixed offset"),
        )
        .expect("a valid local time")
    }

    /// A decision that switches on at a fixed offset from the start of the search.
    fn switches_on_at(seconds: u64) -> impl FnMut(&OffsetDateTime) -> Option<bool> {
        let base = start().timestamp();

        move |at: &OffsetDateTime| Some(at.timestamp().saturating_sub(base) >= seconds)
    }

    #[test]
    fn finds_the_first_change_within_the_horizon() {
        let found = next_change(&start(), Duration::from_secs(600), switches_on_at(100));

        assert_eq!(found, Some(Duration::from_secs(100)));
    }

    #[test]
    fn narrows_the_change_down_to_the_second() {
        let found = next_change(&start(), Duration::from_secs(600), switches_on_at(137));

        assert_eq!(found, Some(Duration::from_secs(137)));
    }

    #[test]
    fn returns_nothing_when_the_decision_never_changes() {
        let found = next_change(&start(), Duration::from_secs(3600), |_| Some(false));

        assert_eq!(found, None);
    }

    #[test]
    fn returns_nothing_when_the_change_lands_past_the_horizon() {
        let found = next_change(&start(), Duration::from_secs(60), switches_on_at(3600));

        assert_eq!(found, None);
    }

    #[test]
    fn returns_nothing_when_the_decision_cannot_be_evaluated() {
        let found = next_change(
            &start(),
            Duration::from_secs(600),
            |_: &OffsetDateTime| -> Option<bool> { None },
        );

        assert_eq!(found, None);
    }

    #[test]
    fn gives_up_when_evaluating_a_later_instant_fails() {
        let mut calls = 0;

        let found = next_change(&start(), Duration::from_secs(600), move |_| {
            calls += 1;
            (calls <= 1).then_some(false)
        });

        assert_eq!(found, None);
    }

    /// A change and a recovery inside one scan step cancel out: this is the resolution
    /// the schedule accepts rather than searching every second of the horizon.
    #[test]
    fn a_change_that_recovers_inside_one_step_is_not_reported() {
        let start = start();
        let base = start.timestamp();
        let found = next_change_with_step(
            &start,
            Duration::from_secs(600),
            Duration::from_secs(30),
            move |at: &OffsetDateTime| {
                let elapsed = at.timestamp().saturating_sub(base);
                Some((40..60).contains(&elapsed))
            },
        );

        assert_eq!(found, None);
    }

    /// The second change after a recovery *is* found, and it is the first one after the
    /// step that still contains one.
    #[test]
    fn a_recovery_is_looked_past_to_the_next_change() {
        let start = start();
        let base = start.timestamp();
        let found = next_change_with_step(
            &start,
            Duration::from_secs(600),
            Duration::from_secs(30),
            move |at: &OffsetDateTime| {
                let elapsed = at.timestamp().saturating_sub(base);
                Some((40..60).contains(&elapsed) || elapsed >= 200)
            },
        );

        assert_eq!(found, Some(Duration::from_secs(200)));
    }

    #[test]
    fn a_zero_horizon_never_reports_a_change() {
        assert_eq!(next_change(&start(), Duration::ZERO, |_| Some(true)), None);
    }

    /// The wait is never zero: the loop would otherwise run its cycle again immediately.
    #[test]
    fn the_wait_is_never_shorter_than_a_second() {
        let start = start();
        let base = start.timestamp();
        let found = next_change_with_step(
            &start,
            Duration::from_secs(60),
            Duration::from_secs(1),
            move |at: &OffsetDateTime| {
                let elapsed = at.timestamp().saturating_sub(base);
                Some(elapsed >= 1)
            },
        );

        assert_eq!(found, Some(Duration::from_secs(1)));
        assert!(found.unwrap() >= MIN_WAIT);
    }

    /// A zero step would make the scan revisit the same instant forever; it is forced
    /// to one second, the finest resolution the search can express.
    #[test]
    fn a_zero_step_is_forced_to_one_second() {
        let start = start();
        let base = start.timestamp();
        let found = next_change_with_step(
            &start,
            Duration::from_secs(60),
            Duration::ZERO,
            move |at: &OffsetDateTime| Some(at.timestamp().saturating_sub(base) >= 1),
        );

        assert_eq!(found, Some(Duration::from_secs(1)));
    }

    /// The horizon is inclusive: a decision that changes at exactly the horizon is
    /// still reported, not dropped as "past it".
    #[test]
    fn a_change_exactly_on_the_horizon_is_found() {
        let found = next_change(&start(), Duration::from_secs(60), switches_on_at(60));

        assert_eq!(found, Some(Duration::from_secs(60)));
    }
}
