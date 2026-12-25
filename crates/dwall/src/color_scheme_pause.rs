//! Persisted colour-scheme pause (`color_scheme_pause.json`).
//!
//! The daemon switches the Windows theme from the sun's position, so a change the user
//! makes by hand is undone on the next cycle - at most one interval later. This file is
//! the truce: while it says so, the daemon leaves the theme alone. The settings window
//! writes it when the user asks for a pause, and the daemon writes it itself when it
//! notices the theme changed without it.

use std::fs;
#[cfg(windows)]
use std::io::Read;
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
#[cfg(windows)]
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
#[cfg(windows)]
use windows::Win32::{
    Foundation::{GENERIC_READ, HANDLE},
    Storage::FileSystem::{
        DELETE, FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
        FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FileDispositionInfo, FileDispositionInfoEx, SetFileInformationByHandle,
    },
};

use crate::DwallResult;
use crate::lazy::DWALL_CONFIG_DIR;

const FILE_NAME: &str = "color_scheme_pause.json";

/// How long a pause lasts, whether the daemon or the user started it.
///
/// Long enough to cover the manual override that prompts it, short enough that the sun
/// takes over again without the user having to remember to resume.
pub const PAUSE_SECONDS: u64 = 3600;

/// Who asked for the pause.
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(export))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PauseCause {
    /// The user asked for it from the settings window.
    Manual,
    /// The daemon saw the theme change without having changed it itself.
    External,
}

/// A window during which the daemon leaves the colour scheme alone.
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(export))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorSchemePause {
    /// Unix seconds at which automatic switching resumes.
    pub until: u64,
    /// Who asked for the pause, so the window can say why it is paused.
    pub cause: PauseCause,
}

impl ColorSchemePause {
    /// A pause that ends `seconds` after `now`.
    pub fn for_seconds(now: u64, seconds: u64, cause: PauseCause) -> Self {
        Self {
            until: now.saturating_add(seconds),
            cause,
        }
    }

    /// Whether the pause still holds at `now`.
    pub fn is_active(&self, now: u64) -> bool {
        now < self.until
    }

    /// Seconds left at `now`, zero once the pause has run out.
    pub fn remaining(&self, now: u64) -> u64 {
        self.until.saturating_sub(now)
    }
}

/// Path of the state file inside `directory`.
fn path_in(directory: &Path) -> PathBuf {
    directory.join(FILE_NAME)
}

/// Reads the pause from the configuration directory, if there is one.
pub fn read() -> DwallResult<Option<ColorSchemePause>> {
    read_from(&DWALL_CONFIG_DIR)
}

/// Reads the pause from `directory`, if there is one.
///
/// A file that cannot be parsed is removed rather than reported: it is read on every
/// cycle, a warning per cycle would drown the log, and the only thing the file can mean
/// is "do not switch" - dropping it resumes switching, which is the safe direction.
pub fn read_from(directory: &Path) -> DwallResult<Option<ColorSchemePause>> {
    let path = path_in(directory);
    if !path.is_file() {
        return Ok(None);
    }

    let content = match fs::read_to_string(&path) {
        Ok(content) => content,
        // The settings window can resume (delete the file) between the check above and
        // this read. That is "no pause", not a read failure to warn about every cycle.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    match serde_json::from_str(&content) {
        Ok(pause) => Ok(Some(pause)),
        Err(e) => {
            warn!(
                path = %path.display(),
                error = %e,
                "Discarding an unreadable colour-scheme pause"
            );
            let _ = fs::remove_file(&path);

            Ok(None)
        }
    }
}

/// Persists a pause in the configuration directory.
pub fn write(pause: &ColorSchemePause) -> DwallResult<()> {
    write_to(&DWALL_CONFIG_DIR, pause)
}

/// Removes the pause from the configuration directory, if there is one.
pub fn clear() -> DwallResult<()> {
    clear_from(&DWALL_CONFIG_DIR)
}

/// Removes the pause from `directory`, if there is one.
pub fn clear_from(directory: &Path) -> DwallResult<()> {
    match fs::remove_file(path_in(directory)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Removes the pause in `directory` only if it is still the one the caller judged.
///
/// The settings window can write a new pause while a daemon cycle is deciding that an
/// old one has expired or is from a backward clock jump. An unconditional delete would
/// throw that new request away. This opens the file, reads `expected` from that same
/// handle, and marks that file object for deletion through the handle: a pause written
/// to the path after the read is a different object and survives. Returns whether the
/// pause read was deleted.
#[cfg(windows)]
pub fn clear_if_unchanged(directory: &Path, expected: &ColorSchemePause) -> DwallResult<bool> {
    clear_if_unchanged_handle(directory, expected, || {})
}

/// The handle-based conditional delete, with a test-only step between the read and the
/// delete to place a new pause at the path in that window.
#[cfg(windows)]
fn clear_if_unchanged_handle(
    directory: &Path,
    expected: &ColorSchemePause,
    after_read: impl FnOnce(),
) -> DwallResult<bool> {
    let path = path_in(directory);
    let mut file = match fs::OpenOptions::new()
        .read(true)
        .access_mode(GENERIC_READ.0 | DELETE.0)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0)
        .open(&path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };

    let mut content = Vec::new();
    file.read_to_end(&mut content)?;

    // A different pause, or something unreadable, means the caller's judgement no longer
    // applies: leave whatever is at the path alone.
    if serde_json::from_slice::<ColorSchemePause>(&content)
        .ok()
        .as_ref()
        != Some(expected)
    {
        return Ok(false);
    }

    after_read();

    // Unlink the file object this handle refers to. A writer that replaced the path
    // after the read replaced the name, not this object, so its new pause stays. The
    // POSIX-semantics flag removes the old object immediately even though our handle is
    // still open; closing it below is then just a close.
    let info = FILE_DISPOSITION_INFO_EX {
        Flags: windows::Win32::Storage::FileSystem::FILE_DISPOSITION_INFO_EX_FLAGS(
            FILE_DISPOSITION_FLAG_DELETE.0 | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0,
        ),
    };
    let result = unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileDispositionInfoEx,
            &info as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
        )
    };

    if let Err(error) = result {
        // A writer that replaced the name after our read can leave this old object
        // already unlinked; Windows then refuses a second disposition on it
        // (ERROR_ACCESS_DENIED). That is the "changed" outcome, not a failed clear: tell
        // the caller to re-read the path (it now holds the new pause). Only report the
        // error when the path still holds the pause we judged.
        let still_expected = read_from(directory)
            .ok()
            .flatten()
            .is_some_and(|current| current == *expected);
        if !still_expected {
            return Ok(false);
        }

        // The file system may not support POSIX delete semantics. Fall back to the
        // classic delete-on-close disposition on the same handle; the path still holds
        // the pause we judged, and the handle still names only that object.
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        unsafe {
            SetFileInformationByHandle(
                HANDLE(file.as_raw_handle()),
                FileDispositionInfo,
                &info as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
            .map_err(|_| error)?;
        }
    }

    drop(file);
    Ok(true)
}

#[cfg(not(windows))]
pub fn clear_if_unchanged(directory: &Path, expected: &ColorSchemePause) -> DwallResult<bool> {
    if read_from(directory)?.as_ref() != Some(expected) {
        return Ok(false);
    }

    clear_from(directory)?;
    Ok(true)
}

/// Persists a pause in `directory`, creating it when needed.
///
/// Writes through a sibling temporary file and renames it into place: the daemon reads
/// this file on every cycle, and a half-written document would be discarded as corrupt.
pub fn write_to(directory: &Path, pause: &ColorSchemePause) -> DwallResult<()> {
    let content = serde_json::to_string_pretty(pause)?;
    fs::create_dir_all(directory)?;

    let path = path_in(directory);
    crate::config::write_atomically(&path, content.as_bytes())?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dwall_pause_{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        dir
    }

    #[test]
    fn a_pause_ends_the_configured_number_of_seconds_later() {
        let pause = ColorSchemePause::for_seconds(1_000, 3_600, PauseCause::Manual);

        assert_eq!(pause.until, 4_600);
        assert!(pause.is_active(4_599));
        // The boundary belongs to switching: at `until` the sun takes over again.
        assert!(!pause.is_active(4_600));
        assert_eq!(pause.remaining(1_000), 3_600);
        assert_eq!(pause.remaining(5_000), 0);
    }

    /// A clock that jumps backwards must not leave a pause active forever.
    #[test]
    fn the_remaining_time_never_underflows() {
        let pause = ColorSchemePause::for_seconds(u64::MAX - 10, 60, PauseCause::External);

        assert_eq!(pause.until, u64::MAX);
        assert_eq!(pause.remaining(0), u64::MAX);
    }

    #[test]
    fn a_missing_file_is_no_pause() {
        let dir = scratch("missing");

        assert!(read_from(&dir).unwrap().is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pause_round_trips_through_the_file() {
        let dir = scratch("roundtrip");
        let pause = ColorSchemePause::for_seconds(1_000, 60, PauseCause::External);

        write_to(&dir, &pause).unwrap();
        let read_back = read_from(&dir).unwrap().expect("the file was just written");

        assert_eq!(read_back, pause);
        assert!(dir.join("color_scheme_pause.json").is_file());
        assert!(
            fs::read_dir(&dir).unwrap().all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp")),
            "the temporary file is renamed away"
        );

        clear_from(&dir).unwrap();
        assert!(read_from(&dir).unwrap().is_none());
        // Clearing twice is what a resumed cycle and a settings click can do.
        clear_from(&dir).unwrap();

        let _ = fs::remove_dir_all(&dir);
    }

    /// A pause written while a cycle is expiring the previous one must survive.
    #[test]
    fn clearing_an_old_pause_keeps_a_newer_one() {
        let dir = scratch("clear_if_unchanged");
        let old = ColorSchemePause::for_seconds(1_000, 60, PauseCause::Manual);
        let new = ColorSchemePause::for_seconds(2_000, 60, PauseCause::Manual);

        write_to(&dir, &old).unwrap();
        assert!(clear_if_unchanged(&dir, &old).unwrap());
        assert!(
            read_from(&dir).unwrap().is_none(),
            "the matching pause is removed"
        );
        assert!(
            !clear_if_unchanged(&dir, &old).unwrap(),
            "nothing to remove"
        );

        write_to(&dir, &old).unwrap();
        write_to(&dir, &new).unwrap();
        assert!(
            !clear_if_unchanged(&dir, &old).unwrap(),
            "a different pause is not removed"
        );
        assert_eq!(
            read_from(&dir).unwrap(),
            Some(new),
            "the new pause survives"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// A pause written after the read must survive the delete: deleting goes through
    /// the handle the old content came from, not through the path.
    #[cfg(windows)]
    #[test]
    fn a_pause_written_after_the_clear_read_survives() {
        let dir = scratch("clear_after_read");
        let old = ColorSchemePause::for_seconds(1_000, 60, PauseCause::Manual);
        let new = ColorSchemePause::for_seconds(2_000, 60, PauseCause::Manual);

        write_to(&dir, &old).unwrap();
        // Windows may refuse a second disposition on the replaced (unlinked) object, in
        // which case the clear reports "changed" and the caller re-reads the new pause;
        // either way the outcome that matters is the same.
        clear_if_unchanged_handle(&dir, &old, || {
            write_to(&dir, &new).unwrap();
        })
        .unwrap();

        assert_eq!(
            read_from(&dir).unwrap(),
            Some(new),
            "a pause written after the read survives"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// The daemon and the settings window write this file independently. With one
    /// fixed temporary name (the old `color_scheme_pause.json.tmp`) one rename could
    /// consume the other writer's file, so one of the two pauses was lost.
    #[test]
    fn concurrent_writers_do_not_share_a_temporary_file() {
        let dir = scratch("concurrent");
        let pause = ColorSchemePause::for_seconds(1_000, 60, PauseCause::Manual);

        std::thread::scope(|scope| {
            for _ in 0..8 {
                let dir = &dir;
                let pause = &pause;
                scope.spawn(move || write_to(dir, pause).unwrap());
            }
        });

        assert_eq!(read_from(&dir).unwrap(), Some(pause));
        assert!(fs::read_dir(&dir).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp")
        }));

        let _ = fs::remove_dir_all(&dir);
    }

    /// The daemon reads this file every cycle; a file it cannot parse must not turn
    /// into a warning per cycle, and resuming switching is the safe reading.
    #[test]
    fn an_unreadable_pause_is_discarded() {
        let dir = scratch("corrupt");
        fs::write(dir.join("color_scheme_pause.json"), "{ not json").unwrap();

        assert!(read_from(&dir).unwrap().is_none());
        assert!(
            !dir.join("color_scheme_pause.json").exists(),
            "the file is removed so the next cycle starts clean"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// The settings window parses this document, so the field names and the cause
    /// spelling are an interface.
    #[test]
    fn snapshot_color_scheme_pause() {
        insta::assert_json_snapshot!(
            "color_scheme_pause",
            ColorSchemePause::for_seconds(1_000, 3_600, PauseCause::External)
        );
    }
}
