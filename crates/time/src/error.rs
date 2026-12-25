use std::time::SystemTimeError;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Year must be in 1970..=9999, got {0}")]
    InvalidYear(u16),

    #[error("Day {0} is invalid for the given month")]
    InvalidDay(u8),

    #[error("Hour must be < 24, got {0}")]
    InvalidHour(u8),

    #[error("Minute must be < 60, got {0}")]
    InvalidMinute(u8),

    #[error("Second must be < 60, got {0}")]
    InvalidSecond(u8),

    #[error("System time error: {0}")]
    SystemTime(#[from] SystemTimeError),

    #[error("Arithmetic overflow in date calculation")]
    Overflow,

    #[error("Invalid month value: {0}")]
    InvalidMonth(u8),

    #[error("Time difference would be negative")]
    NegativeDuration,

    #[error("The system time zone offset is unavailable")]
    LocalOffsetUnavailable,
}

pub type Result<T> = std::result::Result<T, Error>;
