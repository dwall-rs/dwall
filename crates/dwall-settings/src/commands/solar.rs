//! Solar position commands

use dwall::{
    GeographicPositionProvider, SharedCache, SolarPosition, config::PositionSource,
    platform::Positioner,
};
use time::UtcDateTime;

use crate::error::DwallSettingsResult;

/// Sample interval for the diurnal sun path (10 minutes).
const PATH_SAMPLE_SECONDS: u64 = 10 * 60;
const DAY_SECONDS: u64 = 24 * 60 * 60;

/// The position cache these commands share.
///
/// They run through `spawn_blocking`, and the pool keeps a worker alive between
/// tasks. The default cache is per thread, so each worker would answer from its own
/// copy: one reading could be reported as two different positions at the same moment,
/// and a worker that read a bad location would keep serving it for the whole window —
/// while the next request, landing elsewhere, looked correct. One process-wide cache
/// removes that difference without touching the daemon, whose single-threaded slot is
/// right for it.
fn shared_position_cache() -> std::sync::Arc<SharedCache> {
    static CACHE: std::sync::OnceLock<std::sync::Arc<SharedCache>> = std::sync::OnceLock::new();
    std::sync::Arc::clone(CACHE.get_or_init(|| std::sync::Arc::new(SharedCache::new())))
}

/// Runs off the main thread: reading the current position blocks on the WinRT
/// geolocation request (and may show the system permission prompt).
#[tauri::command]
pub async fn get_solar_position(
    position_source: PositionSource,
    timestamp: u64,
) -> DwallSettingsResult<SolarPosition> {
    tauri::async_runtime::spawn_blocking(move || -> DwallSettingsResult<SolarPosition> {
        let position_provider =
            GeographicPositionProvider::new(&position_source, Positioner::new())
                .with_shared_cache(shared_position_cache());
        let position = position_provider.get_current_position()?;
        let date_time = UtcDateTime::from_timestamp(timestamp);
        Ok(SolarPosition::new(&position, &date_time))
    })
    .await
    .map_err(|e| crate::error::DwallSettingsError::Other(e.to_string()))?
}

/// The coordinates a sun-path sample was computed from.
///
/// Reported beside the path rather than fetched separately: the automatic source
/// resolves a coordinate per call, and a second call could be served by another
/// worker with a different reading, which would describe a path the user is not
/// looking at. Coordinates are personal data and stay out of the log stream, so this
/// is the only place the window can show which position it actually used.
#[cfg_attr(feature = "typegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "typegen", ts(export))]
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PathSource {
    latitude: f64,
    longitude: f64,
    /// Whether these are the user's own numbers rather than a location reading.
    automatic: bool,
}

/// A day of apparent solar positions, and the coordinates they describe.
#[cfg_attr(feature = "typegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "typegen", ts(export))]
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SolarPath {
    /// Samples from `timestamp - 12h` to `timestamp + 12h`.
    samples: Vec<SolarPosition>,
    /// The position every sample was computed from.
    source: PathSource,
}

/// Apparent solar positions sampled over a full day, centred on `timestamp`.
///
/// Used to draw the diurnal sun-trajectory preview: unlike a theme's
/// `solar.json` (which holds the wallpaper keyframes), this is the real path
/// for the observer's location and date, so it always forms a smooth 24-hour curve.
///
/// The coordinates come back with it so the panel can show which position it drew:
/// an occasional wrong sun path has been reported, and the reading is the only way to
/// tell a bad location from a bad calculation.
#[tauri::command]
pub async fn get_solar_path(
    position_source: PositionSource,
    timestamp: u64,
) -> DwallSettingsResult<SolarPath> {
    // Kept so the reply can say whether the position was read or configured.
    let automatic = matches!(position_source, PositionSource::Automatic { .. });

    tauri::async_runtime::spawn_blocking(move || -> DwallSettingsResult<SolarPath> {
        let position_provider =
            GeographicPositionProvider::new(&position_source, Positioner::new())
                .with_shared_cache(shared_position_cache());
        let position = position_provider.get_current_position()?;

        let start = timestamp.saturating_sub(DAY_SECONDS / 2);
        let samples = (0..=DAY_SECONDS / PATH_SAMPLE_SECONDS)
            .map(|i| {
                let date_time = UtcDateTime::from_timestamp(start + i * PATH_SAMPLE_SECONDS);
                SolarPosition::new(&position, &date_time)
            })
            .collect();

        Ok(SolarPath {
            samples,
            source: PathSource {
                latitude: position.latitude(),
                longitude: position.longitude(),
                automatic,
            },
        })
    })
    .await
    .map_err(|e| crate::error::DwallSettingsError::Other(e.to_string()))?
}
