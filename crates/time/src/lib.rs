mod consts;
mod error;
mod format;
mod math;
mod month;
mod offset;

use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::{Add, Sub};
use std::time::{Duration, SystemTime};

use self::consts::{SECONDS_PER_DAY, SECONDS_PER_HOUR, SECONDS_PER_MINUTE};
use self::error::Result;
use self::math::{MAX_DAYS, days_since_epoch, days_to_ymd, is_leap_year};

/// The last second this crate represents (9999-12-31 23:59:59).
///
/// Calendar math already clamps beyond `MAX_DAYS`; using the same bound here keeps
/// the day helpers from wrapping on a bogus timestamp and reporting a time that does
/// not belong to the date the crate says it clamps to.
const MAX_TIMESTAMP_SECS: u64 = MAX_DAYS * SECONDS_PER_DAY + (SECONDS_PER_DAY - 1);

pub use self::error::Error;
pub use self::offset::Offset;

pub use self::month::Month;

/// UTC date-time structure
///
/// # Performance considerations
/// - Methods `year()`, `month()`, and `day()` involve computation; it is recommended to use `ymd()` or `ymd_hms()` to fetch all values at once.
/// - Timestamp operations (e.g., `timestamp()`, `add_seconds()`) are O(1).
/// - `ymd()` and `ymd_hms()` use optimized O(1) algorithms combined with lookup tables.
/// - `Display` and `write_rfc3339()` are allocation-free; `to_rfc3339()` allocates exactly
///   one `String`.
///
/// # Leap second note
/// This implementation does not support leap seconds (second must be < 60). Unix timestamps themselves do not include leap second information.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UtcDateTime {
    inner: Duration,
}

impl UtcDateTime {
    /// Creates a new UTC date-time with the specified components.
    pub fn new(year: u16, month: Month, day: u8, hour: u8, minute: u8, second: u8) -> Result<Self> {
        // Validate input parameters. The upper bound is what `days_to_ymd` can read
        // back: a later year is clamped to 9999-12-31 there, so accepting it would
        // construct a value that reports a different date than it was given.
        if !(1970..=9999).contains(&year) {
            return Err(Error::InvalidYear(year));
        }
        if day == 0 || day > month.days_in_month(year) {
            return Err(Error::InvalidDay(day));
        }
        if hour >= 24 {
            return Err(Error::InvalidHour(hour));
        }
        if minute >= 60 {
            return Err(Error::InvalidMinute(minute));
        }
        // Leap seconds are not supported
        if second >= 60 {
            return Err(Error::InvalidSecond(second));
        }

        let days = days_since_epoch(year, month, day)?;
        let total_seconds = days as u64 * SECONDS_PER_DAY
            + hour as u64 * SECONDS_PER_HOUR
            + minute as u64 * SECONDS_PER_MINUTE
            + second as u64;

        Ok(Self {
            inner: Duration::from_secs(total_seconds),
        })
    }

    /// Gets the current UTC time.
    ///
    /// Saturates to the Unix epoch if the system clock is set before 1970 (a dead
    /// CMOS battery, a clock rollback) instead of panicking: a panic here would
    /// take down the daemon, because every log record reads the current time.
    #[inline]
    pub fn now() -> Self {
        let duration = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        Self { inner: duration }
    }

    /// Creates a new UTC date-time from a Unix timestamp (seconds).
    #[inline]
    pub const fn from_timestamp(secs: u64) -> Self {
        Self {
            inner: Duration::from_secs(secs),
        }
    }

    /// Creates a new UTC date-time from a Unix timestamp (milliseconds).
    #[inline]
    pub const fn from_timestamp_millis(millis: u64) -> Self {
        Self {
            inner: Duration::from_millis(millis),
        }
    }

    /// Gets the Unix timestamp (seconds).
    #[inline]
    pub const fn timestamp(&self) -> u64 {
        self.inner.as_secs()
    }

    /// Gets the Unix timestamp (milliseconds), saturating at `u64::MAX`.
    ///
    /// The arithmetic saturates instead of wrapping, so a raw timestamp far beyond
    /// year 9999 cannot turn into an unrelated small value.
    #[inline]
    pub const fn timestamp_millis(&self) -> u64 {
        self.inner
            .as_secs()
            .saturating_mul(1000)
            .saturating_add(self.inner.subsec_millis() as u64)
    }

    /// Returns the year.
    ///
    /// Note: If you need year, month, and day together, use `ymd()` or `ymd_hms()` for better performance.
    #[inline]
    pub const fn year(&self) -> u16 {
        let (year, _, _) = self.ymd();
        year
    }

    /// Returns the month.
    ///
    /// Note: If you need year, month, and day together, use `ymd()` or `ymd_hms()` for better performance.
    #[inline]
    pub const fn month(&self) -> Month {
        let (_, month, _) = self.ymd();
        month
    }

    /// Returns the day of the month.
    ///
    /// Note: If you need year, month, and day together, use `ymd()` or `ymd_hms()` for better performance.
    #[inline]
    pub const fn day(&self) -> u8 {
        let (_, _, day) = self.ymd();
        day
    }

    /// Returns the hour (0–23).
    #[inline]
    pub const fn hour(&self) -> u8 {
        ((self.inner.as_secs() % SECONDS_PER_DAY) / SECONDS_PER_HOUR) as u8
    }

    /// Returns the minute (0–59).
    #[inline]
    pub const fn minute(&self) -> u8 {
        ((self.inner.as_secs() % SECONDS_PER_HOUR) / SECONDS_PER_MINUTE) as u8
    }

    /// Returns the second (0–59).
    #[inline]
    pub const fn second(&self) -> u8 {
        (self.inner.as_secs() % SECONDS_PER_MINUTE) as u8
    }

    /// Returns the millisecond component (0–999).
    #[inline]
    pub const fn millisecond(&self) -> u16 {
        self.inner.subsec_millis() as u16
    }

    /// Returns the year, month, and day (recommended for fetching multiple date components efficiently).
    ///
    /// Timestamps beyond year 9999 are clamped to 9999-12-31 rather than wrapping.
    #[inline]
    pub const fn ymd(&self) -> (u16, Month, u8) {
        let days = self.inner.as_secs() / SECONDS_PER_DAY;
        days_to_ymd(days)
    }

    /// Returns the hour, minute, and second.
    #[inline]
    pub const fn hms(&self) -> (u8, u8, u8) {
        let within_day = self.inner.as_secs() % SECONDS_PER_DAY;
        (
            (within_day / SECONDS_PER_HOUR) as u8,
            ((within_day % SECONDS_PER_HOUR) / SECONDS_PER_MINUTE) as u8,
            (within_day % SECONDS_PER_MINUTE) as u8,
        )
    }

    /// Returns year, month, day, hour, minute, and second (more efficient than calling individual methods).
    #[inline]
    pub const fn ymd_hms(&self) -> (u16, Month, u8, u8, u8, u8) {
        let (y, m, d) = self.ymd();
        let (h, min, s) = self.hms();
        (y, m, d, h, min, s)
    }

    /// Adds the specified number of seconds.
    #[inline]
    pub fn add_seconds(&self, secs: u64) -> Result<Self> {
        self.inner
            .checked_add(Duration::from_secs(secs))
            .map(|inner| Self { inner })
            .ok_or(Error::Overflow)
    }

    /// Adds the specified number of seconds without checking for overflow.
    #[inline]
    pub fn add_seconds_unchecked(&self, secs: u64) -> Self {
        Self {
            inner: self.inner.add(Duration::from_secs(secs)),
        }
    }

    /// Adds the specified number of minutes.
    #[inline]
    pub fn add_minutes(&self, mins: u64) -> Result<Self> {
        self.add_seconds(
            mins.checked_mul(SECONDS_PER_MINUTE)
                .ok_or(Error::Overflow)?,
        )
    }

    /// Adds the specified number of hours.
    #[inline]
    pub fn add_hours(&self, hours: u64) -> Result<Self> {
        self.add_seconds(hours.checked_mul(SECONDS_PER_HOUR).ok_or(Error::Overflow)?)
    }

    /// Adds the specified number of days.
    #[inline]
    pub fn add_days(&self, days: u64) -> Result<Self> {
        self.add_seconds(days.checked_mul(SECONDS_PER_DAY).ok_or(Error::Overflow)?)
    }

    /// Subtracts the specified number of seconds.
    #[inline]
    pub fn sub_seconds(&self, secs: u64) -> Result<Self> {
        self.inner
            .checked_sub(Duration::from_secs(secs))
            .map(|inner| Self { inner })
            .ok_or(Error::Overflow)
    }

    /// Subtracts the specified number of seconds without checking for overflow.
    #[inline]
    pub fn sub_seconds_unchecked(&self, secs: u64) -> Self {
        Self {
            inner: self.inner.sub(Duration::from_secs(secs)),
        }
    }

    /// Subtracts the specified number of minutes.
    #[inline]
    pub fn sub_minutes(&self, mins: u64) -> Result<Self> {
        self.sub_seconds(
            mins.checked_mul(SECONDS_PER_MINUTE)
                .ok_or(Error::Overflow)?,
        )
    }

    /// Subtracts the specified number of hours.
    #[inline]
    pub fn sub_hours(&self, hours: u64) -> Result<Self> {
        self.sub_seconds(hours.checked_mul(SECONDS_PER_HOUR).ok_or(Error::Overflow)?)
    }

    /// Subtracts the specified number of days.
    #[inline]
    pub fn sub_days(&self, days: u64) -> Result<Self> {
        self.sub_seconds(days.checked_mul(SECONDS_PER_DAY).ok_or(Error::Overflow)?)
    }

    /// Returns the start of the day (00:00:00).
    #[inline]
    pub fn start_of_day(&self) -> Self {
        let days = self.inner.as_secs() / SECONDS_PER_DAY;
        Self {
            inner: Duration::from_secs(days * SECONDS_PER_DAY),
        }
    }

    /// Returns the end of the day (23:59:59).
    ///
    /// A timestamp beyond the crate's calendar range clamps to the last representable
    /// second instead of overflowing the day arithmetic.
    #[inline]
    pub fn end_of_day(&self) -> Self {
        let days = self.inner.as_secs() / SECONDS_PER_DAY;
        let last_second = days
            .saturating_add(1)
            .saturating_mul(SECONDS_PER_DAY)
            .saturating_sub(1)
            .min(MAX_TIMESTAMP_SECS);

        Self {
            inner: Duration::from_secs(last_second),
        }
    }

    /// Computes the difference between this and another time in seconds.
    ///
    /// Note: The result may be negative if `self < other`.
    #[inline]
    pub fn diff_seconds(&self, other: &Self) -> i64 {
        // Subtract in a wider type and only then narrow: casting both u64 values to
        // i64 first turned every timestamp past 2^63 into a negative number, so
        // u64::MAX was "one second before 1970".
        let difference = i128::from(self.inner.as_secs()) - i128::from(other.inner.as_secs());

        difference.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    }

    /// Computes the difference between this and another time in days.
    ///
    /// Note: The result may be negative if `self < other`.
    #[inline]
    pub fn diff_days(&self, other: &Self) -> i64 {
        self.diff_seconds(other) / SECONDS_PER_DAY as i64
    }

    /// Computes the duration between this and another time.
    ///
    /// Returns an error if `self < other`.
    #[inline]
    pub fn duration_since(&self, other: &Self) -> Result<Duration> {
        if self.inner >= other.inner {
            Ok(self.inner - other.inner)
        } else {
            Err(Error::NegativeDuration)
        }
    }

    /// Checks if this time is before the given time.
    #[inline]
    pub const fn is_before(&self, other: &Self) -> bool {
        let (a, b) = (self.inner.as_secs(), other.inner.as_secs());
        a < b || (a == b && self.inner.subsec_nanos() < other.inner.subsec_nanos())
    }

    /// Checks if this time is after the given time.
    #[inline]
    pub const fn is_after(&self, other: &Self) -> bool {
        let (a, b) = (self.inner.as_secs(), other.inner.as_secs());
        a > b || (a == b && self.inner.subsec_nanos() > other.inner.subsec_nanos())
    }

    /// Checks if this time falls within the inclusive range [start, end].
    #[inline]
    pub const fn is_between_inclusive(&self, start: &Self, end: &Self) -> bool {
        !self.is_before(start) && !self.is_after(end)
    }

    /// Checks if this time falls within the exclusive range (start, end).
    #[inline]
    pub const fn is_between_exclusive(&self, start: &Self, end: &Self) -> bool {
        self.is_after(start) && self.is_before(end)
    }

    /// Writes the RFC 3339 form (`YYYY-MM-DDTHH:MM:SS.mmmZ`) without allocating.
    pub fn write_rfc3339<W: fmt::Write + ?Sized>(&self, out: &mut W) -> fmt::Result {
        format::write_utc(out, self.inner.as_secs(), self.millisecond())
    }

    /// Formats the date and time as an RFC 3339 string (YYYY-MM-DDTHH:MM:SS.mmmZ).
    pub fn to_rfc3339(&self) -> String {
        let mut out = String::with_capacity(format::UTC_RFC3339_LEN);
        // Writing into a String cannot fail.
        let _ = self.write_rfc3339(&mut out);
        out
    }

    /// Checks if the year of this date is a leap year.
    #[inline]
    pub const fn is_leap_year(&self) -> bool {
        is_leap_year(self.year())
    }
}

impl Default for UtcDateTime {
    #[inline]
    fn default() -> Self {
        Self {
            inner: Duration::from_secs(0), // Unix epoch
        }
    }
}

impl fmt::Display for UtcDateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write_rfc3339(f)
    }
}

/// A point in time with a fixed UTC offset.
///
/// The instant is stored canonically as the UTC second it names; the offset is
/// applied only when local wall-clock components are read (`utc + offset`). Two
/// values that name the same instant therefore compare equal regardless of their
/// offsets, and `Eq`/`Ord`/`Hash` are total and O(1).
///
/// Constructors and arithmetic reject values whose UTC or local second falls outside
/// `0..=u64::MAX`, so every value names a representable instant.
#[derive(Debug, Clone, Copy)]
pub struct OffsetDateTime {
    /// Seconds since the Unix epoch, UTC.
    utc_secs: u64,
    /// The offset applied when reading local components.
    offset: Offset,
}

impl OffsetDateTime {
    /// Constructs a local time from the given UTC time and offset.
    ///
    /// The local wall-clock time is `utc + offset`. Returns an error if the UTC or
    /// local time is earlier than the Unix epoch or overflows.
    pub fn from_utc(utc: UtcDateTime, offset: Offset) -> Result<Self> {
        Self::from_parts(utc.timestamp(), offset)
    }

    /// Converts to the corresponding UTC time.
    ///
    /// The stored instant is already UTC, so this conversion cannot fail; the
    /// `Result` is kept for compatibility with callers that handle the old failure.
    pub fn utc(&self) -> Result<UtcDateTime> {
        Ok(UtcDateTime::from_timestamp(self.utc_secs))
    }

    /// Returns the corresponding UTC time without the fallible wrapper.
    pub const fn assume_utc(&self) -> UtcDateTime {
        UtcDateTime::from_timestamp(self.utc_secs)
    }

    /// Constructs a local time from local time components and a time zone offset.
    ///
    /// First validates the local time, then computes UTC as `local - offset`.
    /// Returns an error if UTC is earlier than the epoch.
    pub fn new(
        year: u16,
        month: Month,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
        offset: Offset,
    ) -> Result<Self> {
        let local = UtcDateTime::new(year, month, day, hour, minute, second)?;
        let utc = i128::from(local.timestamp()) - i128::from(offset.seconds());
        if utc < 0 || utc > i128::from(u64::MAX) {
            return Err(Error::Overflow);
        }
        Ok(Self {
            utc_secs: utc as u64,
            offset,
        })
    }

    /// Automatically reads the system time zone and converts to local time.
    pub fn now_local() -> Result<Self> {
        let utc_now = UtcDateTime::now();
        let offset = Offset::local_offset().ok_or(Error::LocalOffsetUnavailable)?;
        Self::from_utc(utc_now, offset)
    }

    /// Returns the UTC timestamp (seconds).
    pub const fn timestamp(&self) -> u64 {
        self.utc_secs
    }

    /// Returns the time zone offset.
    #[inline]
    pub fn offset(&self) -> Offset {
        self.offset
    }

    /// Builds a value from a canonical UTC second and an offset, rejecting any
    /// combination whose UTC or local time is outside `0..=u64::MAX`.
    fn from_parts(utc_secs: u64, offset: Offset) -> Result<Self> {
        let local = i128::from(utc_secs) + i128::from(offset.seconds());
        if local < 0 || local > i128::from(u64::MAX) {
            return Err(Error::Overflow);
        }
        Ok(Self { utc_secs, offset })
    }

    /// The UTC second with `self.offset` applied: the local wall-clock second.
    ///
    /// Constructors and arithmetic keep this inside `0..=u64::MAX`, so the
    /// saturating arithmetic only guards against a future invariant slip.
    #[inline]
    const fn local_seconds(&self) -> u64 {
        let offset = self.offset.seconds();
        if offset >= 0 {
            self.utc_secs.saturating_add(offset as u64)
        } else {
            self.utc_secs.saturating_sub(offset.unsigned_abs() as u64)
        }
    }

    /// The local wall-clock time as a UTC-shaped value, for component reads.
    #[inline]
    fn local(&self) -> UtcDateTime {
        UtcDateTime::from_timestamp(self.local_seconds())
    }

    /// Returns the year.
    #[inline]
    pub fn year(&self) -> u16 {
        self.local().year()
    }

    /// Returns the month.
    #[inline]
    pub fn month(&self) -> Month {
        self.local().month()
    }

    /// Returns the day.
    #[inline]
    pub fn day(&self) -> u8 {
        self.local().day()
    }

    /// Returns the hour.
    #[inline]
    pub fn hour(&self) -> u8 {
        self.local().hour()
    }

    /// Returns the minute.
    #[inline]
    pub fn minute(&self) -> u8 {
        self.local().minute()
    }

    /// Returns the second.
    #[inline]
    pub fn second(&self) -> u8 {
        self.local().second()
    }

    /// Returns the year, month, day, hour, minute, and second.
    #[inline]
    pub fn ymd_hms(&self) -> (u16, Month, u8, u8, u8, u8) {
        self.local().ymd_hms()
    }

    /// Returns the year, month, day.
    #[inline]
    pub fn ymd(&self) -> (u16, Month, u8) {
        self.local().ymd()
    }

    pub fn date(&self) -> Date {
        let (year, month, day) = self.ymd();

        Date { year, month, day }
    }

    /// Adds the specified number of seconds, keeping the offset unchanged.
    pub fn add_seconds(&self, secs: u64) -> Result<Self> {
        let utc_secs = self.utc_secs.checked_add(secs).ok_or(Error::Overflow)?;
        Self::from_parts(utc_secs, self.offset)
    }

    /// Adds the specified number of minutes, keeping the offset unchanged.
    pub fn add_minutes(&self, mins: u64) -> Result<Self> {
        self.add_seconds(
            mins.checked_mul(SECONDS_PER_MINUTE)
                .ok_or(Error::Overflow)?,
        )
    }

    /// Adds the specified number of hours, keeping the offset unchanged.
    pub fn add_hours(&self, hours: u64) -> Result<Self> {
        self.add_seconds(hours.checked_mul(SECONDS_PER_HOUR).ok_or(Error::Overflow)?)
    }

    /// Adds the specified number of days, keeping the offset unchanged.
    pub fn add_days(&self, days: u64) -> Result<Self> {
        self.add_seconds(days.checked_mul(SECONDS_PER_DAY).ok_or(Error::Overflow)?)
    }

    /// Subtracts the specified number of seconds, keeping the offset unchanged.
    pub fn sub_seconds(&self, secs: u64) -> Result<Self> {
        let utc_secs = self.utc_secs.checked_sub(secs).ok_or(Error::Overflow)?;
        Self::from_parts(utc_secs, self.offset)
    }

    /// Subtracts the specified number of minutes, keeping the offset unchanged.
    pub fn sub_minutes(&self, mins: u64) -> Result<Self> {
        self.sub_seconds(
            mins.checked_mul(SECONDS_PER_MINUTE)
                .ok_or(Error::Overflow)?,
        )
    }

    /// Subtracts the specified number of hours, keeping the offset unchanged.
    pub fn sub_hours(&self, hours: u64) -> Result<Self> {
        self.sub_seconds(hours.checked_mul(SECONDS_PER_HOUR).ok_or(Error::Overflow)?)
    }

    /// Subtracts the specified number of days, keeping the offset unchanged.
    pub fn sub_days(&self, days: u64) -> Result<Self> {
        self.sub_seconds(days.checked_mul(SECONDS_PER_DAY).ok_or(Error::Overflow)?)
    }

    /// Writes the RFC 3339 / ISO 8601 form with offset into `out` without allocating.
    ///
    /// The shape is `YYYY-MM-DDTHH:MM:SS+HH:MM`, or `...:SS` when the offset itself
    /// carries seconds (an ISO 8601 extension to RFC 3339).
    pub fn write_rfc3339<W: fmt::Write + ?Sized>(&self, out: &mut W) -> fmt::Result {
        format::write_offset_datetime(out, self.local_seconds(), self.offset.seconds())
    }

    /// Formats as an RFC 3339 string with offset, e.g., `2025-06-15T14:30:45+08:00`.
    ///
    /// An offset carrying seconds is written as the ISO 8601 `+HH:MM:SS` extension
    /// rather than silently dropping them.
    pub fn to_rfc3339(&self) -> String {
        let mut out = String::with_capacity(format::OFFSET_RFC3339_MAX_LEN);
        // Writing into a String cannot fail.
        let _ = self.write_rfc3339(&mut out);
        out
    }
}

impl fmt::Display for OffsetDateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write_rfc3339(f)
    }
}

impl PartialEq for OffsetDateTime {
    /// Compares the instants the values name, independent of their offsets.
    fn eq(&self, other: &Self) -> bool {
        self.utc_secs == other.utc_secs
    }
}

impl Eq for OffsetDateTime {}

impl PartialOrd for OffsetDateTime {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for OffsetDateTime {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.utc_secs.cmp(&other.utc_secs)
    }
}

impl Hash for OffsetDateTime {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.utc_secs.hash(state);
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Date {
    year: u16,
    month: Month,
    day: u8,
}

impl Date {
    /// Create a new Date from year, month, day
    pub fn new(year: u16, month: Month, day: u8) -> Self {
        Self { year, month, day }
    }

    /// Creates a local date-time on this date in the machine's time zone.
    ///
    /// The zone is read from the system, so the result depends on where this
    /// runs; [`with_hms_offset`](Self::with_hms_offset) is the variant a caller
    /// that needs a reproducible instant uses.
    pub fn with_hms(&self, hour: u8, minute: u8, second: u8) -> Result<OffsetDateTime> {
        let offset = Offset::local_offset().ok_or(Error::LocalOffsetUnavailable)?;
        self.with_hms_offset(hour, minute, second, offset)
    }

    /// Creates a local date-time on this date in the given time zone.
    ///
    /// The injectable half of [`with_hms`](Self::with_hms): it is the seam a
    /// test uses to pin the offset instead of inheriting the machine's.
    pub fn with_hms_offset(
        &self,
        hour: u8,
        minute: u8,
        second: u8,
        offset: Offset,
    ) -> Result<OffsetDateTime> {
        OffsetDateTime::new(
            self.year, self.month, self.day, hour, minute, second, offset,
        )
    }

    /// Get the year
    pub fn year(&self) -> u16 {
        self.year
    }

    /// Get the month
    pub fn month(&self) -> Month {
        self.month
    }

    /// Get the day
    pub fn day(&self) -> u8 {
        self.day
    }
}

impl PartialEq for Date {
    fn eq(&self, other: &Self) -> bool {
        self.year == other.year && self.month == other.month && self.day == other.day
    }
}

impl Eq for Date {}

impl Hash for Date {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.year.hash(state);
        self.month.hash(state);
        self.day.hash(state);
    }
}

impl PartialOrd for Date {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Date {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.year
            .cmp(&other.year)
            .then_with(|| self.month.cmp(&other.month))
            .then_with(|| self.day.cmp(&other.day))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ----- UtcDateTime tests (existing + additional) -----
    #[test]
    fn test_utc_create_and_components() {
        let dt = UtcDateTime::new(2024, Month::March, 15, 10, 30, 45).unwrap();
        assert_eq!(dt.year(), 2024);
        assert_eq!(dt.month(), Month::March);
        assert_eq!(dt.day(), 15);
        assert_eq!(dt.hour(), 10);
        assert_eq!(dt.minute(), 30);
        assert_eq!(dt.second(), 45);
    }

    #[test]
    fn test_utc_arithmetic() {
        let dt = UtcDateTime::from_timestamp(1000000);
        let dt2 = dt.add_days(1).unwrap();
        assert_eq!(dt2.timestamp(), 1000000 + SECONDS_PER_DAY);

        let dt3 = dt2.sub_hours(2).unwrap();
        assert_eq!(
            dt3.timestamp(),
            1000000 + SECONDS_PER_DAY - 2 * SECONDS_PER_HOUR
        );
    }

    #[test]
    fn test_utc_ymd_hms() {
        let test_cases = vec![
            (1970, Month::January, 1, 0, 0, 0),
            (2025, Month::January, 1, 12, 30, 45),
            (2100, Month::January, 1, 12, 30, 45),
            (2100, Month::February, 28, 14, 30, 45),
        ];

        for case in test_cases {
            let dt = UtcDateTime::new(case.0, case.1, case.2, case.3, case.4, case.5).unwrap();
            let ymd_hms = dt.ymd_hms();
            assert_eq!(ymd_hms, case);
        }
    }

    #[test]
    fn test_utc_leap_year_boundary() {
        let dt1 = UtcDateTime::new(2024, Month::February, 29, 0, 0, 0).unwrap();
        assert_eq!(dt1.day(), 29);

        let result = UtcDateTime::new(2023, Month::February, 29, 0, 0, 0);
        assert!(result.is_err());
    }

    #[test]
    fn test_utc_roundtrip_conversion() {
        let test_dates = vec![
            (2025, Month::January, 1),
            (2025, Month::December, 31),
            (2050, Month::June, 15),
            (2100, Month::February, 28),
        ];

        for (y, m, d) in test_dates {
            let dt = UtcDateTime::new(y, m, d, 12, 30, 45).unwrap();
            let ts = dt.timestamp();
            let dt2 = UtcDateTime::from_timestamp(ts);
            assert_eq!(dt2.ymd(), (y, m, d));
        }
    }

    #[test]
    fn test_utc_leap_second_rejection() {
        let result = UtcDateTime::new(2025, Month::June, 30, 23, 59, 60);
        assert!(result.is_err());
    }

    #[test]
    fn test_utc_start_end_of_day() {
        let dt = UtcDateTime::new(2025, Month::June, 15, 14, 30, 45).unwrap();
        let start = dt.start_of_day();
        assert_eq!(start.hms(), (0, 0, 0));
        assert_eq!(start.day(), 15);

        let end = dt.end_of_day();
        assert_eq!(end.hms(), (23, 59, 59));
        assert_eq!(end.day(), 15);
    }

    #[test]
    fn test_utc_comparison_methods() {
        let dt1 = UtcDateTime::from_timestamp(1000);
        let dt2 = UtcDateTime::from_timestamp(2000);
        let dt3 = UtcDateTime::from_timestamp(3000);

        assert!(dt1.is_before(&dt2));
        assert!(dt3.is_after(&dt2));
        assert!(dt2.is_between_inclusive(&dt1, &dt3));
        assert!(!dt1.is_between_exclusive(&dt1, &dt3));
    }

    #[test]
    fn test_utc_duration_since() {
        let early = UtcDateTime::from_timestamp(1000);
        let later = UtcDateTime::from_timestamp(5000);
        let diff = later.duration_since(&early).unwrap();
        assert_eq!(diff, Duration::from_secs(4000));
        assert!(early.duration_since(&later).is_err());
    }

    // ----- LocalDateTime tests -----
    // Helper to create a fixed offset (e.g., UTC+8)
    fn offset_plus_8() -> Offset {
        Offset { seconds: 8 * 3600 }
    }

    fn offset_minus_5() -> Offset {
        Offset { seconds: -5 * 3600 }
    }

    #[test]
    fn test_offset_new_and_components() {
        let offset = offset_plus_8();
        let local = OffsetDateTime::new(2025, Month::June, 15, 14, 30, 45, offset).unwrap();
        assert_eq!(local.year(), 2025);
        assert_eq!(local.month(), Month::June);
        assert_eq!(local.day(), 15);
        assert_eq!(local.hour(), 14);
        assert_eq!(local.minute(), 30);
        assert_eq!(local.second(), 45);
        assert_eq!(local.offset(), offset);
    }

    #[test]
    fn test_offset_to_utc_and_back() {
        let offset = offset_plus_8();
        let local = OffsetDateTime::new(2025, Month::June, 15, 14, 30, 0, offset).unwrap();
        let utc = local.utc().unwrap();
        // UTC should be 8 hours behind
        assert_eq!(utc.hour(), 6);
        assert_eq!(utc.day(), 15);

        // round trip
        let local2 = OffsetDateTime::from_utc(utc, offset).unwrap();
        assert_eq!(local, local2);
    }

    #[test]
    fn test_offset_negative_offset() {
        let offset = offset_minus_5(); // UTC-5
        let local = OffsetDateTime::new(2025, Month::June, 15, 1, 0, 0, offset).unwrap();
        let utc = local.utc().unwrap();
        assert_eq!(utc.hour(), 6);
    }

    /// The offset is the whole input to the conversion: the same wall-clock time
    /// on the same date is a different instant in a different zone.
    #[test]
    fn a_date_with_hms_uses_the_offset_it_is_given() {
        let date = Date::new(2025, Month::June, 15);

        let beijing = date.with_hms_offset(14, 30, 0, offset_plus_8()).unwrap();
        let utc = beijing.assume_utc();
        assert_eq!(
            (utc.year(), utc.month(), utc.day(), utc.hour(), utc.minute()),
            (2025, Month::June, 15, 6, 30)
        );

        let new_york = date.with_hms_offset(14, 30, 0, offset_minus_5()).unwrap();
        let utc = new_york.assume_utc();
        assert_eq!(
            (utc.year(), utc.month(), utc.day(), utc.hour(), utc.minute()),
            (2025, Month::June, 15, 19, 30)
        );
    }

    #[test]
    fn test_offset_before_epoch_rejected() {
        // UTC 1970-01-01T00:00:00 + positive offset => local time is ok,
        // but if local time is 1970-01-01T00:00:00 + a negative offset that pushes UTC before epoch
        let offset = offset_plus_8(); // +8
        // Local 1970-01-01 00:00:00 => UTC would be 1969-12-31T16:00:00 (< epoch)
        let result = OffsetDateTime::new(1970, Month::January, 1, 0, 0, 0, offset);
        assert!(result.is_err());
    }

    #[test]
    fn test_offset_arithmetic_keep_offset() {
        let offset = offset_plus_8();
        let local = OffsetDateTime::new(2025, Month::June, 15, 12, 0, 0, offset).unwrap();
        let later = local.add_hours(5).unwrap();
        assert_eq!(later.hour(), 17);
        assert_eq!(later.offset(), offset);

        let earlier = local.sub_minutes(30).unwrap();
        assert_eq!(earlier.hour(), 11);
        assert_eq!(earlier.minute(), 30);
        assert_eq!(earlier.offset(), offset);
    }

    #[test]
    fn test_offset_comparison() {
        let offset = offset_plus_8();
        let a = OffsetDateTime::new(2025, Month::June, 15, 10, 0, 0, offset).unwrap();
        let b = OffsetDateTime::new(2025, Month::June, 15, 18, 0, 0, offset).unwrap();
        assert!(a < b);
        assert!(b > a);
    }

    #[test]
    fn test_offset_display_format() {
        let offset = offset_plus_8();
        let local = OffsetDateTime::new(2025, Month::June, 15, 14, 30, 45, offset).unwrap();
        let s = local.to_rfc3339();
        // Milliseconds are allowed to be omitted; the format is like 2025-06-15T14:30:45+08:00
        assert!(s.contains("2025-06-15T14:30:45"));
        assert!(s.contains("+08:00"));
        assert_eq!(format!("{}", local), s);
    }

    #[test]
    fn test_offset_from_to_utc_edge() {
        let utc = UtcDateTime::from_timestamp(0); // epoch
        let offset = offset_plus_8();
        let local = OffsetDateTime::from_utc(utc, offset).unwrap();
        assert_eq!(local.hour(), 8);
        assert_eq!(local.day(), 1);

        let utc_back = local.utc().unwrap();
        assert_eq!(utc_back.timestamp(), 0);
    }

    #[test]
    fn test_offset_overflow_handling() {
        let offset = offset_plus_8();
        let local = OffsetDateTime::new(2025, Month::June, 15, 10, 0, 0, offset).unwrap();
        // add a huge number of seconds should overflow
        let result = local.add_seconds(u64::MAX);
        assert!(result.is_err());
    }

    #[test]
    fn test_out_of_range_timestamp_is_clamped() {
        // A bogus timestamp must not overflow the calendar math or produce garbage.
        let (year, month, day) = UtcDateTime::from_timestamp(u64::MAX).ymd();
        assert_eq!((year, month, day), (9999, Month::December, 31));
    }

    #[test]
    fn end_of_day_saturates_on_the_largest_timestamp() {
        let end = UtcDateTime::from_timestamp(u64::MAX).end_of_day();

        assert_eq!(end.ymd(), (9999, Month::December, 31));
        assert_eq!(end.hms(), (23, 59, 59));
    }

    #[test]
    fn diff_seconds_saturates_instead_of_wrapping() {
        let epoch = UtcDateTime::from_timestamp(0);
        let largest = UtcDateTime::from_timestamp(u64::MAX);

        assert_eq!(largest.diff_seconds(&epoch), i64::MAX);
        assert_eq!(epoch.diff_seconds(&largest), i64::MIN);
        assert_eq!(UtcDateTime::from_timestamp(100).diff_seconds(&epoch), 100);
    }

    #[test]
    fn subtraction_that_would_leave_the_representable_range_is_rejected() {
        // UTC 00:00 at UTC+8 has local time 08:00; one hour earlier the UTC instant
        // is before the epoch, which this crate cannot represent.
        let base =
            OffsetDateTime::from_utc(UtcDateTime::from_timestamp(0), offset_plus_8()).unwrap();
        assert!(matches!(base.sub_seconds(3600), Err(Error::Overflow)));
        assert!(matches!(base.sub_seconds(1), Err(Error::Overflow)));

        // The local time must stay representable too: UTC 01:00 at UTC-1 is local
        // midnight, so one second earlier would put the local clock before the epoch.
        let at_local_midnight =
            OffsetDateTime::from_utc(UtcDateTime::from_timestamp(3600), "-01:00".parse().unwrap())
                .unwrap();
        assert!(matches!(
            at_local_midnight.sub_seconds(1),
            Err(Error::Overflow)
        ));
        assert!(at_local_midnight.sub_seconds(0).is_ok());
    }

    #[test]
    fn equal_instants_compare_equal_and_hash_alike() {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        let utc = UtcDateTime::new(2025, Month::June, 15, 12, 0, 0).unwrap();
        let plus8 = OffsetDateTime::from_utc(utc, offset_plus_8()).unwrap();
        let minus5 = OffsetDateTime::from_utc(utc, offset_minus_5()).unwrap();

        // `Eq` is reflexive even after arithmetic, and values naming the same instant
        // agree on equality, ordering, and hashing regardless of their offsets.
        assert_eq!(plus8, plus8);
        assert_eq!(plus8, minus5);
        assert_eq!(plus8.cmp(&minus5), std::cmp::Ordering::Equal);
        let mut a = DefaultHasher::new();
        let mut b = DefaultHasher::new();
        plus8.hash(&mut a);
        minus5.hash(&mut b);
        assert_eq!(a.finish(), b.finish());

        // Ordering follows the instant, not the local wall time.
        let later_utc = UtcDateTime::new(2025, Month::June, 15, 13, 0, 0).unwrap();
        let later = OffsetDateTime::from_utc(later_utc, offset_minus_5()).unwrap();
        assert!(plus8 < later);
        assert_eq!(plus8.partial_cmp(&later), Some(std::cmp::Ordering::Less));
    }

    #[test]
    fn test_offset_different_offset_comparison() {
        // Times that represent the same UTC instant but different local times and offsets
        let utc = UtcDateTime::new(2025, Month::June, 15, 12, 0, 0).unwrap();
        let local_plus8 = OffsetDateTime::from_utc(utc, offset_plus_8()).unwrap();
        let local_minus5 = OffsetDateTime::from_utc(utc, offset_minus_5()).unwrap();
        assert_eq!(local_plus8, local_minus5); // Equal based on UTC
        assert!(
            local_plus8.year() != local_minus5.year() || local_plus8.hour() != local_minus5.hour()
        );
    }

    #[test]
    fn utc_new_rejects_every_invalid_component() {
        assert!(matches!(
            UtcDateTime::new(1969, Month::January, 1, 0, 0, 0),
            Err(Error::InvalidYear(1969))
        ));
        // 10000 used to be accepted and then read back as 9999-12-31: `days_to_ymd`
        // clamps above the last representable date.
        assert!(matches!(
            UtcDateTime::new(10_000, Month::January, 1, 0, 0, 0),
            Err(Error::InvalidYear(10_000))
        ));
        assert!(UtcDateTime::new(9999, Month::December, 31, 23, 59, 59).is_ok());
        assert!(matches!(
            UtcDateTime::new(2024, Month::January, 0, 0, 0, 0),
            Err(Error::InvalidDay(0))
        ));
        assert!(matches!(
            UtcDateTime::new(2024, Month::January, 32, 0, 0, 0),
            Err(Error::InvalidDay(32))
        ));
        assert!(matches!(
            UtcDateTime::new(2023, Month::February, 29, 0, 0, 0),
            Err(Error::InvalidDay(29))
        ));
        assert!(matches!(
            UtcDateTime::new(2024, Month::February, 30, 0, 0, 0),
            Err(Error::InvalidDay(30))
        ));
        assert!(matches!(
            UtcDateTime::new(2024, Month::January, 1, 24, 0, 0),
            Err(Error::InvalidHour(24))
        ));
        assert!(matches!(
            UtcDateTime::new(2024, Month::January, 1, 0, 60, 0),
            Err(Error::InvalidMinute(60))
        ));
        assert!(matches!(
            UtcDateTime::new(2024, Month::January, 1, 0, 0, 60),
            Err(Error::InvalidSecond(60))
        ));

        let leap_day =
            UtcDateTime::new(2024, Month::February, 29, 0, 0, 0).expect("2024 is a leap year");
        assert_eq!(leap_day.ymd(), (2024, Month::February, 29));
    }

    /// Raw u64 seconds are stored as UTC, so the old i64 cast wrap must not reappear.
    /// `from_utc` only rejects values whose local time cannot be represented.
    #[test]
    fn from_utc_uses_the_full_u64_range_when_local_time_fits() {
        // 2^64 - 3600 + 1 seconds plus a +01:00 offset overflows the local u64 second.
        let wrapped = UtcDateTime::from_timestamp(u64::MAX - 3600 + 1);
        let plus_one: Offset = "+01:00".parse().unwrap();
        assert!(matches!(
            OffsetDateTime::from_utc(wrapped, plus_one),
            Err(Error::Overflow)
        ));

        // A value above i64::MAX is representable when the local time also fits; the
        // i64 cast used to turn it into a small negative number, and now no cast is
        // involved at all.
        let beyond_i64 = UtcDateTime::from_timestamp(i64::MAX as u64 + 1);
        let value = OffsetDateTime::from_utc(beyond_i64, plus_one).unwrap();
        assert_eq!(value.timestamp(), i64::MAX as u64 + 1);
        assert_eq!(value.utc().unwrap().timestamp(), i64::MAX as u64 + 1);
        assert_eq!(value.assume_utc().timestamp(), i64::MAX as u64 + 1);
        assert_eq!(value.sub_seconds(1).unwrap().timestamp(), i64::MAX as u64);
    }

    /// Arithmetic is checked against the canonical UTC second and the local second
    /// it implies, so neither can wrap or leave the representable range.
    #[test]
    fn offset_arithmetic_rejects_values_that_leave_the_range() {
        // UTC 01:00 at UTC-1 is local midnight.
        let at_local_midnight =
            OffsetDateTime::from_utc(UtcDateTime::from_timestamp(3600), "-01:00".parse().unwrap())
                .unwrap();

        // Local midnight minus one second is before the epoch locally.
        assert!(matches!(
            at_local_midnight.sub_seconds(1),
            Err(Error::Overflow)
        ));

        // Adding u64::MAX seconds would overflow UTC.
        assert!(matches!(
            at_local_midnight.add_seconds(u64::MAX),
            Err(Error::Overflow)
        ));

        // The largest UTC second is representable when the local second also fits.
        let largest = OffsetDateTime::from_utc(
            UtcDateTime::from_timestamp(u64::MAX),
            "-01:00".parse().unwrap(),
        )
        .unwrap();
        assert_eq!(largest.timestamp(), u64::MAX);
        assert_eq!(largest.assume_utc().timestamp(), u64::MAX);
        assert_eq!(largest.utc().unwrap().timestamp(), u64::MAX);
        assert_eq!(largest.sub_seconds(1).unwrap().timestamp(), u64::MAX - 1);
        assert_eq!(largest.ymd(), (9999, Month::December, 31));
        assert!(matches!(largest.add_seconds(1), Err(Error::Overflow)));

        // At +14:00, u64::MAX UTC would overflow the local second by 14 hours.
        let positive = "+14:00".parse().unwrap();
        assert!(matches!(
            OffsetDateTime::from_utc(UtcDateTime::from_timestamp(u64::MAX), positive),
            Err(Error::Overflow)
        ));
    }

    /// A raw timestamp's millisecond value is a u128; converting it with `as u64`
    /// truncated values above the u64 range into an unrelated small number.
    #[test]
    fn raw_timestamp_millis_saturates_instead_of_truncating() {
        assert_eq!(
            UtcDateTime::from_timestamp(u64::MAX).timestamp_millis(),
            u64::MAX
        );
        assert_eq!(
            UtcDateTime::from_timestamp_millis(u64::MAX).timestamp_millis(),
            u64::MAX
        );
    }

    #[test]
    fn utc_rfc3339_is_zero_padded_and_carries_millis() {
        let dt = UtcDateTime::from_timestamp_millis(1_700_000_123_456);

        assert_eq!(dt.to_rfc3339(), "2023-11-14T22:15:23.456Z");
        assert_eq!(dt.millisecond(), 456);
        assert_eq!(dt.timestamp(), 1_700_000_123);
        assert_eq!(dt.timestamp_millis(), 1_700_000_123_456);
        assert_eq!(dt.ymd_hms(), (2023, Month::November, 14, 22, 15, 23));

        let padded = UtcDateTime::new(2024, Month::January, 2, 3, 4, 5).unwrap();
        assert_eq!(padded.to_rfc3339(), "2024-01-02T03:04:05.000Z");
    }

    #[test]
    fn utc_differences_and_ranges_behave_at_the_boundaries() {
        let start = UtcDateTime::from_timestamp(1_000);
        let end = UtcDateTime::from_timestamp(1_000 + 2 * SECONDS_PER_DAY + 5);

        assert_eq!(end.diff_seconds(&start), (2 * SECONDS_PER_DAY + 5) as i64);
        assert_eq!(
            start.diff_seconds(&end),
            -((2 * SECONDS_PER_DAY + 5) as i64)
        );
        assert_eq!(end.diff_days(&start), 2);
        assert_eq!(start.diff_days(&end), -2);

        assert_eq!(
            end.duration_since(&start).unwrap(),
            Duration::from_secs(2 * SECONDS_PER_DAY + 5)
        );
        assert!(matches!(
            start.duration_since(&end),
            Err(Error::NegativeDuration)
        ));

        // Inclusive endpoints are inside the range, exclusive endpoints are outside it.
        assert!(start.is_between_inclusive(&start, &end));
        assert!(end.is_between_inclusive(&start, &end));
        assert!(!start.is_between_exclusive(&start, &end));
        assert!(!end.is_between_exclusive(&start, &end));

        let middle = UtcDateTime::from_timestamp(1_000 + SECONDS_PER_DAY);
        assert!(middle.is_between_exclusive(&start, &end));
        assert!(middle.is_between_inclusive(&start, &end));
    }

    #[test]
    fn writers_produce_the_same_text_as_the_string_api() {
        let utc = UtcDateTime::from_timestamp_millis(1_700_000_123_456);
        let mut written = String::new();
        utc.write_rfc3339(&mut written).unwrap();
        assert_eq!(written, "2023-11-14T22:15:23.456Z");
        assert_eq!(written, utc.to_rfc3339());
        assert_eq!(format!("{utc}"), utc.to_rfc3339());

        let local = OffsetDateTime::from_utc(utc, "+05:30".parse().unwrap()).unwrap();
        let mut written = String::new();
        local.write_rfc3339(&mut written).unwrap();
        assert_eq!(written, "2023-11-15T03:45:23+05:30");
        assert_eq!(written, local.to_rfc3339());
        assert_eq!(format!("{local}"), local.to_rfc3339());
    }

    /// An offset that carries seconds used to be printed as if it were a whole
    /// number of minutes, naming a different instant than the value holds.
    #[test]
    fn offset_datetime_keeps_offset_seconds_in_its_text_form() {
        let offset: Offset = "+05:30:15".parse().unwrap();
        let local = OffsetDateTime::new(2025, Month::June, 15, 14, 30, 45, offset).unwrap();

        assert_eq!(local.to_rfc3339(), "2025-06-15T14:30:45+05:30:15");
        assert_eq!(format!("{local}"), local.to_rfc3339());
        assert_eq!(local.timestamp(), 1_749_978_030);
    }

    /// The helpers used to compare only whole seconds while `Ord`/`Eq`/`Hash`
    /// compared the full `Duration`, so two values in the same second could be both
    /// equal and ordered. They now agree.
    #[test]
    fn subsecond_comparisons_agree_with_the_derived_order() {
        let start = UtcDateTime::from_timestamp_millis(1_000);
        let middle = UtcDateTime::from_timestamp_millis(1_200);
        let later = UtcDateTime::from_timestamp_millis(1_500);

        assert!(start < middle);
        assert!(middle < later);
        assert!(start.is_before(&middle));
        assert!(middle.is_before(&later));
        assert!(later.is_after(&middle));
        assert!(middle.is_between_exclusive(&start, &later));
        assert!(start.is_between_inclusive(&start, &middle));
        assert!(!middle.is_before(&middle));
        assert!(!middle.is_after(&middle));
    }

    #[test]
    fn offset_datetime_is_compact() {
        // Canonical UTC second + offset; the previous local-storage layout was
        // 24 bytes because it kept a whole UtcDateTime alongside the offset.
        assert!(
            std::mem::size_of::<OffsetDateTime>() <= 16,
            "OffsetDateTime grew back to {} bytes",
            std::mem::size_of::<OffsetDateTime>()
        );
    }

    use proptest::prelude::*;

    proptest! {
        /// A calendar date written into a Unix timestamp and read back has to be the
        /// same date: the two conversions use different algorithms, so only a
        /// round trip catches the one that is off.
        #[test]
        fn a_calendar_date_round_trips_through_its_timestamp(
            (year, month, day, hour, minute, second) in (
                (1970u16..=9999, 1u8..=12).prop_flat_map(|(year, month)| {
                    let month = Month::try_from(month).unwrap();
                    let last_day = month.days_in_month(year);
                    (Just(year), Just(month), 1u8..=last_day)
                }),
                0u8..24,
                0u8..60,
                0u8..60,
            ).prop_map(|((year, month, day), hour, minute, second)| {
                (year, month, day, hour, minute, second)
            })
        ) {
            let dt = UtcDateTime::new(year, month, day, hour, minute, second).unwrap();
            let round_tripped = UtcDateTime::from_timestamp(dt.timestamp());

            prop_assert_eq!(
                round_tripped.ymd_hms(),
                (year, month, day, hour, minute, second)
            );
        }
    }
}
