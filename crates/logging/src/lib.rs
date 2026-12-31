use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use std::{env, fmt, io::Write, str::FromStr};

// Only the debug formatter asks whether stderr is a terminal.
#[cfg(debug_assertions)]
use std::io::IsTerminal;

use log::{LevelFilter, Log, SetLoggerError, set_boxed_logger, set_max_level};
use time::{OffsetDateTime, UtcDateTime};

mod macros;
#[cfg(debug_assertions)]
mod rich;

/// The `log` crate, re-exported so the macros in this crate can be expanded
/// without the caller having to depend on the exact same `log` version.
#[doc(hidden)]
pub use log;

#[doc(hidden)]
pub const LOG_MAX_LEVEL_INFO: bool = cfg!(feature = "max-level-info");

pub struct Logger {
    level: LevelFilter,
    targets: Option<Vec<(String, LevelFilter)>>,
    #[cfg(not(debug_assertions))]
    output: ProductionOutput,
}

/// The size at which the live log is rotated at runtime.
///
/// Rotation at process start alone leaves a daemon that is never restarted growing its
/// log without bound. Together with [`MAX_BACKUP_LOGS`] this bounds the log
/// directory at six files.
#[cfg_attr(debug_assertions, allow(dead_code))]
const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

/// How long to keep logging into an oversized file after a rotation was refused.
///
/// Windows refuses to rename a file another handle has open without delete sharing
/// (a log viewer, an antivirus scanner). Retrying the rename on every line would make
/// logging expensive exactly while the log is already large; not retrying at all would
/// grow the file without bound, which the rotation exists to prevent.
const ROTATION_RETRY_INTERVAL: Duration = Duration::from_secs(60);

/// The live log file, rotated once it grows past [`MAX_LOG_BYTES`].
///
/// The handle lives behind a mutex because [`Log::log`] takes `&self`, and it is an
/// `Option` so a rotation can close the file before renaming it: Windows refuses
/// to rename a file that is still open. Every failure drops the line instead of panicking.
#[cfg_attr(debug_assertions, allow(dead_code))]
struct LogFile {
    path: PathBuf,
    file: std::sync::Mutex<Option<std::fs::File>>,
    /// Bytes written to the current file, so the size check needs no metadata call.
    written: AtomicU64,
    /// When a refused rotation may be tried again; `None` means it may be tried now.
    rotation_retry_at: std::sync::Mutex<Option<Instant>>,
}

#[cfg_attr(debug_assertions, allow(dead_code))]
impl LogFile {
    /// Wraps an already-open file, counting what it already holds.
    fn new(path: PathBuf, file: std::fs::File) -> Self {
        let written = file.metadata().map(|metadata| metadata.len()).unwrap_or(0);

        Self {
            path,
            file: std::sync::Mutex::new(Some(file)),
            written: AtomicU64::new(written),
            rotation_retry_at: std::sync::Mutex::new(None),
        }
    }

    /// Opens the log for appending, creating it when a rotation removed it.
    fn open_append(path: &Path) -> std::io::Result<std::fs::File> {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
    }

    /// Opens a fresh append handle for `path`, for the runtime-rotation tests.
    #[cfg(test)]
    fn open(path: &Path) -> std::io::Result<Self> {
        let file = Self::open_append(path)?;

        Ok(Self::new(path.to_path_buf(), file))
    }

    /// Appends one already-formatted line, rotating first once the file is too large.
    ///
    /// Never panics: a poisoned mutex or an unusable path drops the line.
    fn write_line(&self, line: &str) {
        let Ok(mut file) = self.file.lock() else {
            return;
        };

        let now = Instant::now();

        // A rotation closes the handle before renaming, and the reopen can fail (the
        // directory vanished, an ACL denies create). The slot then stayed empty and
        // every later line was dropped for the life of the process — and this is the
        // logger, so it could not even say so. Retry, at most once a minute.
        if file.is_none() && self.rotation_is_due(now) {
            match Self::open_append(&self.path) {
                Ok(handle) => *file = Some(handle),
                Err(_) => self.defer_rotation(now),
            }
        }
        if self.written.load(Ordering::Relaxed) >= MAX_LOG_BYTES && self.rotation_is_due(now) {
            self.rotate(&mut file, now);
        }

        if let Some(file) = file.as_mut() {
            let _ = writeln!(file, "{line}");
            self.written
                .fetch_add(line.len() as u64 + 1, Ordering::Relaxed);
        }
    }

    /// Records when a refused rotation (or a failed reopen) may be tried again.
    fn defer_rotation(&self, now: Instant) {
        if let Ok(mut retry_at) = self.rotation_retry_at.lock() {
            *retry_at = Some(now + ROTATION_RETRY_INTERVAL);
        }
    }

    /// Whether a refused rotation has waited long enough to be tried again.
    fn rotation_is_due(&self, now: Instant) -> bool {
        let Ok(retry_at) = self.rotation_retry_at.lock() else {
            return true;
        };

        !matches!(*retry_at, Some(retry_at) if now < retry_at)
    }

    /// Moves the live file into `backup/` and reopens a fresh one.
    ///
    /// The handle is closed first, then [`rotate_log_file`] applies the same
    /// five-file cap the startup path uses. A refused rotation (another process holds
    /// the file) keeps the size counter above the limit and schedules the next attempt
    /// instead of pretending the file is fresh: resetting it made the file grow in
    /// further five-megabyte steps without bound. The new handle is opened either way,
    /// so logging continues.
    fn rotate(&self, slot: &mut Option<std::fs::File>, now: Instant) {
        if let Some(mut file) = slot.take() {
            let _ = file.flush();
        }

        if rotate_log_file(&self.path).is_ok() {
            self.written.store(0, Ordering::Relaxed);
            if let Ok(mut retry_at) = self.rotation_retry_at.lock() {
                *retry_at = None;
            }
        } else {
            self.defer_rotation(now);
        }

        match Self::open_append(&self.path) {
            Ok(file) => *slot = Some(file),
            Err(_) => self.defer_rotation(now),
        }
    }

    fn flush(&self) {
        if let Ok(mut file) = self.file.lock()
            && let Some(file) = file.as_mut()
        {
            let _ = file.flush();
        }
    }
}

#[cfg(not(debug_assertions))]
enum ProductionOutput {
    Stderr,
    File(LogFile),
}

impl Logger {
    pub fn with_level(mut self, level: LevelFilter) -> Self {
        self.level = level;
        self
    }

    /// Adds a target filter using the current log level set on this `Logger`.
    ///
    /// # ⚠️ Order-Dependent
    ///
    /// This method captures `self.level` **at the time of the call**.
    /// If you want the target to use a custom level, you **must** call
    /// [`with_level`](Logger::with_level) **before** calling this method.
    ///
    /// # Examples
    ///
    /// ```ignore
    /// // ✅ Correct: level is set before adding the target
    /// Logger::default()
    ///     .with_level(LevelFilter::Info)
    ///     .with_target("my_crate");
    ///
    /// // ❌ Wrong: target is added before level is set,
    /// //    so it captures the default level instead of Info
    /// Logger::default()
    ///     .with_target("my_crate")
    ///     .with_level(LevelFilter::Info);
    /// ```
    ///
    /// To set a specific level for a target without this ordering constraint,
    /// use [`with_target_level`](Logger::with_target_level) instead.
    pub fn with_target(mut self, target: &str) -> Self {
        if let Some(targets) = &mut self.targets {
            targets.push((target.to_string(), self.level));
        } else {
            self.targets = Some(vec![(target.to_string(), self.level)]);
        }
        self
    }

    pub fn with_target_level(mut self, target: &str, level: LevelFilter) -> Self {
        if let Some(targets) = &mut self.targets {
            targets.push((target.to_string(), level));
        } else {
            self.targets = Some(vec![(target.to_string(), level)]);
        }
        self
    }

    #[cfg(not(debug_assertions))]
    pub fn with_file_path(mut self, path: std::path::PathBuf) -> std::io::Result<Self> {
        // A refused rotation is normal on Windows — a log viewer or a scanner holds
        // the file open without delete sharing — and the runtime rotation already
        // tolerates it. Failing here instead turned that into a daemon that refuses
        // to start at sign-in, with no window to show the reason.
        let rotated = match rotate_log_file(&path) {
            Ok(()) => true,
            Err(e) => {
                // The logger is not installed yet, so `eprintln!` is the only channel
                // left; this mirrors the runtime rotation's own failure handling.
                eprintln!("dwall: could not rotate {}: {e}", path.display());
                false
            }
        };

        let file = open_log_file(&path, rotated)?;

        self.output = ProductionOutput::File(LogFile::new(path, file));
        Ok(self)
    }

    pub fn init(self) -> std::result::Result<(), SetLoggerError> {
        set_max_level(self.effective_max_level());
        set_boxed_logger(Box::new(self))
    }

    /// The level handed to `log`'s global filter.
    ///
    /// That filter runs *before* [`Log::enabled`], so it has to allow the highest
    /// configured level — otherwise a per-target level above the global one could
    /// never take effect. Per-target filtering then narrows the records down again.
    fn effective_max_level(&self) -> LevelFilter {
        let highest_target = self
            .targets
            .as_ref()
            .and_then(|targets| targets.iter().map(|(_, level)| *level).max());

        highest_target.map_or(self.level, |level| level.max(self.level))
    }
}

impl Log for Logger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        match self.targets {
            None => metadata.level() <= self.level,
            Some(ref targets) => targets
                .iter()
                .find(|(name, _level)| metadata.target().starts_with(name))
                .is_some_and(|(_name, level)| metadata.level() <= *level),
        }
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }

        // Keep the timestamp as a value and format it straight into the record, so
        // the common path never builds a temporary String for it.
        let timestamp = match OffsetDateTime::now_local() {
            Ok(dt) => LogTimestamp::Local(dt),
            Err(_) => LogTimestamp::Utc(UtcDateTime::now()),
        };

        #[cfg(debug_assertions)]
        {
            let file = record.file().unwrap_or("<unknown>");
            let line = record.line().unwrap_or(0);
            let msg = record.args().to_string();

            //   2026-06-01T01:27:42+08:00 ERROR  Reading configuration file, path: C:\Users\…\config.toml
            //     at src\config.rs:79

            if std::io::stderr().is_terminal() {
                use crate::rich::{
                    BOLD, CYAN, DIM, ITALIC, MAGENTA, RED, RESET, WHITE, YELLOW, restore_color,
                };

                let (level_color, level_str) = match record.level() {
                    log::Level::Error => (RED, "ERROR"),
                    log::Level::Warn => (YELLOW, "WARN "),
                    log::Level::Info => (CYAN, "INFO "),
                    log::Level::Debug => (WHITE, "DEBUG"),
                    log::Level::Trace => (MAGENTA, "TRACE"),
                };

                let msg = restore_color(&msg, level_color);
                let _ = writeln!(
                    std::io::stderr(),
                    "  {DIM}{timestamp}{RESET} \
                     {BOLD}{level_color}{level_str}{RESET} {level_color}{msg}{RESET}\n    \
                     {DIM}{ITALIC}at{RESET} {file}:{line}\n",
                );
            } else {
                // Redirected output (file, pipe, CI) must not receive escape codes.
                // The message body already carries the styling `__fmt_key` added at
                // macro expansion, so writing the record as-is leaked it here.
                let _ = write_record_without_escapes(&mut std::io::stderr(), &timestamp, record);
            }
        }

        #[cfg(not(debug_assertions))]
        {
            match &self.output {
                ProductionOutput::Stderr => {
                    let mut stderr = std::io::stderr().lock();
                    let _ = write_record(&mut stderr, &timestamp, record);
                }
                ProductionOutput::File(log_file) => {
                    log_file.write_line(&format_record(&timestamp, record));
                }
            }
        }
    }

    fn flush(&self) {
        #[cfg(debug_assertions)]
        {
            let _ = std::io::stderr().flush();
        }

        #[cfg(not(debug_assertions))]
        {
            match &self.output {
                ProductionOutput::Stderr => {
                    let _ = std::io::stderr().flush();
                }
                ProductionOutput::File(log_file) => log_file.flush(),
            }
        }
    }
}

/// One record's timestamp: local time when the offset is available, UTC otherwise.
///
/// Formatting is delegated to the time types' allocation-free `Display`, which lets
/// the record writers below write the timestamp directly into their output.
enum LogTimestamp {
    Local(OffsetDateTime),
    Utc(UtcDateTime),
}

impl fmt::Display for LogTimestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local(dt) => fmt::Display::fmt(dt, f),
            Self::Utc(dt) => fmt::Display::fmt(dt, f),
        }
    }
}

/// Formats one record in the plain shape shared by pipes, files and release builds.
///
/// Split out of Log::log so a test can capture the format in a buffer instead of
/// stderr, and so the redirected and release paths cannot drift apart. LogFile
/// takes the finished line, because it owns the rotation policy the write needs.
fn format_record<T: fmt::Display + ?Sized>(timestamp: &T, record: &log::Record<'_>) -> String {
    let level_str = match record.level() {
        log::Level::Error => "ERROR",
        log::Level::Warn => "WARN",
        log::Level::Info => "INFO",
        log::Level::Debug => "DEBUG",
        log::Level::Trace => "TRACE",
    };

    let location = match (record.file(), record.line()) {
        (Some(file), Some(line)) => format!(" at {file}:{line}"),
        _ => String::new(),
    };

    format!(
        "{timestamp} {level_str} [{}] {}{location}",
        record.target(),
        record.args(),
    )
}

/// Writes one record in the plain shape shared by pipes, files and release builds.
#[doc(hidden)]
pub fn write_record<T: fmt::Display + ?Sized>(
    out: &mut dyn std::io::Write,
    timestamp: &T,
    record: &log::Record<'_>,
) -> std::io::Result<()> {
    writeln!(out, "{}", format_record(timestamp, record))
}

/// Writes a record for redirected output, with the debug formatter's styling removed.
///
/// In debug builds every key in the message is wrapped by `__fmt_key` at macro
/// expansion, independently of where stderr points. The terminal branch styles the
/// whole line; a file or pipe must get the same text without the escape sequences.
#[cfg(debug_assertions)]
fn write_record_without_escapes<T: fmt::Display + ?Sized>(
    out: &mut dyn std::io::Write,
    timestamp: &T,
    record: &log::Record<'_>,
) -> std::io::Result<()> {
    writeln!(
        out,
        "{}",
        strip_ansi_escapes(&format_record(timestamp, record))
    )
}

/// Removes ANSI CSI escape sequences from `text`.
#[cfg(debug_assertions)]
fn strip_ansi_escapes(text: &str) -> String {
    let mut stripped = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();

    while let Some(character) = characters.next() {
        if character != '\u{1b}' || characters.peek() != Some(&'[') {
            stripped.push(character);
            continue;
        }

        // Consume "[...<final byte>"; the final byte is in the range 0x40..=0x7e.
        characters.next();
        for parameter in characters.by_ref() {
            if ('@'..='~').contains(&parameter) {
                break;
            }
        }
    }

    stripped
}

/// Opens the live log for writing.
///
/// After a rotation the previous file is gone, so the new one starts empty. When the
/// rotation was refused the old file is still there and has to be kept: truncating it
/// would destroy the history that explains why the rotation was refused.
#[cfg_attr(debug_assertions, allow(dead_code))]
fn open_log_file(path: &Path, rotated: bool) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.create(true).write(true);

    if rotated {
        options.truncate(true);
    } else {
        options.append(true);
    }

    options.open(path)
}

impl Default for Logger {
    fn default() -> Self {
        Self {
            level: get_log_level(),
            targets: None,
            #[cfg(not(debug_assertions))]
            output: ProductionOutput::Stderr,
        }
    }
}

/// The level used when neither the runtime nor the build-time environment names one.
///
/// `build.rs` embeds `DWALL_LOG=debug` for every build without `max-level-info`
/// (debug and release alike), so this default is only reached by a `max-level-info`
/// build with no environment override — and `Info` is the level the release pipeline
/// is meant to surface. A `Trace` default for debug builds used to live here, but the
/// injected variable made that branch unreachable.
const fn default_log_level() -> LevelFilter {
    LevelFilter::Info
}

/// Get log level from environment variable
///
/// Accepts a plain level (`debug`) as well as the `env_logger`-style forms people
/// reach for out of habit (`dwall=debug`, `dwall=debug,tauri=info`), but only the
/// first directive is honoured: it supplies the logger's global level.
///
/// This is a documented limitation, not an accident. The [`Logger`] built from this
/// level does support per-target levels, added with [`with_target_level`], and the
/// environment's remaining directives are deliberately not turned into those filters:
/// a target filter makes [`Log::enabled` match by prefix only, which would drop
/// every other target. A value like `dwall=info,tauri=warn` therefore still means
/// info for everything.
fn get_log_level() -> LevelFilter {
    let from_env = env::var("DWALL_LOG").or_else(|_| env::var("RUST_LOG")).ok();

    from_env
        .as_deref()
        .or(option_env!("DWALL_LOG"))
        .and_then(parse_log_level)
        .unwrap_or_else(default_log_level)
}

/// Parses `debug`, `dwall=debug` or `dwall=debug,tauri=info` into the global level.
///
/// Only the first directive is read; the rest are dropped, for the reason documented
/// on [`get_log_level`]. A leading `target=` prefix on that directive is ignored, so
/// its level applies to every target.
fn parse_log_level(value: &str) -> Option<LevelFilter> {
    // Use the first directive, then the part after its optional `target=` prefix.
    let directive = value.trim().split(',').next()?.trim();
    let level = directive.rsplit('=').next()?.trim();

    LevelFilter::from_str(level).ok()
}

/// In debug builds, wraps the key name with ANSI bold-italic escape codes.
/// In release builds, returns the key as-is with zero overhead.
#[cfg(debug_assertions)]
#[doc(hidden)]
#[inline(always)]
pub fn __fmt_key(key: &'static str) -> String {
    use crate::rich::{BOLD, ITALIC, RESET};

    format!("{BOLD}{ITALIC}{key}{RESET}")
}

#[cfg(not(debug_assertions))]
#[doc(hidden)]
#[inline(always)]
pub fn __fmt_key(key: &'static str) -> &'static str {
    key
}

/// How many rotated logs are kept next to the current one.
///
/// Every process start rotates the live file into `backup/`, and the settings app
/// restarts the daemon on every theme application, so an uncapped directory grows
/// without bound — a scheduled `--once` every minute would add 1,440 files a day.
///
/// Only release builds rotate (see [`Logger::with_file_path`]), hence the lint
/// allowance in debug builds; the tests below use it in both profiles.
#[cfg_attr(debug_assertions, allow(dead_code))]
const MAX_BACKUP_LOGS: usize = 5;

/// Moves the live log into `backup/` and prunes the oldest backups.
///
/// Split out of [`Logger::with_file_path`] (which release builds alone compile) so
/// the rotation policy is testable.
#[cfg_attr(debug_assertions, allow(dead_code))]
fn rotate_log_file(path: &std::path::Path) -> std::io::Result<()> {
    if !path.exists() {
        return Ok(());
    }

    let backup_dir = path
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .join("backup");

    std::fs::create_dir_all(&backup_dir)?;

    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("app");

    // Two starts within the same second would otherwise pick the same name and the
    // rename would overwrite the earlier log; bumping keeps the name parseable by
    // the prune below and the file unique.
    let mut timestamp = timestamp;
    let mut backup_path = backup_dir.join(format!("{stem}_{timestamp}.log"));
    while backup_path.exists() {
        timestamp += 1;
        backup_path = backup_dir.join(format!("{stem}_{timestamp}.log"));
    }

    std::fs::rename(path, backup_path)?;

    // Best effort: a log directory that cannot be pruned must not stop the daemon
    // from logging at all. `eprintln` because this runs before `init()` installs the
    // logger, so a `warn!` would go nowhere.
    if let Err(e) = prune_backups(&backup_dir, stem) {
        eprintln!(
            "warning: failed to prune old logs in {}: {e}",
            backup_dir.display()
        );
    }

    Ok(())
}

/// Keeps the newest [`MAX_BACKUP_LOGS`] backups for `stem`, deleting the rest.
#[cfg_attr(debug_assertions, allow(dead_code))]
fn prune_backups(backup_dir: &std::path::Path, stem: &str) -> std::io::Result<usize> {
    let prefix = format!("{stem}_");
    let mut backups: Vec<(u64, std::path::PathBuf)> = Vec::new();

    for entry in std::fs::read_dir(backup_dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();

        // `<stem>_<unix seconds>.log`, so the timestamps sort as numbers and a file
        // from another program is left alone.
        let Some(timestamp) = name
            .strip_prefix(&prefix)
            .and_then(|rest| rest.strip_suffix(".log"))
            .and_then(|stamp| stamp.parse::<u64>().ok())
        else {
            continue;
        };

        backups.push((timestamp, entry.path()));
    }

    if backups.len() <= MAX_BACKUP_LOGS {
        return Ok(0);
    }

    backups.sort_by_key(|(timestamp, _)| *timestamp);

    let mut pruned = 0;
    for (_, path) in backups.iter().take(backups.len() - MAX_BACKUP_LOGS) {
        match std::fs::remove_file(path) {
            Ok(()) => pruned += 1,
            // A locked or already removed file is not worth failing over.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(std::io::Error::new(
                    e.kind(),
                    format!("failed to remove {}: {e}", path.display()),
                ));
            }
        }
    }

    Ok(pruned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_levels() {
        assert_eq!(parse_log_level("debug"), Some(LevelFilter::Debug));
        assert_eq!(parse_log_level("WARN"), Some(LevelFilter::Warn));
        assert_eq!(parse_log_level("  info  "), Some(LevelFilter::Info));
        assert_eq!(parse_log_level("nonsense"), None);
    }

    #[test]
    fn parses_env_logger_style_filters() {
        // The forms people habitually type; they used to fall back silently.
        assert_eq!(parse_log_level("dwall=debug"), Some(LevelFilter::Debug));
        assert_eq!(
            parse_log_level("dwall=info,tauri=warn"),
            Some(LevelFilter::Info)
        );
        assert_eq!(
            parse_log_level("dwall::config=trace"),
            Some(LevelFilter::Trace)
        );
    }

    #[test]
    fn effective_max_level_keeps_per_target_levels_reachable() {
        let logger = Logger::default()
            .with_level(LevelFilter::Warn)
            .with_target_level("dwall::config", LevelFilter::Debug);

        // Without this, `log`'s global filter would drop DEBUG before the
        // per-target decision could allow it.
        assert_eq!(logger.effective_max_level(), LevelFilter::Debug);

        let plain = Logger::default().with_level(LevelFilter::Error);
        assert_eq!(plain.effective_max_level(), LevelFilter::Error);
    }

    // ── Log rotation ─────────────────────────────────────────────────────────

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("dwall_logging_{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        dir
    }

    fn backup_names(log_path: &std::path::Path) -> Vec<String> {
        let backup_dir = log_path.parent().unwrap().join("backup");
        let mut names: Vec<String> = std::fs::read_dir(&backup_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();

        names
    }

    /// A refused rotation leaves the old file in place on purpose; opening it for
    /// writing has to append, or the history that explains the failure is truncated.
    #[test]
    fn a_refused_rotation_appends_instead_of_truncating() {
        let dir = scratch("append_after_refusal");
        let log_path = dir.join("dwall.log");
        std::fs::write(&log_path, "previous run\n").unwrap();

        drop(open_log_file(&log_path, false).unwrap());

        assert_eq!(
            std::fs::read_to_string(&log_path).unwrap(),
            "previous run\n"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_completed_rotation_starts_an_empty_log() {
        let dir = scratch("truncate_after_rotation");
        let log_path = dir.join("dwall.log");
        std::fs::write(&log_path, "previous run\n").unwrap();

        drop(open_log_file(&log_path, true).unwrap());

        assert_eq!(std::fs::read_to_string(&log_path).unwrap(), "");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The handle is closed before a rotation renames the file; if the reopen fails
    /// the next line has to try again instead of dropping the record forever.
    #[test]
    fn a_dropped_handle_is_reopened_on_the_next_line() {
        let dir = scratch("reopen");
        let log_path = dir.join("dwall.log");
        let log = LogFile::open(&log_path).unwrap();

        *log.file.lock().unwrap() = None;

        log.write_line("after the failure");

        assert_eq!(
            std::fs::read_to_string(&log_path).unwrap(),
            "after the failure\n"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_log_file_is_not_rotated() {
        let dir = scratch("missing");
        let log_path = dir.join("dwall.log");

        rotate_log_file(&log_path).unwrap();

        assert!(!log_path.parent().unwrap().join("backup").exists());
        assert!(!log_path.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_previous_log_is_moved_into_the_backup_directory() {
        let dir = scratch("rotate");
        let log_path = dir.join("dwall.log");
        std::fs::write(&log_path, "previous run").unwrap();

        rotate_log_file(&log_path).unwrap();

        let names = backup_names(&log_path);
        assert_eq!(names.len(), 1, "unexpected backups: {names:?}");
        assert!(names[0].starts_with("dwall_") && names[0].ends_with(".log"));
        assert!(!log_path.exists(), "the live file is moved, not copied");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The policy this adds: the directory used to grow by one file per process
    /// start, forever.
    #[test]
    fn only_the_newest_backups_are_kept() {
        let dir = scratch("prune");
        let log_path = dir.join("dwall.log");
        let backup_dir = dir.join("backup");
        std::fs::create_dir_all(&backup_dir).unwrap();

        for timestamp in 1..=(MAX_BACKUP_LOGS as u64 + 4) {
            std::fs::write(backup_dir.join(format!("dwall_{timestamp}.log")), "old").unwrap();
        }

        // A different stem, and a file that only looks similar, must survive.
        std::fs::write(backup_dir.join("dwall-settings_1.log"), "other").unwrap();
        std::fs::write(backup_dir.join("notes.txt"), "keep me").unwrap();

        let pruned = prune_backups(&backup_dir, "dwall").unwrap();

        assert_eq!(pruned, 4, "the four oldest dwall backups are removed");
        assert_eq!(
            backup_names(&log_path),
            vec![
                "dwall-settings_1.log".to_string(),
                "dwall_5.log".to_string(),
                "dwall_6.log".to_string(),
                "dwall_7.log".to_string(),
                "dwall_8.log".to_string(),
                "dwall_9.log".to_string(),
                "notes.txt".to_string(),
            ],
            "only the newest dwall backups survive, and nothing else is touched"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_directory_of_backups_is_left_alone_when_it_fits() {
        let dir = scratch("fits");
        let backup_dir = dir.join("backup");
        std::fs::create_dir_all(&backup_dir).unwrap();

        for timestamp in 1..=MAX_BACKUP_LOGS as u64 {
            std::fs::write(backup_dir.join(format!("dwall_{timestamp}.log")), "old").unwrap();
        }

        assert_eq!(prune_backups(&backup_dir, "dwall").unwrap(), 0);
        assert_eq!(backup_names(&dir.join("dwall.log")).len(), MAX_BACKUP_LOGS);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotation_keeps_the_backup_count_bounded_across_restarts() {
        let dir = scratch("repeated");
        let log_path = dir.join("dwall.log");

        for run in 0..(MAX_BACKUP_LOGS * 3) {
            std::fs::write(&log_path, format!("run {run}")).unwrap();
            rotate_log_file(&log_path).unwrap();
        }

        let names = backup_names(&log_path);
        assert_eq!(
            names.len(),
            MAX_BACKUP_LOGS,
            "rotation must not grow the directory without bound: {names:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── Runtime size rotation ───────────────────────────────────────────────

    /// A live log already at the limit; the next line written rotates it.
    fn log_file_at_the_limit(log_path: &Path) -> LogFile {
        std::fs::File::create(log_path)
            .unwrap()
            .set_len(MAX_LOG_BYTES)
            .unwrap();

        LogFile::open(log_path).unwrap()
    }

    /// A log viewer or an antivirus scanner can hold the live file and make the rename
    /// fail. The size counter must keep the file "full" and the retry must be scheduled,
    /// not reset — resetting it let the file grow in further 5 MB steps without bound.
    #[cfg(windows)]
    #[test]
    fn a_refused_rotation_keeps_the_size_and_is_retried_later() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = scratch("rotation_refused");
        let log_path = dir.join("dwall.log");
        let log_file = log_file_at_the_limit(&log_path);
        log_file.written.store(MAX_LOG_BYTES + 1, Ordering::Relaxed);

        let blocker = std::fs::OpenOptions::new()
            .read(true)
            // Share read/write with the appender but not delete: the rename fails.
            .share_mode(0x1 | 0x2)
            .open(&log_path)
            .unwrap();

        let mut slot = log_file.file.lock().unwrap().take();
        let now = Instant::now();
        log_file.rotate(&mut slot, now);

        assert_eq!(
            log_file.written.load(Ordering::Relaxed),
            MAX_LOG_BYTES + 1,
            "a refused rotation must not pretend the file is fresh"
        );
        assert!(!log_file.rotation_is_due(now + ROTATION_RETRY_INTERVAL - Duration::from_secs(1)));

        drop(blocker);
        assert!(log_file.rotation_is_due(now + ROTATION_RETRY_INTERVAL));

        log_file.rotate(&mut slot, now + ROTATION_RETRY_INTERVAL);
        assert_eq!(log_file.written.load(Ordering::Relaxed), 0);
        assert!(
            log_file.rotation_is_due(now + ROTATION_RETRY_INTERVAL + Duration::from_secs(1)),
            "a successful rotation clears the retry deadline"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_live_log_is_rotated_once_it_passes_the_size_limit() {
        let dir = scratch("runtime_rotate");
        let log_path = dir.join("dwall.log");
        let log_file = log_file_at_the_limit(&log_path);

        assert!(
            !dir.join("backup").exists(),
            "opening a full log does not rotate it by itself"
        );

        log_file.write_line("first line past the limit");

        let names = backup_names(&log_path);
        assert_eq!(names.len(), 1, "the full log moved into backup: {names:?}");
        assert!(names[0].starts_with("dwall_") && names[0].ends_with(".log"));
        assert_eq!(
            std::fs::metadata(&log_path).unwrap().len(),
            "first line past the limit".len() as u64 + 1,
            "the fresh log holds only what was written after the rotation"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn runtime_rotation_keeps_the_backup_count_bounded() {
        let dir = scratch("runtime_cap");
        let log_path = dir.join("dwall.log");
        let log_file = LogFile::open(&log_path).unwrap();

        for run in 0..(MAX_BACKUP_LOGS * 2) {
            // Pretend the file already reached the limit, then write one line to
            // trigger the rotation the size check performs.
            log_file.written.store(MAX_LOG_BYTES, Ordering::Relaxed);
            log_file.write_line(&format!("run {run}"));
        }

        let names = backup_names(&log_path);
        assert_eq!(
            names.len(),
            MAX_BACKUP_LOGS,
            "runtime rotation has to keep the same five-file cap: {names:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── Level parsing and target filters ────────────────────────────────────

    /// Only the first directive is read; anything after the first comma is ignored,
    /// including a valid level that could otherwise mask a typo.
    #[test]
    fn parse_log_level_takes_the_first_directive_only() {
        assert_eq!(parse_log_level("warn,debug"), Some(LevelFilter::Warn));
        assert_eq!(parse_log_level("nonsense,debug"), None);
        assert_eq!(
            parse_log_level("dwall=warn,dwall=debug"),
            Some(LevelFilter::Warn)
        );
    }

    /// with_target captures the level in effect at the call, which is the documented
    /// ordering trap: setting the level afterwards does not reach the target.
    #[test]
    fn with_target_captures_the_level_in_effect_at_the_call() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let default_level = Logger::default().level;

        let ordered = Logger::default()
            .with_level(LevelFilter::Error)
            .with_target("dwall");
        assert_eq!(ordered.targets.as_ref().unwrap()[0].1, LevelFilter::Error);

        let misordered = Logger::default()
            .with_target("dwall")
            .with_level(LevelFilter::Error);
        assert_eq!(misordered.level, LevelFilter::Error);
        assert_eq!(
            misordered.targets.as_ref().unwrap()[0].1,
            default_level,
            "the target kept the default level, not the one set afterwards"
        );
        assert_ne!(default_level, LevelFilter::Error);
    }

    /// with_target_level exists precisely to avoid that trap.
    #[test]
    fn with_target_level_does_not_depend_on_the_order() {
        let logger = Logger::default()
            .with_target_level("dwall::config", LevelFilter::Debug)
            .with_level(LevelFilter::Error);

        assert_eq!(logger.targets.as_ref().unwrap()[0].1, LevelFilter::Debug);
        assert_eq!(logger.effective_max_level(), LevelFilter::Debug);
    }

    fn metadata(target: &'static str, level: log::Level) -> log::Metadata<'static> {
        log::MetadataBuilder::new()
            .level(level)
            .target(target)
            .build()
    }

    /// A target filter covers the target itself and everything below it, and nothing
    /// above it.
    #[test]
    fn enabled_matches_targets_by_prefix() {
        let logger = Logger::default().with_target_level("dwall::config", LevelFilter::Debug);

        assert!(logger.enabled(&metadata("dwall::config", log::Level::Debug)));
        assert!(
            logger.enabled(&metadata("dwall::config::inner", log::Level::Debug)),
            "a child module matches the target prefix"
        );
        assert!(
            !logger.enabled(&metadata("dwall::config", log::Level::Trace)),
            "a level above the target own is filtered out"
        );
        assert!(
            !logger.enabled(&metadata("dwall::other", log::Level::Debug)),
            "a sibling target is not covered"
        );
        assert!(
            !logger.enabled(&metadata("dwall", log::Level::Debug)),
            "the parent does not match the child prefix"
        );
    }

    // ── Environment ─────────────────────────────────────────────────────────

    /// Serialises the tests that mutate the process environment; the test harness runs
    /// tests in parallel threads.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Restores DWALL_LOG and RUST_LOG when the test ends, panic included.
    struct EnvGuard {
        d_wall: Option<std::ffi::OsString>,
        rust_log: Option<std::ffi::OsString>,
    }

    impl EnvGuard {
        fn set(d_wall: Option<&str>, rust_log: Option<&str>) -> Self {
            let guard = Self {
                d_wall: env::var_os("DWALL_LOG"),
                rust_log: env::var_os("RUST_LOG"),
            };

            Self::apply(
                d_wall.map(std::ffi::OsStr::new),
                rust_log.map(std::ffi::OsStr::new),
            );
            guard
        }

        fn apply(d_wall: Option<&std::ffi::OsStr>, rust_log: Option<&std::ffi::OsStr>) {
            unsafe {
                match d_wall {
                    Some(value) => env::set_var("DWALL_LOG", value),
                    None => env::remove_var("DWALL_LOG"),
                }
                match rust_log {
                    Some(value) => env::set_var("RUST_LOG", value),
                    None => env::remove_var("RUST_LOG"),
                }
            }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            Self::apply(self.d_wall.as_deref(), self.rust_log.as_deref());
        }
    }

    #[test]
    fn get_log_level_prefers_dwall_log_over_rust_log() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        {
            let _guard = EnvGuard::set(Some("warn"), Some("trace"));
            assert_eq!(get_log_level(), LevelFilter::Warn);
        }
        {
            let _guard = EnvGuard::set(None, Some("error"));
            assert_eq!(get_log_level(), LevelFilter::Error);
        }
        {
            let _guard = EnvGuard::set(Some("debug"), None);
            assert_eq!(get_log_level(), LevelFilter::Debug);
        }
    }

    // ── Formatting helpers ──────────────────────────────────────────────────

    #[cfg(debug_assertions)]
    #[test]
    fn restore_color_reapplies_the_base_colour_after_a_reset() {
        use crate::rich::{CYAN, RESET, restore_color};

        assert_eq!(restore_color("plain", CYAN), "plain");
        assert_eq!(
            restore_color(&format!("a{RESET}b"), CYAN),
            format!("a{RESET}{CYAN}b"),
            "every reset has to be followed by the base colour again"
        );
    }

    #[test]
    fn fmt_key_is_wrapped_only_in_debug_builds() {
        #[cfg(debug_assertions)]
        {
            use crate::rich::{BOLD, ITALIC, RESET};

            assert_eq!(
                __fmt_key("theme_id"),
                format!("{BOLD}{ITALIC}theme_id{RESET}")
            );
        }

        #[cfg(not(debug_assertions))]
        {
            assert_eq!(__fmt_key("theme_id"), "theme_id");
        }
    }

    /// The redirected format is what a file or CI sees, and it is the only shape a
    /// release build writes: pin it.
    #[test]
    fn the_redirected_record_format_is_stable() {
        let args = format_args!("loaded theme_id={}", "Big Sur");
        let record = log::Record::builder()
            .level(log::Level::Info)
            .target("dwall::config")
            .args(args)
            .file(Some("src/config.rs"))
            .line(Some(79))
            .build();

        let mut out = Vec::new();
        write_record(&mut out, "2026-06-01T01:27:42+08:00", &record).unwrap();

        assert_eq!(
            String::from_utf8(out).unwrap(),
            "2026-06-01T01:27:42+08:00 INFO [dwall::config] loaded theme_id=Big Sur at src/config.rs:79\n"
        );
    }

    /// In a debug build the keys are styled before they reach the logger, so the
    /// redirected (file/pipe/CI) path has to strip that styling itself; the terminal
    /// path is not the only writer of a debug log.
    #[cfg(debug_assertions)]
    #[test]
    fn redirected_output_drops_the_key_styling() {
        let styled = format!("{}={}", crate::__fmt_key("theme_id"), "Big Sur");
        assert!(
            styled.contains('\u{1b}'),
            "the debug formatter is expected to style the key"
        );

        let stripped = strip_ansi_escapes(&styled);
        assert!(!stripped.contains('\u{1b}'));
        assert_eq!(stripped, "theme_id=Big Sur");
    }

    /// With max-level-info on, the release build must not pay for the arguments of
    /// debug! and trace! even when the log filter is wide open. A side effect is the
    /// only way to see that: the counter stays put only if the expressions never ran.
    #[cfg(feature = "max-level-info")]
    #[test]
    fn debug_and_trace_arguments_are_not_evaluated() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        static EVALUATED: AtomicUsize = AtomicUsize::new(0);

        fn bump() -> usize {
            EVALUATED.fetch_add(1, Ordering::Relaxed)
        }

        // Open the filter so the log crate itself would evaluate the arguments.
        log::set_max_level(LevelFilter::Trace);

        // info! is not gated: it proves the counter would move if the macros ran.
        crate::info!(value = bump(), "always evaluated");
        assert_eq!(EVALUATED.load(Ordering::Relaxed), 1);

        crate::debug!(value = bump(), "compiled out");
        crate::trace!(value = bump(), "compiled out");

        assert_eq!(
            EVALUATED.load(Ordering::Relaxed),
            1,
            "debug! and trace! must not evaluate their arguments with max-level-info on"
        );
    }
}
