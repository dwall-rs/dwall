use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};

/// refer: <https://learn.microsoft.com/en-us/windows/win32/api/timezoneapi/nf-timezoneapi-gettimezoneinformation#return-value>
const TIME_ZONE_ID_UNKNOWN: u32 = 0;
const TIME_ZONE_ID_STANDARD: u32 = 1;
const TIME_ZONE_ID_DAYLIGHT: u32 = 2;

/// The offset range `Offset` accepts (±14:00), in seconds.
const MAX_OFFSET_SECS: i32 = 14 * 60 * 60;

/// The system's current UTC offset, or `None` when Windows cannot report a usable one.
pub fn system_utc_offset_secs() -> Option<i32> {
    unsafe {
        let mut tz: TIME_ZONE_INFORMATION = std::mem::zeroed();
        let tz_id = GetTimeZoneInformation(&mut tz);

        utc_offset_secs(tz_id, tz.Bias, tz.StandardBias, tz.DaylightBias)
    }
}

/// The UTC offset a `GetTimeZoneInformation` answer describes, or `None` for a failed
/// or unrecognised answer.
///
/// `GetTimeZoneInformation` returns `TIME_ZONE_ID_INVALID` on failure. That used to
/// fall into the `_` arm and, with a zeroed `TIME_ZONE_INFORMATION`, produced UTC+0 —
/// indistinguishable from a machine actually in UTC. `TIME_ZONE_ID_UNKNOWN` means
/// daylight saving is not in use (no transition dates, or automatic adjustment is
/// disabled); with transition dates absent the standard bias is zero by construction,
/// and with adjustment disabled the zone is on standard time, so the standard bias is
/// the one that applies — as the old code did. Daylights add their own bias. The
/// arithmetic is checked and the result clamped to the range `Offset` accepts, so a
/// malformed bias cannot wrap or break its contract.
fn utc_offset_secs(tz_id: u32, bias: i32, standard_bias: i32, daylight_bias: i32) -> Option<i32> {
    let dst_bias = match tz_id {
        TIME_ZONE_ID_STANDARD | TIME_ZONE_ID_UNKNOWN => standard_bias,
        TIME_ZONE_ID_DAYLIGHT => daylight_bias,
        _ => return None,
    };

    let minutes = bias.checked_add(dst_bias)?;
    let seconds = minutes.checked_mul(60)?.checked_neg()?;

    Some(seconds.clamp(-MAX_OFFSET_SECS, MAX_OFFSET_SECS))
}

#[cfg(test)]
mod tests {
    use super::{
        TIME_ZONE_ID_DAYLIGHT, TIME_ZONE_ID_STANDARD, TIME_ZONE_ID_UNKNOWN, utc_offset_secs,
    };

    #[test]
    fn standard_and_daylight_biases_are_applied() {
        assert_eq!(
            utc_offset_secs(TIME_ZONE_ID_STANDARD, -480, 0, -60),
            Some(8 * 3600)
        );
        assert_eq!(
            utc_offset_secs(TIME_ZONE_ID_DAYLIGHT, -480, 0, -60),
            Some(9 * 3600)
        );
    }

    /// `TIME_ZONE_ID_UNKNOWN` means daylight saving is not in use: the standard bias
    /// applies (when no transition dates are set it is zero), never the daylight one.
    #[test]
    fn the_unknown_id_uses_the_standard_bias() {
        assert_eq!(
            utc_offset_secs(TIME_ZONE_ID_UNKNOWN, -300, 17, 42),
            Some(4 * 3600 + 43 * 60)
        );
    }

    #[test]
    fn a_failed_or_unrecognised_id_is_not_utc() {
        assert_eq!(utc_offset_secs(u32::MAX, 0, 0, 0), None);
        assert_eq!(utc_offset_secs(7, 0, 0, 0), None);
    }

    #[test]
    fn a_malformed_bias_is_checked_and_clamped() {
        assert_eq!(
            utc_offset_secs(TIME_ZONE_ID_STANDARD, i32::MAX, 0, 0),
            None,
            "bias + bias cannot overflow silently"
        );
        assert_eq!(
            utc_offset_secs(TIME_ZONE_ID_STANDARD, -2000, 0, 0),
            Some(14 * 3600),
            "clamped to +14:00"
        );
        assert_eq!(
            utc_offset_secs(TIME_ZONE_ID_STANDARD, 2000, 0, 0),
            Some(-14 * 3600),
            "clamped to -14:00"
        );
    }
}
