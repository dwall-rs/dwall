/// The system's current UTC offset, or `None` when the C library cannot report one.
///
/// `localtime_r` returns null on failure and `time` returns -1; reading the zeroed
/// `tm` as before claimed UTC+0. The offset is clamped to the range `Offset` accepts.
pub fn system_utc_offset_secs() -> Option<i32> {
    unsafe {
        let ts = libc::time(std::ptr::null_mut());
        if ts == -1 {
            return None;
        }

        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&ts, &mut tm).is_null() {
            return None;
        }

        let seconds = i32::try_from(tm.tm_gmtoff).ok()?;
        Some(seconds.clamp(-14 * 60 * 60, 14 * 60 * 60))
    }
}
