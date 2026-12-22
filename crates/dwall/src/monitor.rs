//! Monitor enumeration abstraction.

use std::collections::HashMap;
use std::rc::Rc;

use crate::DwallResult;
use crate::config::MonitorSpecificWallpapers;
use crate::platform::DisplayMonitor;

/// One snapshot of the attached monitors, keyed by device path.
///
/// Shared rather than handed out by value: the daemon asks for the list several times
/// per cycle — the cycle itself, the wallpaper setter once per monitor, and every
/// schedule probe — and a clone copied every device path twice (the key and the
/// monitor's own field) on each of those calls.
pub type MonitorSnapshot = Rc<HashMap<String, DisplayMonitor>>;

/// Trait for providing monitor/display information.
///
/// Implemented by the platform display backend (Windows display config APIs).
pub trait MonitorProvider {
    /// The monitors as of the last refresh, shared with the caller.
    fn get_monitors(&self) -> DwallResult<MonitorSnapshot>;

    /// Forces a refresh of monitor information.
    fn refresh_monitors(&self) -> DwallResult<MonitorSnapshot>;

    /// Detects if monitor configuration has changed since last check
    fn has_configuration_changed(&self) -> DwallResult<bool>;
}

/// The (monitor, theme) pairs a cycle should apply, in monitor order.
///
/// A HashMap has no order, so the displays are sorted by the position the system
/// enumerated them in (the device path breaks a tie). The cycle then applies them and
/// the lock screen picks the first successful theme from the same order on every run.
pub(crate) fn monitor_targets<'a>(
    configs: Option<&'a MonitorSpecificWallpapers>,
    monitors: &'a HashMap<String, DisplayMonitor>,
) -> impl Iterator<Item = (&'a str, &'a str)> + 'a {
    let mut ordered: Vec<(&String, &DisplayMonitor)> = monitors.iter().collect();
    ordered.sort_by(|(left_id, left), (right_id, right)| {
        left.position_index()
            .cmp(&right.position_index())
            .then_with(|| left_id.cmp(right_id))
    });

    ordered.into_iter().filter_map(move |(monitor_id, _)| {
        let Some(theme_id) = configs.and_then(|configs| configs.get(monitor_id)) else {
            debug!(monitor_id = monitor_id, "No theme config, skipping");
            return None;
        };

        debug!(
            monitor_id = monitor_id,
            theme_id = theme_id,
            "Processing wallpaper for monitor"
        );

        Some((monitor_id.as_str(), theme_id.as_str()))
    })
}
