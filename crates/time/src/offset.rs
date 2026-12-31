mod error;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

use std::fmt;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

pub use self::error::ParseOffsetError;
#[cfg(unix)]
pub use self::unix::system_utc_offset_secs;
#[cfg(windows)]
pub use self::windows::system_utc_offset_secs;

/// How long a read offset stays usable before the system is asked again, in milliseconds.
///
/// The query is a syscall (`GetTimeZoneInformation` on Windows, `localtime_r` on
/// Unix) and the logger asks for the local time on every record — several times per
/// update cycle at `debug` level. A daylight-saving transition or a time-zone change
/// is picked up within this window, which is far shorter than the daemon's own
/// update interval.
const OFFSET_CACHE_TTL_MS: u64 = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Offset {
    /// UTC offset, in seconds. Range [-50400, 50400]
    pub(super) seconds: i32,
}

impl Offset {
    /// Creates an offset from a number of seconds east of UTC.
    ///
    /// Returns `None` outside the supported range of -14:00 to +14:00.
    #[inline]
    pub const fn from_seconds(seconds: i32) -> Option<Self> {
        if seconds >= -50_400 && seconds <= 50_400 {
            Some(Self { seconds })
        } else {
            None
        }
    }

    /// The system's current UTC offset, or `None` when it cannot be read.
    ///
    /// This used to answer UTC+0 on a failed time-zone query, which looked like a
    /// valid answer and silently moved every local-clock decision an hour or more.
    pub fn local_offset() -> Option<Self> {
        // Validate at the boundary even though both platform queries clamp: the
        // formatter and the offset range rely on every `Offset` being in -14:00..=+14:00.
        cached_system_utc_offset_secs().and_then(Self::from_seconds)
    }

    pub const fn seconds(&self) -> i32 {
        self.seconds
    }
}

/// The system offset, re-read at most once per [`OFFSET_CACHE_TTL_MS`].
///
/// The hit path is two atomic loads plus the elapsed-time read; the mutex is
/// only taken when the value is missing or stale, so concurrent callers never queue
/// behind one another for a cached answer.
/// A failed read is not cached: the next call asks the system again instead of
/// remembering a failure for a minute.
fn cached_system_utc_offset_secs() -> Option<i32> {
    static CACHE: OnceLock<CachedOffset> = OnceLock::new();

    CACHE
        .get_or_init(|| CachedOffset::new(Instant::now()))
        .get(system_utc_offset_secs)
}

/// A value that is re-read only when it has gone stale.
#[derive(Debug)]
struct CachedOffset {
    /// The monotonic instant the millisecond counters below are measured from.
    epoch: Instant,
    /// The last successfully read offset, in seconds east of UTC.
    seconds: AtomicI32,
    /// When [`seconds`] was read, in milliseconds since [`epoch`]; `u64::MAX` means never.
    read_at_ms: AtomicU64,
    /// Serialises refreshes only; a cache hit never takes it.
    refresh: Mutex<()>,
}

impl CachedOffset {
    fn new(epoch: Instant) -> Self {
        Self {
            epoch,
            seconds: AtomicI32::new(0),
            read_at_ms: AtomicU64::new(u64::MAX),
            refresh: Mutex::new(()),
        }
    }

    /// Returns the cached value, asking `read` for a new one once it expires.
    fn get(&self, read: impl FnOnce() -> Option<i32>) -> Option<i32> {
        self.get_at(self.elapsed_ms(), read)
    }

    /// [`get`](Self::get) with the clock supplied, so the expiry is testable.
    fn get_at(&self, now_ms: u64, read: impl FnOnce() -> Option<i32>) -> Option<i32> {
        if let Some(seconds) = self.cached(now_ms) {
            return Some(seconds);
        }

        // Only the expiry path takes the mutex. Whoever gets it first reads the
        // system; the others re-check and use the value that one stored. A poisoned
        // mutex must not fail a timestamp: the atomics are still coherent, and the
        // guard only orders refreshes.
        let _refresh = self
            .refresh
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(seconds) = self.cached(now_ms) {
            return Some(seconds);
        }

        let seconds = read()?;
        self.seconds.store(seconds, Ordering::Relaxed);
        // Publish the value before the timestamp that makes it visible to readers.
        self.read_at_ms.store(now_ms, Ordering::Release);

        Some(seconds)
    }

    /// The cached value if it is still inside the TTL.
    fn cached(&self, now_ms: u64) -> Option<i32> {
        let read_at = self.read_at_ms.load(Ordering::Acquire);
        if read_at == u64::MAX {
            return None;
        }
        // A caller can sample its clock before the thread that refreshed the cache
        // stores its timestamp. That negative age is a fresh entry, not an expired
        // one; wrapping it would make the entry look ~584 million years old and
        // trigger a second refresh that moves the timestamp backwards.
        if now_ms.saturating_sub(read_at) >= OFFSET_CACHE_TTL_MS {
            return None;
        }

        Some(self.seconds.load(Ordering::Relaxed))
    }

    fn elapsed_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }
}

impl fmt::Display for Offset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        crate::format::write_offset(f, self.seconds)
    }
}

impl std::str::FromStr for Offset {
    type Err = ParseOffsetError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let b = s.as_bytes();
        let invalid = || ParseOffsetError::InvalidFormat(s.to_string());

        // Only "+HH:MM" and "+HH:MM:SS" are accepted. Checking the shape before
        // touching the digits also keeps every index below in bounds.
        if b.len() != 6 && b.len() != 9 {
            return Err(invalid());
        }

        let sign: i32 = match b[0] {
            b'+' => 1,
            b'-' => -1,
            _ => return Err(invalid()),
        };

        // Parse two-digit hour
        let hours = two_digits(b[1], b[2]).ok_or_else(invalid)?;

        // Must be followed by ':'
        if b[3] != b':' {
            return Err(invalid());
        }

        // Parse two-digit minute
        let minutes = two_digits(b[4], b[5]).ok_or_else(invalid)?;
        if minutes > 59 {
            return Err(ParseOffsetError::InvalidMinute(minutes));
        }

        let mut total_secs = hours * 3600 + minutes * 60;

        // Optional seconds part
        if b.len() == 9 {
            if b[6] != b':' {
                return Err(invalid());
            }
            let seconds = two_digits(b[7], b[8]).ok_or_else(invalid)?;
            if seconds > 59 {
                return Err(ParseOffsetError::InvalidSecond(seconds));
            }
            total_secs += seconds;
        }

        let final_seconds = sign * total_secs as i32;
        if !(-50400..=50400).contains(&final_seconds) {
            return Err(ParseOffsetError::OutOfRange(final_seconds));
        }

        Ok(Offset {
            seconds: final_seconds,
        })
    }
}

/// Parses two ASCII digits into a value in 0..=99.
fn two_digits(high: u8, low: u8) -> Option<u32> {
    Some(u32::from(digit(high)?) * 10 + u32::from(digit(low)?))
}

/// Convert a byte to a digit 0..=9
fn digit(b: u8) -> Option<u8> {
    if b.is_ascii_digit() {
        Some(b - b'0')
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::Offset;
    use super::ParseOffsetError;
    use super::{CachedOffset, OFFSET_CACHE_TTL_MS};
    use std::time::Instant;

    // =========================================================
    // 1. Roundtrip consistency from_seconds / seconds
    // =========================================================

    #[test]
    fn test_roundtrip_zero() {
        let o = Offset { seconds: 0 };
        assert_eq!(o.seconds(), 0);
    }

    #[test]
    fn from_seconds_accepts_only_the_representable_range() {
        for seconds in [-50_400, -18_000, 0, 19_800, 50_400] {
            assert_eq!(
                Offset::from_seconds(seconds).map(|offset| offset.seconds()),
                Some(seconds)
            );
        }
        assert_eq!(Offset::from_seconds(-50_401), None);
        assert_eq!(Offset::from_seconds(50_401), None);
    }

    #[test]
    fn test_roundtrip_positive_whole_hour() {
        // UTC+8 (Beijing)
        let o = Offset { seconds: 8 * 3600 };
        assert_eq!(o.seconds(), 28800);
    }

    #[test]
    fn test_roundtrip_negative_whole_hour() {
        // UTC-5 (New York EST)
        let o = Offset { seconds: -5 * 3600 };
        assert_eq!(o.seconds(), -18000);
    }

    #[test]
    fn test_roundtrip_half_hour() {
        // UTC+5:30 (India IST)
        let o = Offset {
            seconds: 5 * 3600 + 30 * 60,
        };
        assert_eq!(o.seconds(), 19800);
    }

    #[test]
    fn test_roundtrip_negative_half_hour() {
        // UTC-9:30 (Marquesas Islands)
        let o = Offset {
            seconds: -(9 * 3600 + 30 * 60),
        };
        assert_eq!(o.seconds(), -34200);
    }

    #[test]
    fn test_roundtrip_quarter_hour() {
        // UTC+5:45 (Nepal NPT)
        let o = Offset {
            seconds: 5 * 3600 + 45 * 60,
        };
        assert_eq!(o.seconds(), 20700);
    }

    #[test]
    fn test_roundtrip_max() {
        // UTC+14:00 (maximum legal offset)
        let o = Offset { seconds: 14 * 3600 };
        assert_eq!(o.seconds(), 50400);
    }

    #[test]
    fn test_roundtrip_min() {
        // UTC-12:00 (minimum legal offset)
        let o = Offset {
            seconds: -12 * 3600,
        };
        assert_eq!(o.seconds(), -43200);
    }

    #[test]
    fn test_roundtrip_with_seconds() {
        // Rare offset with seconds (historical LMT)
        let o = Offset {
            seconds: 3 * 3600 + 7 * 60 + 33,
        };
        assert_eq!(o.seconds(), 3 * 3600 + 7 * 60 + 33);
    }

    // =========================================================
    // 2. Display formatting
    // =========================================================

    #[test]
    fn test_display_utc() {
        assert_eq!(Offset { seconds: 0 }.to_string(), "+00:00");
    }

    #[test]
    fn test_display_positive_whole_hours() {
        assert_eq!(Offset { seconds: 9 * 3600 }.to_string(), "+09:00"); // Tokyo
    }

    #[test]
    fn test_display_negative_whole_hours() {
        assert_eq!(Offset { seconds: -5 * 3600 }.to_string(), "-05:00"); // New York EST
    }

    #[test]
    fn test_display_positive_half_hour() {
        assert_eq!(
            Offset {
                seconds: 5 * 3600 + 30 * 60
            }
            .to_string(),
            "+05:30"
        ); // India IST
    }

    #[test]
    fn test_display_negative_half_hour() {
        assert_eq!(
            Offset {
                seconds: -(9 * 3600 + 30 * 60)
            }
            .to_string(),
            "-09:30"
        );
    }

    #[test]
    fn test_display_quarter_hour() {
        assert_eq!(
            Offset {
                seconds: 5 * 3600 + 45 * 60
            }
            .to_string(),
            "+05:45"
        ); // Nepal NPT
    }

    #[test]
    fn test_display_max_offset() {
        assert_eq!(Offset { seconds: 14 * 3600 }.to_string(), "+14:00");
    }

    #[test]
    fn test_display_min_offset() {
        assert_eq!(
            Offset {
                seconds: -12 * 3600
            }
            .to_string(),
            "-12:00"
        );
    }

    #[test]
    fn test_display_with_seconds_positive() {
        // +00:09:21 — historical local mean time offset
        let o = Offset {
            seconds: 9 * 60 + 21,
        };
        assert_eq!(o.to_string(), "+00:09:21");
    }

    #[test]
    fn test_display_with_seconds_negative() {
        let o = Offset {
            seconds: -(5 * 3600 + 30 * 60 + 15),
        };
        assert_eq!(o.to_string(), "-05:30:15");
    }

    #[test]
    fn test_display_seconds_zero_omitted() {
        // Ensure seconds part ":00" is not output for whole minutes
        let s = Offset { seconds: 3600 }.to_string();
        assert!(
            !s.ends_with(":00:00"),
            "Should not output extra :00 seconds"
        );
        assert_eq!(s, "+01:00");
    }

    #[test]
    fn test_display_leading_zeros() {
        // Hours and minutes must be zero-padded
        assert_eq!(Offset { seconds: 30 * 60 }.to_string(), "+00:30");
    }

    // =========================================================
    // 3. Sign boundaries
    // =========================================================

    #[test]
    fn test_sign_positive_one_second() {
        assert_eq!(Offset { seconds: 1 }.to_string(), "+00:00:01");
    }

    #[test]
    fn test_sign_negative_one_second() {
        assert_eq!(Offset { seconds: -1 }.to_string(), "-00:00:01");
    }

    #[test]
    fn test_sign_exactly_zero_is_positive() {
        // UTC displays as +00:00
        assert!(Offset { seconds: 0 }.to_string().starts_with('+'));
    }

    // =========================================================
    // 4. Real-world timezone snapshots
    // =========================================================

    #[test]
    fn test_real_world_kolkata() {
        // Asia/Kolkata  UTC+5:30
        let o = Offset { seconds: 19800 };
        assert_eq!(o.to_string(), "+05:30");
    }

    #[test]
    fn test_real_world_kathmandu() {
        // Asia/Kathmandu  UTC+5:45
        let o = Offset { seconds: 20700 };
        assert_eq!(o.to_string(), "+05:45");
    }

    #[test]
    fn test_real_world_marquesas() {
        // Pacific/Marquesas  UTC-9:30
        let o = Offset { seconds: -34200 };
        assert_eq!(o.to_string(), "-09:30");
    }

    #[test]
    fn test_real_world_lord_howe() {
        // Australia/Lord_Howe  daylight saving UTC+11:00, standard UTC+10:30
        let o = Offset {
            seconds: 10 * 3600 + 30 * 60,
        };
        assert_eq!(o.to_string(), "+10:30");
    }

    #[test]
    fn test_real_world_newfoundland() {
        // America/St_Johns  UTC-3:30
        let o = Offset {
            seconds: -(3 * 3600 + 30 * 60),
        };
        assert_eq!(o.to_string(), "-03:30");
    }

    // =========================================================
    // 5. Field derivation / trait implementations
    // =========================================================

    #[test]
    fn test_copy_semantics() {
        // If Offset is Copy, the original remains usable after assignment
        let a = Offset { seconds: 3600 };
        let b = a; // would fail to compile if not Copy
        assert_eq!(a.seconds(), b.seconds());
    }

    // =========================================================
    // FromStr tests
    // =========================================================

    #[test]
    fn test_parse_utc() {
        let o: Offset = "+00:00".parse().unwrap();
        assert_eq!(o.seconds(), 0);
        // also accept negative zero
        let o: Offset = "-00:00".parse().unwrap();
        assert_eq!(o.seconds(), 0);
    }

    #[test]
    fn test_parse_positive_whole_hour() {
        let o: Offset = "+08:00".parse().unwrap();
        assert_eq!(o.seconds(), 8 * 3600);
    }

    #[test]
    fn test_parse_negative_whole_hour() {
        let o: Offset = "-05:00".parse().unwrap();
        assert_eq!(o.seconds(), -5 * 3600);
    }

    #[test]
    fn test_parse_positive_half_hour() {
        let o: Offset = "+05:30".parse().unwrap();
        assert_eq!(o.seconds(), 19800);
    }

    #[test]
    fn test_parse_negative_half_hour() {
        let o: Offset = "-09:30".parse().unwrap();
        assert_eq!(o.seconds(), -34200);
    }

    #[test]
    fn test_parse_quarter_hour() {
        let o: Offset = "+05:45".parse().unwrap();
        assert_eq!(o.seconds(), 20700);
    }

    #[test]
    fn test_parse_with_seconds() {
        let o: Offset = "+03:07:33".parse().unwrap();
        assert_eq!(o.seconds(), 3 * 3600 + 7 * 60 + 33);
    }

    #[test]
    fn test_parse_negative_with_seconds() {
        let o: Offset = "-05:30:15".parse().unwrap();
        assert_eq!(o.seconds(), -(5 * 3600 + 30 * 60 + 15));
    }

    #[test]
    fn test_parse_max_offset() {
        let o: Offset = "+14:00".parse().unwrap();
        assert_eq!(o.seconds(), 50400);
    }

    #[test]
    fn test_parse_min_offset() {
        let o: Offset = "-14:00".parse().unwrap();
        assert_eq!(o.seconds(), -50400);
    }

    #[test]
    fn test_parse_leading_zeros() {
        let o: Offset = "+00:30".parse().unwrap();
        assert_eq!(o.seconds(), 1800);
    }

    // === Invalid inputs ===

    #[test]
    fn test_parse_missing_sign() {
        "00:30".parse::<Offset>().unwrap_err();
    }

    #[test]
    fn test_parse_wrong_sign() {
        "*05:00".parse::<Offset>().unwrap_err();
    }

    #[test]
    fn test_parse_missing_colon() {
        "+0800".parse::<Offset>().unwrap_err();
    }

    #[test]
    fn test_parse_too_short() {
        "+0".parse::<Offset>().unwrap_err();
    }

    #[test]
    fn test_parse_too_long() {
        "+05:00:00:00".parse::<Offset>().unwrap_err();
    }

    #[test]
    fn test_parse_non_digit_hour() {
        "+0A:00".parse::<Offset>().unwrap_err();
    }

    #[test]
    fn test_parse_minutes_out_of_range() {
        assert_eq!(
            "+05:60".parse::<Offset>().unwrap_err().to_string(),
            ParseOffsetError::InvalidMinute(60).to_string()
        );
    }

    #[test]
    fn test_parse_seconds_out_of_range() {
        assert_eq!(
            "+05:30:60".parse::<Offset>().unwrap_err().to_string(),
            ParseOffsetError::InvalidSecond(60).to_string()
        );
    }

    #[test]
    fn test_parse_offset_out_of_range_positive() {
        assert_eq!(
            "+14:01".parse::<Offset>().unwrap_err().to_string(),
            ParseOffsetError::OutOfRange(50460).to_string()
        );
    }

    #[test]
    fn test_parse_offset_out_of_range_negative() {
        assert_eq!(
            "-14:01".parse::<Offset>().unwrap_err().to_string(),
            ParseOffsetError::OutOfRange(-50460).to_string()
        );
    }

    #[test]
    fn test_parse_roundtrip_display() {
        // Pick several offsets randomly to ensure parse(display(o)) == o
        let offsets = vec![
            Offset { seconds: 0 },
            Offset { seconds: 28800 },
            Offset { seconds: -18000 },
            Offset { seconds: 19800 },
            Offset { seconds: -34200 },
            Offset { seconds: 20700 },
            Offset {
                seconds: 9 * 60 + 21,
            },
            Offset {
                seconds: -(5 * 3600 + 30 * 60 + 15),
            },
            Offset { seconds: 50400 },
            Offset { seconds: -50400 },
        ];

        for original in offsets {
            let s = original.to_string();
            let parsed: Offset = s.parse().unwrap();
            assert_eq!(
                parsed.seconds(),
                original.seconds(),
                "failed for offset {}",
                s
            );
        }
    }

    // ── CachedOffset ─────────────────────────────────────────────────────────

    #[test]
    fn the_offset_is_read_once_within_the_ttl() {
        use std::cell::Cell;

        let cache = CachedOffset::new(Instant::now());
        let reads = Cell::new(0);
        let start = 1_000;

        let read = || {
            reads.set(reads.get() + 1);
            Some(3600)
        };

        assert_eq!(cache.get_at(start, read), Some(3600));
        assert_eq!(cache.get_at(start + 1_000, read), Some(3600));
        assert_eq!(
            reads.get(),
            1,
            "a cached offset must not ask the system again"
        );
    }

    #[test]
    fn the_offset_is_reread_once_the_ttl_elapses() {
        use std::cell::Cell;

        let cache = CachedOffset::new(Instant::now());
        let offset = Cell::new(3600);
        let start = 1_000;

        assert_eq!(cache.get_at(start, || Some(offset.get())), Some(3600));

        offset.set(7200);

        // Still inside the window: the daylight-saving transition or the time-zone
        // change is not picked up yet.
        assert_eq!(
            cache.get_at(start + OFFSET_CACHE_TTL_MS - 1, || Some(offset.get())),
            Some(3600)
        );

        // At the boundary the system is asked again.
        assert_eq!(
            cache.get_at(start + OFFSET_CACHE_TTL_MS, || Some(offset.get())),
            Some(7200)
        );
    }

    /// A failed read must not be remembered as a one-minute answer: the next call asks
    /// the system again, and the first success is cached normally.
    #[test]
    fn a_failed_offset_read_is_not_cached() {
        let cache = CachedOffset::new(Instant::now());

        assert_eq!(cache.get_at(0, || None), None);
        assert_eq!(
            cache.get_at(1_000, || Some(28800)),
            Some(28800),
            "the failed answer was not kept for the TTL"
        );
        assert_eq!(cache.get_at(2_000, || panic!("cached")), Some(28800));
    }

    #[test]
    fn the_cache_starts_empty() {
        let cache = CachedOffset::new(Instant::now());
        assert_eq!(cache.cached(0), None);
    }

    /// A thread can sample its clock before another thread stores the refreshed
    /// timestamp. That earlier sample must still hit the fresh entry; treating the
    /// negative age as huge would issue a second system read and move the timestamp
    /// backwards.
    #[test]
    fn a_sample_taken_before_the_refresh_still_uses_the_cached_value() {
        let cache = CachedOffset::new(Instant::now());
        assert_eq!(cache.get_at(1_000, || Some(3600)), Some(3600));
        assert_eq!(
            cache.get_at(500, || panic!("a fresh entry must not be refreshed")),
            Some(3600)
        );
        assert_eq!(cache.cached(500), Some(3600));
    }

    /// The cache hit must not serialise concurrent readers: only the first caller
    /// reads the system, and the rest find its answer without taking the refresh
    /// lock for anything more than the re-check inside it.
    #[test]
    fn concurrent_callers_share_one_refresh() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Barrier};

        let cache = Arc::new(CachedOffset::new(Instant::now()));
        let reads = Arc::new(AtomicUsize::new(0));
        let start = Arc::new(Barrier::new(8));

        let handles: Vec<_> = (0..8)
            .map(|_| {
                let cache = Arc::clone(&cache);
                let reads = Arc::clone(&reads);
                let start = Arc::clone(&start);
                std::thread::spawn(move || {
                    start.wait();
                    cache.get_at(1_000, || {
                        reads.fetch_add(1, Ordering::SeqCst);
                        Some(28_800)
                    })
                })
            })
            .collect();

        for handle in handles {
            assert_eq!(handle.join().unwrap(), Some(28_800));
        }
        assert_eq!(reads.load(Ordering::SeqCst), 1);
    }

    use proptest::prelude::*;

    proptest! {
        /// Display and FromStr are a pair: any offset the type can hold has to
        /// survive the trip, not only the round time zones the table above lists.
        #[test]
        fn display_and_parse_round_trip(seconds in -50400i32..=50400) {
            let offset = Offset { seconds };
            let parsed: Offset = offset.to_string().parse().unwrap();

            prop_assert_eq!(parsed, offset);
        }
    }
}
