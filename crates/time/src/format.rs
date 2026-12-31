//! Allocation-free RFC 3339 / ISO 8601 formatting.
//!
//! The layouts are fixed and every byte written is ASCII: a UTC date-time is
//! `YYYY-MM-DDTHH:MM:SS.mmmZ` (24 bytes) and an offset date-time is
//! `YYYY-MM-DDTHH:MM:SS+HH:MM[:SS]` (25 or 28 bytes). The optional offset seconds
//! are an ISO 8601 extension to RFC 3339, emitted only when the offset carries them.

use std::fmt;

use crate::consts::{SECONDS_PER_DAY, SECONDS_PER_HOUR, SECONDS_PER_MINUTE};
use crate::math::days_to_ymd;

/// Length of the UTC RFC 3339 form, including milliseconds and `Z`.
pub(super) const UTC_RFC3339_LEN: usize = 24;
/// Longest offset RFC 3339 form, including an offset seconds part.
pub(super) const OFFSET_RFC3339_MAX_LEN: usize = 28;

const DIGITS: &[u8; 200] = b"0001020304050607080910111213141516171819\
    202122232425262728293031323334353637383940414243444546474849\
    505152535455565758596061626364656667686970717273747576777879\
    8081828384858687888990919293949596979899";

#[inline]
fn write_two(buf: &mut [u8], at: usize, value: u8) {
    let index = usize::from(value) * 2;
    buf[at] = DIGITS[index];
    buf[at + 1] = DIGITS[index + 1];
}

#[inline]
fn write_four(buf: &mut [u8], at: usize, value: u16) {
    write_two(buf, at, (value / 100) as u8);
    write_two(buf, at + 2, (value % 100) as u8);
}

/// Writes `YYYY-MM-DDTHH:MM:SS` (19 bytes) at the start of `buf`.
fn write_date_time_prefix(buf: &mut [u8], secs: u64) {
    let (year, month, day) = days_to_ymd(secs / SECONDS_PER_DAY);
    let within_day = secs % SECONDS_PER_DAY;

    write_four(buf, 0, year);
    buf[4] = b'-';
    write_two(buf, 5, month as u8);
    buf[7] = b'-';
    write_two(buf, 8, day);
    buf[10] = b'T';
    write_two(buf, 11, (within_day / SECONDS_PER_HOUR) as u8);
    buf[13] = b':';
    write_two(
        buf,
        14,
        ((within_day % SECONDS_PER_HOUR) / SECONDS_PER_MINUTE) as u8,
    );
    buf[16] = b':';
    write_two(buf, 17, (within_day % SECONDS_PER_MINUTE) as u8);
}

/// Writes `+HH:MM` or, with nonzero seconds, `+HH:MM:SS` at `at`.
///
/// Returns the number of bytes written (6 or 9).
fn write_offset_at(buf: &mut [u8], at: usize, offset_secs: i32) -> usize {
    let sign = if offset_secs < 0 { b'-' } else { b'+' };
    let abs = offset_secs.unsigned_abs();
    let hours = abs / 3600;
    let minutes = (abs % 3600) / 60;
    let seconds = abs % 60;

    buf[at] = sign;
    write_two(buf, at + 1, hours as u8);
    buf[at + 3] = b':';
    write_two(buf, at + 4, minutes as u8);
    if seconds == 0 {
        6
    } else {
        buf[at + 6] = b':';
        write_two(buf, at + 7, seconds as u8);
        9
    }
}

/// Converts the ASCII digits and punctuation written above to a string.
///
/// The validation is cheap next to the formatting work and keeps this module free
/// of unsafe code; a failure is impossible and maps to `fmt::Error`.
fn ascii(bytes: &[u8]) -> Result<&str, fmt::Error> {
    std::str::from_utf8(bytes).map_err(|_| fmt::Error)
}

/// Writes `YYYY-MM-DDTHH:MM:SS.mmmZ` without allocating.
pub(super) fn write_utc<W: fmt::Write + ?Sized>(
    out: &mut W,
    secs: u64,
    millis: u16,
) -> fmt::Result {
    let mut buf = [0u8; UTC_RFC3339_LEN];
    write_date_time_prefix(&mut buf, secs);
    buf[19] = b'.';
    buf[20] = b'0' + (millis / 100) as u8;
    write_two(&mut buf, 21, (millis % 100) as u8);
    buf[23] = b'Z';
    out.write_str(ascii(&buf)?)
}

/// Writes `YYYY-MM-DDTHH:MM:SS+HH:MM[:SS]` without allocating.
///
/// The offset-seconds suffix is an ISO 8601 extension to RFC 3339.
pub(super) fn write_offset_datetime<W: fmt::Write + ?Sized>(
    out: &mut W,
    local_secs: u64,
    offset_secs: i32,
) -> fmt::Result {
    let mut buf = [0u8; OFFSET_RFC3339_MAX_LEN];
    write_date_time_prefix(&mut buf, local_secs);
    let suffix = write_offset_at(&mut buf, 19, offset_secs);
    out.write_str(ascii(&buf[..19 + suffix])?)
}

/// Writes an offset as `+HH:MM` or `+HH:MM:SS` without allocating.
pub(super) fn write_offset<W: fmt::Write + ?Sized>(out: &mut W, offset_secs: i32) -> fmt::Result {
    let mut buf = [0u8; 9];
    let len = write_offset_at(&mut buf, 0, offset_secs);
    out.write_str(ascii(&buf[..len])?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digit_pairs_cover_zero_through_ninety_nine() {
        let mut buf = [0u8; 2];
        for value in 0..=99u8 {
            write_two(&mut buf, 0, value);
            assert_eq!(std::str::from_utf8(&buf).unwrap(), format!("{value:02}"));
        }
    }

    #[test]
    fn negative_and_positive_offsets_keep_their_sign() {
        let mut buf = [0u8; 9];
        assert_eq!(write_offset_at(&mut buf, 0, 0), 6);
        assert_eq!(std::str::from_utf8(&buf[..6]).unwrap(), "+00:00");
        assert_eq!(write_offset_at(&mut buf, 0, -18_000), 6);
        assert_eq!(std::str::from_utf8(&buf[..6]).unwrap(), "-05:00");
        assert_eq!(write_offset_at(&mut buf, 0, 19_815), 9);
        assert_eq!(std::str::from_utf8(&buf[..9]).unwrap(), "+05:30:15");
    }

    #[test]
    fn offset_extremes_keep_their_digits() {
        let mut buf = [0u8; 9];
        assert_eq!(write_offset_at(&mut buf, 0, 50_400), 6);
        assert_eq!(std::str::from_utf8(&buf[..6]).unwrap(), "+14:00");
        assert_eq!(write_offset_at(&mut buf, 0, -50_400), 6);
        assert_eq!(std::str::from_utf8(&buf[..6]).unwrap(), "-14:00");
    }
}
