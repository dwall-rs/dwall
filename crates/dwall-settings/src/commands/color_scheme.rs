//! Colour-scheme pause commands.
//!
//! The pause lives in a file next to the configuration because both binaries need it:
//! the window writes it, and the daemon reads it on every cycle.

use dwall::color_scheme_pause::{self, ColorSchemePause, PauseCause};

use crate::error::{DwallSettingsError, DwallSettingsResult};

/// The pause in force, if any.
///
/// The window polls this while it is open: a pause can also start without it, when the
/// daemon notices a theme change it did not make.
#[tauri::command]
pub async fn get_color_scheme_pause() -> DwallSettingsResult<Option<ColorSchemePause>> {
    Ok(color_scheme_pause::read()?)
}

/// Pauses automatic switching for `minutes`, or resumes it when `minutes` is zero.
///
/// `minutes` is clamped to the one-hour ceiling the daemon honours; see
/// [`clamp_pause_minutes`]. Returns the pause it just wrote, so the window can show the
/// countdown without a second round trip.
#[tauri::command]
pub async fn set_color_scheme_pause(minutes: u32) -> DwallSettingsResult<Option<ColorSchemePause>> {
    let minutes = clamp_pause_minutes(minutes);
    if minutes == 0 {
        color_scheme_pause::clear()?;
        return Ok(None);
    }

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| DwallSettingsError::Other(e.to_string()))?
        .as_secs();

    let pause = ColorSchemePause::for_seconds(now, u64::from(minutes) * 60, PauseCause::Manual);
    color_scheme_pause::write(&pause)?;

    Ok(Some(pause))
}

/// The longest pause, in minutes, that the daemon will honour.
///
/// The daemon treats a pause whose remaining time is over `PAUSE_SECONDS` as the mark
/// of a backward clock jump and clears it. Accepting a longer request would therefore
/// write a file the next cycle deletes again, with an "ignoring a pause further in the
/// future" warning; clamp instead of failing, so "pause for a while" keeps its meaning
/// at the one-hour ceiling.
fn clamp_pause_minutes(minutes: u32) -> u32 {
    let max = u32::try_from(color_scheme_pause::PAUSE_SECONDS / 60).unwrap_or(u32::MAX);
    minutes.min(max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_minutes_are_clamped_to_what_the_daemon_honours() {
        assert_eq!(clamp_pause_minutes(0), 0);
        assert_eq!(clamp_pause_minutes(1), 1);
        assert_eq!(clamp_pause_minutes(60), 60);
        assert_eq!(clamp_pause_minutes(61), 60);
        assert_eq!(clamp_pause_minutes(120), 60);
        assert_eq!(clamp_pause_minutes(u32::MAX), 60);
    }
}
