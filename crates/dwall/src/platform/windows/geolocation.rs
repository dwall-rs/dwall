//! Windows implementation of [`PositionProvider`] using the Geolocator API.

use std::time::Duration;

use windows::Devices::Geolocation::{GeolocationAccessStatus, Geolocator, PositionAccuracy};
use windows::Foundation::TimeSpan;

use crate::error::{DwallError, DwallResult};
use crate::solar::{GeolocationAccessError, Position, PositionProvider};

use super::async_operation::{self, AsyncWaitError};

/// `E_ACCESSDENIED`, which WinRT reports when location access is switched off for the
/// app (`HRESULT_FROM_WIN32(ERROR_ACCESS_DENIED)`).
const E_ACCESSDENIED: u32 = 0x8007_0005;

/// Classifies a Windows error at the geolocation boundary.
///
/// The daemon stops on "the user denied location", but a bare `E_ACCESSDENIED` from
/// any other API (a display call, a file) must not be mistaken for that decision. The
/// distinction is only available here, where the operation is known.
fn geolocation_error(error: windows::core::Error) -> DwallError {
    if error.code().0 as u32 == E_ACCESSDENIED {
        GeolocationAccessError::Denied.into()
    } else {
        DwallError::Windows(error)
    }
}

fn geolocation_wait_error(error: AsyncWaitError) -> DwallError {
    match error {
        AsyncWaitError::Failed(error) => geolocation_error(error),
        timeout => timeout.into(),
    }
}

/// Maximum acceptable age of a cached reading before a fresh sensor read is requested.
const MAX_GEOPOSITION_AGE: Duration = Duration::from_secs(60);

/// Upper bound on how long a reading may block the caller.
///
/// The WinRT overload used below enforces this budget inside the platform call (an
/// unresponsive location service returns a timeout instead of waiting for the
/// sensor), and the wait itself is bounded by the same value as a backstop.
const GEOPOSITION_TIMEOUT: Duration = Duration::from_secs(30);

/// Upper bound on waiting for the access-status request.
///
/// `RequestAccessAsync` has no platform-side budget of its own, so this wait is the
/// only thing keeping a hung broker from blocking the daemon.
const ACCESS_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Converts a [`Duration`] into a WinRT `TimeSpan` (100-nanosecond ticks).
fn time_span(duration: Duration) -> TimeSpan {
    // The cast saturates first: `as i64` wraps, so a duration above `i64::MAX` seconds
    // produced a negative Timespan and WinRT rejected it with E_INVALIDARG — an
    // overflow reported as an unrelated platform failure.
    let seconds = i64::try_from(duration.as_secs()).unwrap_or(i64::MAX);

    TimeSpan {
        // Saturating: a Duration can name more seconds than a TimeSpan holds, and this
        // process aborts on a panic, so an overflow here must not be one.
        Duration: seconds.saturating_mul(10_000_000),
    }
}

/// Helper function to handle Windows API errors with consistent logging
fn handle_windows_error<T, F>(operation: &str, f: F) -> DwallResult<T>
where
    F: FnOnce() -> windows::core::Result<T>,
{
    trace!("{}", operation);
    match f() {
        Ok(result) => {
            debug!("{} completed successfully", operation);
            Ok(result)
        }
        Err(e) => {
            error!(error = e, "{} failed", operation);
            Err(geolocation_error(e))
        }
    }
}

pub struct Positioner;

impl Positioner {
    pub fn new() -> Self {
        Self
    }
}

impl Default for Positioner {
    fn default() -> Self {
        Self::new()
    }
}

impl PositionProvider for Positioner {
    fn get_current_position(&self) -> DwallResult<Position> {
        // First check if we have permission to access location
        self.check_location_permission()?;

        // Initialize geolocator
        let geolocator = handle_windows_error("Initializing Geolocator", Geolocator::new)?;

        // Set accuracy to high
        handle_windows_error("Setting desired accuracy to High", || {
            geolocator.SetDesiredAccuracy(PositionAccuracy::High)
        })?;

        // Get geoposition with an explicit age/timeout budget instead of the
        // no-argument overload, which can block indefinitely.
        let operation = handle_windows_error("Getting geoposition asynchronously", || {
            geolocator.GetGeopositionAsyncWithAgeAndTimeout(
                time_span(MAX_GEOPOSITION_AGE),
                time_span(GEOPOSITION_TIMEOUT),
            )
        })?;

        let geoposition = async_operation::wait(&operation, GEOPOSITION_TIMEOUT)
            .inspect_err(|e| {
                error!(error = %e, "Failed to retrieve geoposition");
            })
            .map_err(geolocation_wait_error)?;

        // Extract coordinate
        let coordinate = handle_windows_error("Extracting coordinate from geoposition", || {
            geoposition.Coordinate()
        })?;

        // Extract point
        let point =
            handle_windows_error("Extracting point from coordinate", || coordinate.Point())?;

        // Extract position
        let position = handle_windows_error("Extracting position from point", || point.Position())?;

        // Create Position struct
        trace!("Creating Position struct with latitude and longitude...");
        let position =
            Position::from_raw_position(position.Latitude, position.Longitude, position.Altitude);

        // Coordinates are personal data and the log directory is one click away in
        // the settings UI, so they stay out of the default (info) log stream.
        debug!(
            latitude = position.latitude(),
            longitude = position.longitude(),
            altitude = position.altitude(),
            "Current geoposition"
        );
        Ok(position)
    }

    fn check_location_permission(&self) -> DwallResult<()> {
        let operation = handle_windows_error(
            "Requesting geolocation access permission",
            Geolocator::RequestAccessAsync,
        )?;

        let access_status = async_operation::wait(&operation, ACCESS_REQUEST_TIMEOUT)
            .inspect_err(|e| {
                error!(error = %e, "Failed to get access status");
            })
            .map_err(geolocation_wait_error)?;

        match access_status {
            GeolocationAccessStatus::Allowed => {
                debug!("Geolocation permission granted");
                Ok(())
            }
            GeolocationAccessStatus::Denied => {
                error!("{}", GeolocationAccessError::Denied);
                Err(GeolocationAccessError::Denied.into())
            }
            GeolocationAccessStatus::Unspecified => {
                error!("{}", GeolocationAccessError::Unspecified);
                Err(GeolocationAccessError::Unspecified.into())
            }
            // `GeolocationAccessStatus` is a struct with associated constants, so
            // this arm is reachable: a value this build does not know about must not
            // abort the daemon.
            other => {
                warn!(
                    status = other.0,
                    "Unexpected geolocation access status, treating it as unspecified"
                );
                Err(GeolocationAccessError::Unspecified.into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_access_denied_hresult_is_a_denied_location() {
        let error = geolocation_error(windows::core::Error::from_hresult(
            windows::core::HRESULT::from_win32(5),
        ));

        assert!(matches!(
            error,
            DwallError::GeolocationAccess(GeolocationAccessError::Denied)
        ));
        assert!(error.location_unavailable());
    }

    #[test]
    fn another_windows_error_is_not_a_denied_location() {
        let error = geolocation_error(windows::core::Error::from_hresult(
            windows::core::HRESULT::from_win32(1053),
        ));

        assert!(matches!(error, DwallError::Windows(_)));
        assert!(!error.location_unavailable());
    }

    /// WinRT's `TimeSpan` counts 100-nanosecond ticks, and the two budgets the module
    /// hands it are whole seconds.
    #[test]
    fn time_span_converts_seconds_to_100ns_ticks() {
        for (duration, ticks) in [
            (Duration::ZERO, 0),
            (Duration::from_secs(1), 10_000_000),
            (Duration::from_secs(30), 300_000_000),
            (Duration::from_secs(60), 600_000_000),
        ] {
            assert_eq!(time_span(duration).Duration, ticks, "{duration:?}");
        }
    }

    /// Sub-second parts are truncated, which is why both budgets are whole seconds.
    #[test]
    fn time_span_truncates_sub_second_parts() {
        assert_eq!(time_span(Duration::from_millis(1_999)).Duration, 10_000_000);
    }

    /// A Duration longer than a TimeSpan can hold saturates instead of overflowing:
    /// this process aborts on a panic, and an impossible budget must not become one.
    #[test]
    fn time_span_saturates_instead_of_overflowing() {
        assert_eq!(
            time_span(Duration::from_secs(i64::MAX as u64)).Duration,
            i64::MAX
        );
        // The cast has to saturate before the multiplication: `as i64` wraps, and the
        // resulting negative Timespan is rejected by WinRT rather than waited on.
        assert_eq!(time_span(Duration::MAX).Duration, i64::MAX);
    }
}
