//! Theme validation, selection and solar-angle loading.
//!
//! The work is split by capability: `load` reads and caches a theme's frames,
//! `validate` checks a theme directory, and `random` owns the daily draw. The
//! error type stays here because the load and validate paths return it.

mod load;
mod random;
mod validate;

pub(crate) use load::{ThemeData, is_theme_directory, load_cached_theme_data};
pub use load::{get_theme_directory_path, read_solar_angles, wallpaper_image_path};
pub(crate) use random::{DailyRandomThemeSelector, filter_themes_by_pool};
pub use validate::ThemeValidator;

// Test-only: the pieces the tests here pin directly.
#[cfg(test)]
pub(crate) use load::{SOLAR_CACHE_CAPACITY, SOLAR_CONFIG_FILENAME, SolarAngleCache, loads};
#[cfg(test)]
pub(crate) use random::SimpleRng;

// ── Input limits ────────────────────────────────────────────────────────────

/// Largest theme source file the daemon will read.
///
/// The parsed frames stay resident (LRU-cached per theme directory), and a theme is
/// external input: a `solar.json` of a hundred megabytes of frames used to be read and
/// parsed without a bound, which is how a "few megabytes" daemon becomes a
/// hundred-megabyte one. Four mebibytes holds thousands of frames with room to spare.
pub(crate) const MAX_THEME_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// Largest number of frames a theme may declare.
///
/// This bound matters more than the file size: each frame costs about 72 bytes resident
/// (the declared angle plus its precomputed trigonometry) and up to 32 themes are
/// cached. 2 048 frames is a frame every ten minutes for two weeks — or a
/// minute-by-minute theme for a day and a half — and caps the cache at a few megabytes.
pub(crate) const MAX_THEME_FRAMES: usize = 2_048;

/// Reads a theme source file, refusing to read more than the limit allows.
///
/// The read itself is bounded rather than a preceding `metadata` check: a theme being
/// rewritten in place between the stat and the read would otherwise be read in full.
/// The bytes are read before they are decoded so an oversized file is reported as such
/// even when its first bytes are not valid UTF-8.
pub(crate) fn read_theme_source(path: &std::path::Path) -> crate::DwallResult<String> {
    use std::io::Read;

    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_THEME_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;

    if bytes.len() as u64 > MAX_THEME_FILE_BYTES {
        return Err(ThemeError::ThemeFileTooLarge {
            path: path.display().to_string(),
            limit: MAX_THEME_FILE_BYTES,
        }
        .into());
    }

    // The error deliberately drops the byte vector: `FromUtf8Error` keeps it, and both
    // loaders log the error with `Debug`, so keeping it would print up to four mebibytes
    // of a malformed theme on every failed load once debug logging is on. `utf8_error`
    // keeps the position and reason for the message.
    String::from_utf8(bytes)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.utf8_error()).into())
}

// ── Errors ──────────────────────────────────────────────────────────────────

/// Error type for solar theme-related operations
#[derive(Debug, thiserror::Error)]
pub enum ThemeError {
    #[error("Theme directory '{0}' does not exist")]
    ThemeDirectoryNotFound(String),
    #[error("Solar configuration file 'solar.json' is missing in theme directory")]
    SolarConfigurationMissing,
    #[error("Image files do not match solar configuration: expected {expected}, found {found}")]
    ImageSolarConfigurationMismatch { expected: usize, found: usize },
    #[error("Wallpaper image file '{path}' does not exist")]
    WallpaperImageMissing { path: String },
    #[error("Failed to apply wallpaper '{path}': {source}")]
    WallpaperApplyFailed {
        path: String,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("Every configured monitor failed to receive a wallpaper ({failed} attempted)")]
    AllConfiguredMonitorsFailed { failed: usize },
    #[error("Theme manifest 'theme.toml' is missing in theme directory")]
    ThemeManifestMissing,
    #[error("Failed to parse theme manifest: {0}")]
    ThemeManifestParse(String),
    #[error("Unsupported theme schema version {0}; supported: 1")]
    UnsupportedThemeSchema(u32),
    #[error("Theme has no solar frames")]
    NoSolarFrames,
    #[error("Theme file '{path}' is larger than the {limit}-byte limit")]
    ThemeFileTooLarge { path: String, limit: u64 },
    #[error("Theme declares {frames} frames, above the {limit}-frame limit")]
    TooManyFrames { frames: usize, limit: usize },
    #[error("Theme frame index {0} is out of range (max 255)")]
    FrameIndexOutOfRange(usize),
    #[error("Solar altitude {0} is out of range [-90, 90]")]
    InvalidAltitude(f64),
    #[error("Solar azimuth {0} is out of range [0, 360)")]
    InvalidAzimuth(f64),
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;

    use time::Date;

    use crate::SolarAngle;
    use crate::config::{Config, ImageFormat};
    use crate::theme_manifest::THEME_MANIFEST_FILENAME;
    use crate::wallpaper::FrameIndex;

    use super::*;

    // ── Theme fixtures ──────────────────────────────────────────────────────

    /// A scratch themes directory.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dwall_theme_{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        dir
    }

    fn solar_json(frames: &[(u8, f64, f64)]) -> String {
        let entries: Vec<String> = frames
            .iter()
            .map(|(index, altitude, azimuth)| {
                format!(r#"{{"index": {index}, "altitude": {altitude}, "azimuth": {azimuth}}}"#)
            })
            .collect();

        format!("[{}]", entries.join(","))
    }

    /// Writes a legacy theme: `solar.json` plus one image per frame.
    fn write_legacy(
        themes_directory: &Path,
        theme_id: &str,
        frames: &[(u8, f64, f64)],
        format: &str,
        images: &[u32],
    ) {
        let theme_dir = themes_directory.join(theme_id);
        fs::create_dir_all(theme_dir.join(format)).unwrap();
        fs::write(theme_dir.join(SOLAR_CONFIG_FILENAME), solar_json(frames)).unwrap();

        for index in images {
            fs::write(
                theme_dir.join(format).join(format!("{index}.{format}")),
                "image",
            )
            .unwrap();
        }
    }

    /// Writes a manifest theme: `theme.toml` plus images under `images/`.
    fn write_manifest_themed(
        themes_directory: &Path,
        theme_id: &str,
        frames: &[(u8, f64, f64)],
        image_format: &str,
    ) {
        let theme_dir = themes_directory.join(theme_id);
        fs::create_dir_all(theme_dir.join("images")).unwrap();

        let frame_toml: String = frames
            .iter()
            .map(|(index, altitude, azimuth)| {
                format!(
                    "\n[[solar.frames]]\nindex = {index}\naltitude = {altitude}\nazimuth = {azimuth}\n"
                )
            })
            .collect();

        fs::write(
            theme_dir.join(THEME_MANIFEST_FILENAME),
            format!(
                r#"schema = 1

[theme]
id = "{theme_id}"
name = "{theme_id}"
author = "tester"
version = 1
created_at = 1700000000
image_format = "{image_format}"

[solar]
mode = "native"
{frame_toml}"#
            ),
        )
        .unwrap();

        for (index, _, _) in frames {
            fs::write(
                theme_dir
                    .join("images")
                    .join(format!("{}.{image_format}", u16::from(*index) + 1)),
                "image",
            )
            .unwrap();
        }
    }

    // ── ThemeValidator ──────────────────────────────────────────────────────

    #[test]
    fn validator_accepts_a_legacy_solar_json_theme() {
        let dir = scratch("validator_legacy");
        write_legacy(
            &dir,
            "Big Sur",
            &[(0, -30.0, 0.0), (1, 30.0, 180.0)],
            "jpg",
            &[1, 2],
        );

        assert!(ThemeValidator::validate(&dir, "Big Sur", false, &ImageFormat::Jpeg).is_ok());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validator_rejects_a_missing_theme_directory() {
        let dir = scratch("validator_missing");

        assert!(ThemeValidator::validate(&dir, "Absent", false, &ImageFormat::Jpeg).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validator_reports_a_missing_frame_image() {
        let dir = scratch("validator_missing_image");
        // Two frames, one image: the theme cannot be applied, so it must not validate.
        write_legacy(
            &dir,
            "Partial",
            &[(0, -30.0, 0.0), (1, 30.0, 180.0)],
            "jpg",
            &[1],
        );

        assert!(ThemeValidator::validate(&dir, "Partial", false, &ImageFormat::Jpeg).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validator_rejects_a_theme_without_frames() {
        let dir = scratch("validator_no_frames");
        let theme_dir = dir.join("Empty");
        fs::create_dir_all(theme_dir.join("jpg")).unwrap();
        fs::write(theme_dir.join("jpg").join("1.jpg"), "image").unwrap();

        assert!(ThemeValidator::validate(&dir, "Empty", false, &ImageFormat::Jpeg).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    /// Real themes reuse one image for several sun positions, so a repeated frame
    /// index is not a defect.
    /// The manifest path has rejected an empty frame list all along; the legacy
    /// `solar.json` path accepted `[]`, so such a theme installed cleanly and then
    /// failed every cycle in the daemon.
    #[test]
    fn validator_rejects_an_empty_solar_json() {
        let dir = scratch("validator_empty_array");
        let theme_dir = dir.join("EmptyArray");
        fs::create_dir_all(theme_dir.join("jpg")).unwrap();
        fs::write(theme_dir.join("solar.json"), "[]").unwrap();

        let error = ThemeValidator::validate(&dir, "EmptyArray", false, &ImageFormat::Jpeg)
            .expect_err("an empty frame list is not a theme");

        assert!(
            error.to_string().contains("no solar frames"),
            "the error has to name the empty frame list: {error}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validator_accepts_a_theme_with_repeated_frame_indices() {
        let dir = scratch("validator_repeated");
        write_legacy(
            &dir,
            "Repeated",
            &[(0, -30.0, 0.0), (0, -10.0, 0.0)],
            "jpg",
            &[1],
        );

        assert!(ThemeValidator::validate(&dir, "Repeated", false, &ImageFormat::Jpeg).is_ok());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validator_accepts_a_manifest_theme_and_its_own_format() {
        let dir = scratch("validator_manifest");
        write_manifest_themed(
            &dir,
            "My Theme",
            &[(0, -30.0, 0.0), (1, 30.0, 180.0)],
            "png",
        );

        // The configuration says jpeg; the manifest says png, and the manifest wins.
        assert!(ThemeValidator::validate(&dir, "My Theme", true, &ImageFormat::Jpeg).is_ok());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validator_rejects_an_altitude_out_of_range() {
        let dir = scratch("validator_altitude");
        write_manifest_themed(&dir, "Bad Altitude", &[(0, 91.0, 0.0)], "png");

        let error = ThemeValidator::validate(&dir, "Bad Altitude", true, &ImageFormat::Png)
            .expect_err("an altitude above the zenith is not a sun position");

        assert!(
            matches!(
                error,
                crate::error::DwallError::ThemeProcessing(ThemeError::InvalidAltitude(_))
            ),
            "{error}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validator_rejects_an_azimuth_of_360() {
        // 360 is north again, but the documented range is [0, 360).
        let dir = scratch("validator_azimuth");
        write_manifest_themed(&dir, "Bad Azimuth", &[(0, 10.0, 360.0)], "png");

        let error = ThemeValidator::validate(&dir, "Bad Azimuth", true, &ImageFormat::Png)
            .expect_err("360 is outside the documented range");

        assert!(
            matches!(
                error,
                crate::error::DwallError::ThemeProcessing(ThemeError::InvalidAzimuth(_))
            ),
            "{error}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// A legacy theme's angles are trusted, so an impossible one is accepted there —
    /// the range check is for manifests, which a maker generates.
    #[test]
    fn validator_trusts_a_legacy_themes_angles() {
        let dir = scratch("validator_legacy_angles");
        write_legacy(&dir, "Trusted", &[(0, 100.0, 400.0)], "jpg", &[1]);

        assert!(ThemeValidator::validate(&dir, "Trusted", false, &ImageFormat::Jpeg).is_ok());

        let _ = fs::remove_dir_all(&dir);
    }

    // ── Input limits ────────────────────────────────────────────────────────

    /// A theme is external input and its frames stay resident once parsed, so a file
    /// that declares more than the limit must be refused instead of allocated.
    #[test]
    fn a_theme_with_more_frames_than_the_limit_is_refused() {
        let dir = scratch("too_many_frames");
        let frames: Vec<(u8, f64, f64)> = (0..=MAX_THEME_FRAMES)
            .map(|index| ((index % 256) as u8, 0.0, 0.0))
            .collect();
        write_legacy(&dir, "Massive", &frames, "jpg", &[]);

        let error = super::load::read_theme_data(&dir.join("Massive"))
            .err()
            .expect("a theme over the frame limit must be refused");

        assert!(
            matches!(
                error,
                crate::error::DwallError::ThemeProcessing(ThemeError::TooManyFrames { .. })
            ),
            "{error}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_manifest_with_more_frames_than_the_limit_is_refused() {
        let dir = scratch("too_many_manifest_frames");
        let theme_dir = dir.join("Massive");
        fs::create_dir_all(&theme_dir).unwrap();
        let frames: String = (0..=MAX_THEME_FRAMES)
            .map(|index| {
                format!(
                    "\n[[solar.frames]]\nindex = {}\naltitude = 0.0\nazimuth = 0.0\n",
                    index % 256
                )
            })
            .collect();
        fs::write(
            theme_dir.join(THEME_MANIFEST_FILENAME),
            format!(
                "schema = 1\n\n[theme]\nid = \"Massive\"\nname = \"Massive\"\nauthor = \"tester\"\nversion = 1\ncreated_at = 1700000000\nimage_format = \"png\"\n\n[solar]\nmode = \"native\"\n{frames}"
            ),
        )
        .unwrap();

        let error = super::load::read_theme_data(&theme_dir)
            .err()
            .expect("a manifest over the frame limit must be refused");

        assert!(
            matches!(
                error,
                crate::error::DwallError::ThemeProcessing(ThemeError::TooManyFrames { .. })
            ),
            "{error}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// The size is checked before the document is parsed: an oversized source is
    /// refused without a JSON/TOML parse error (it used to be read and parsed with no
    /// bound at all). The read itself is bounded by `Read::take`.
    #[test]
    fn an_oversized_theme_file_is_refused_before_it_is_parsed() {
        let dir = scratch("oversized_source");
        let theme_dir = dir.join("Oversized");
        fs::create_dir_all(&theme_dir).unwrap();
        fs::write(
            theme_dir.join(SOLAR_CONFIG_FILENAME),
            " ".repeat(MAX_THEME_FILE_BYTES as usize + 1),
        )
        .unwrap();

        let error = super::load::read_theme_data(&theme_dir)
            .err()
            .expect("an oversized theme source must be refused");

        assert!(
            matches!(
                error,
                crate::error::DwallError::ThemeProcessing(ThemeError::ThemeFileTooLarge { .. })
            ),
            "{error}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// The same bound applies to the manifest path; only the legacy reader used to be
    /// exercised by a size test.
    #[test]
    fn an_oversized_manifest_is_refused() {
        let dir = scratch("oversized_manifest");
        let theme_dir = dir.join("Oversized");
        fs::create_dir_all(&theme_dir).unwrap();
        fs::write(
            theme_dir.join(THEME_MANIFEST_FILENAME),
            " ".repeat(MAX_THEME_FILE_BYTES as usize + 1),
        )
        .unwrap();

        let error = super::load::read_theme_data(&theme_dir)
            .err()
            .expect("an oversized manifest must be refused");

        assert!(
            matches!(
                error,
                crate::error::DwallError::ThemeProcessing(ThemeError::ThemeFileTooLarge { .. })
            ),
            "{error}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// An oversized file is still reported as a size problem when its first bytes are
    /// not valid UTF-8: the size is checked before the text is decoded.
    #[test]
    fn an_oversized_theme_file_is_refused_even_when_it_is_not_utf8() {
        let dir = scratch("oversized_binary");
        let theme_dir = dir.join("Binary");
        fs::create_dir_all(&theme_dir).unwrap();
        fs::write(
            theme_dir.join(SOLAR_CONFIG_FILENAME),
            vec![0xFFu8; MAX_THEME_FILE_BYTES as usize + 1],
        )
        .unwrap();

        let error = super::load::read_theme_data(&theme_dir)
            .err()
            .expect("an oversized binary source must be refused");

        assert!(
            matches!(
                error,
                crate::error::DwallError::ThemeProcessing(ThemeError::ThemeFileTooLarge { .. })
            ),
            "{error}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// A source that is not UTF-8 is refused without carrying its bytes: both loaders
    /// log the error with Debug, so keeping the vector would print the whole file.
    #[test]
    fn an_invalid_utf8_theme_source_is_refused() {
        let dir = scratch("invalid_utf8");
        let theme_dir = dir.join("Broken");
        fs::create_dir_all(&theme_dir).unwrap();
        fs::write(theme_dir.join(SOLAR_CONFIG_FILENAME), [0xFFu8, 0xFE, 0xFD]).unwrap();

        let error = super::load::read_theme_data(&theme_dir)
            .err()
            .expect("an invalid UTF-8 source must be refused");

        assert!(
            matches!(
                error,
                crate::error::DwallError::Io(ref source)
                    if source.kind() == std::io::ErrorKind::InvalidData
            ),
            "{error}"
        );
        assert!(
            error.to_string().contains("invalid utf-8 sequence"),
            "the message keeps the decoding position: {error}"
        );
        assert!(
            !format!("{error:?}").contains("[255,"),
            "the error must not retain the source bytes: {error:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// The limit is inclusive: a source file of exactly the limit is a theme.
    #[test]
    fn a_theme_source_at_the_file_limit_is_accepted() {
        let dir = scratch("source_at_limit");
        let theme_dir = dir.join("AtLimit");
        fs::create_dir_all(&theme_dir).unwrap();
        let json = r#"[{"index":0,"altitude":0.0,"azimuth":0.0}]"#;
        let padding = MAX_THEME_FILE_BYTES as usize - json.len();
        fs::write(
            theme_dir.join(SOLAR_CONFIG_FILENAME),
            format!("{json}{}", " ".repeat(padding)),
        )
        .unwrap();

        let data = super::load::read_theme_data(&theme_dir)
            .expect("a theme at the size limit is a valid theme");
        assert_eq!(data.angles.len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    /// The manifest path's inclusive boundary, which the legacy path above does not
    /// cover: a `>=` here would reject a legitimate 2 048-frame custom theme.
    #[test]
    fn a_manifest_at_the_frame_limit_is_accepted() {
        let dir = scratch("manifest_frames_at_limit");
        let theme_dir = dir.join("AtLimit");
        fs::create_dir_all(&theme_dir).unwrap();
        let frames: String = (0..MAX_THEME_FRAMES)
            .map(|index| {
                format!(
                    "\n[[solar.frames]]\nindex = {}\naltitude = 0.0\nazimuth = 0.0\n",
                    index % 256
                )
            })
            .collect();
        fs::write(
            theme_dir.join(THEME_MANIFEST_FILENAME),
            format!(
                "schema = 1\n\n[theme]\nid = \"AtLimit\"\nname = \"AtLimit\"\nauthor = \"tester\"\nversion = 1\ncreated_at = 1700000000\nimage_format = \"png\"\n\n[solar]\nmode = \"native\"\n{frames}"
            ),
        )
        .unwrap();

        let data = super::load::read_theme_data(&theme_dir)
            .expect("a manifest at the frame limit is a valid theme");
        assert_eq!(data.angles.len(), MAX_THEME_FRAMES);

        let _ = fs::remove_dir_all(&dir);
    }

    /// The frame limit is inclusive too: exactly the limit is a theme, one more is not.
    #[test]
    fn a_theme_at_the_frame_limit_is_accepted() {
        let dir = scratch("frames_at_limit");
        let frames: Vec<(u8, f64, f64)> = (0..MAX_THEME_FRAMES)
            .map(|index| ((index % 256) as u8, 0.0, 0.0))
            .collect();
        write_legacy(&dir, "AtLimit", &frames, "jpg", &[]);

        let data = super::load::read_theme_data(&dir.join("AtLimit"))
            .expect("a theme at the frame limit is a valid theme");
        assert_eq!(data.angles.len(), MAX_THEME_FRAMES);

        let _ = fs::remove_dir_all(&dir);
    }

    // ── Solar data cache ────────────────────────────────────────────────────

    fn cache_data(frames: usize) -> Rc<ThemeData> {
        let angles: Vec<SolarAngle> = (0..frames)
            .map(|index| SolarAngle::new(index as u8, 0.0, 0.0))
            .collect();

        Rc::new(ThemeData {
            frames: FrameIndex::new(&angles),
            angles: Rc::new(angles),
            image_format: None,
        })
    }

    /// The regression test for a theme replaced under an unchanged path: the cache
    /// is keyed by directory, so without checking the file the daemon kept the
    /// previous frames for its whole lifetime.
    #[test]
    fn cached_theme_data_is_invalidated_when_solar_json_changes() {
        let dir = scratch("cache_invalidated");
        write_legacy(
            &dir,
            "Theme",
            &[(0, -30.0, 0.0), (1, 30.0, 180.0)],
            "jpg",
            &[1, 2],
        );
        let theme_dir = dir.join("Theme");

        assert_eq!(load_cached_theme_data(&theme_dir).unwrap().angles.len(), 2);

        // A re-download replaces the frames under the same directory. No sleep: the
        // frame count changes too, so the length half of the stamp catches it either
        // way, and a wall-clock wait is the only flakiness in this suite.
        fs::write(
            theme_dir.join(SOLAR_CONFIG_FILENAME),
            solar_json(&[(0, -30.0, 0.0), (1, 0.0, 90.0), (2, 30.0, 180.0)]),
        )
        .unwrap();

        assert_eq!(
            load_cached_theme_data(&theme_dir).unwrap().angles.len(),
            3,
            "the new frames must be read, not the cached ones"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// The length half of the stamp: a rewrite that keeps the timestamp (coarse
    /// filesystem clock, or a tool that preserves mtimes) but changes the frame set
    /// must still be read again.
    #[test]
    fn a_same_timestamp_rewrite_with_a_different_length_is_read_again() {
        let dir = scratch("cache_same_timestamp");
        write_legacy(
            &dir,
            "Theme",
            &[(0, -30.0, 0.0), (1, 30.0, 180.0)],
            "jpg",
            &[1, 2],
        );
        let theme_dir = dir.join("Theme");
        let solar_path = theme_dir.join(SOLAR_CONFIG_FILENAME);

        assert_eq!(load_cached_theme_data(&theme_dir).unwrap().angles.len(), 2);

        let modified = fs::metadata(&solar_path).unwrap().modified().unwrap();
        fs::write(
            &solar_path,
            solar_json(&[(0, -30.0, 0.0), (1, 0.0, 90.0), (2, 30.0, 180.0)]),
        )
        .unwrap();

        // Put the old timestamp back, so only the length can tell the files apart.
        fs::OpenOptions::new()
            .write(true)
            .open(&solar_path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(modified))
            .unwrap();

        assert_eq!(
            load_cached_theme_data(&theme_dir).unwrap().angles.len(),
            3,
            "a same-timestamp rewrite must not be served from the cache"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// A theme id from the configuration can point at a deleted directory; the error
    /// has to name it instead of surfacing a bare `canonicalize` IO error.
    #[test]
    fn a_missing_theme_directory_is_named_in_the_error() {
        let dir = scratch("cache_missing_directory");
        let missing = dir.join("Gone");

        let error = match load_cached_theme_data(&missing) {
            Ok(_) => panic!("the directory does not exist"),
            Err(error) => error.to_string(),
        };

        assert!(
            error.contains("Gone"),
            "the theme id is in the message: {error}"
        );
        assert!(
            error.contains("does not exist"),
            "the message says what is wrong: {error}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_cached_data_is_reused_while_the_files_are_unchanged() {
        let dir = scratch("cache_reused");
        write_legacy(&dir, "Theme", &[(0, -30.0, 0.0)], "jpg", &[1]);
        let theme_dir = dir.join("Theme");

        let first = load_cached_theme_data(&theme_dir).unwrap();
        let second = load_cached_theme_data(&theme_dir).unwrap();

        assert!(
            Rc::ptr_eq(&first, &second),
            "an unchanged theme is served from the cache"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// A manifest appearing later changes both the frames and the format, so the
    /// cached copy has to go even though it is the same directory.
    #[test]
    fn a_theme_that_gains_a_manifest_is_read_again() {
        let dir = scratch("cache_manifest");
        write_legacy(&dir, "Theme", &[(0, -30.0, 0.0)], "jpg", &[1]);
        let theme_dir = dir.join("Theme");

        let legacy = load_cached_theme_data(&theme_dir).unwrap();
        assert!(legacy.image_format.is_none());

        // The source file changes (solar.json to theme.toml), so the stamp cannot
        // match even inside one filesystem clock tick; no sleep is needed.
        write_manifest_themed(&dir, "Theme", &[(0, -30.0, 0.0), (1, 30.0, 180.0)], "png");

        let manifest = load_cached_theme_data(&theme_dir).unwrap();
        assert_eq!(manifest.image_format, Some(ImageFormat::Png));
        assert_eq!(manifest.angles.len(), 2);

        let _ = fs::remove_dir_all(&dir);
    }

    fn cache_key(index: usize) -> PathBuf {
        PathBuf::from(format!("C:/themes/theme{index}"))
    }

    #[test]
    fn the_solar_cache_never_exceeds_its_capacity() {
        let mut cache = SolarAngleCache::new();

        for index in 0..SOLAR_CACHE_CAPACITY * 2 {
            let key = cache_key(index);
            cache.insert(key.clone(), key, None, cache_data(1));
        }

        assert_eq!(cache.entries.len(), SOLAR_CACHE_CAPACITY);
        assert_eq!(cache.order.len(), SOLAR_CACHE_CAPACITY);
    }

    #[test]
    fn the_solar_cache_evicts_the_oldest_entry_at_capacity() {
        let mut cache = SolarAngleCache::new();

        for index in 0..(SOLAR_CACHE_CAPACITY + 1) {
            let key = cache_key(index);
            cache.insert(key.clone(), key, None, cache_data(1));
        }

        let oldest = cache_key(0);

        assert!(
            cache.get(&oldest, &oldest, None).is_none(),
            "the first entry is the one to go"
        );
        let newest = cache_key(SOLAR_CACHE_CAPACITY);
        assert!(cache.get(&newest, &newest, None).is_some());
    }

    #[test]
    fn a_cache_hit_moves_the_entry_to_the_back() {
        let mut cache = SolarAngleCache::new();

        for index in 0..SOLAR_CACHE_CAPACITY {
            let key = cache_key(index);
            cache.insert(key.clone(), key, None, cache_data(1));
        }

        // Reading the oldest entry makes it the most recently used, so the eviction
        // takes the one after it instead.
        let touched = cache_key(0);
        assert!(cache.get(&touched, &touched, None).is_some());

        let added = cache_key(SOLAR_CACHE_CAPACITY);
        cache.insert(added.clone(), added.clone(), None, cache_data(1));

        assert!(cache.get(&touched, &touched, None).is_some());
        let next_oldest = cache_key(1);
        assert!(cache.get(&next_oldest, &next_oldest, None).is_none());
    }

    // ── Manifest precedence ─────────────────────────────────────────────────

    #[test]
    fn a_manifest_theme_wins_over_solar_json() {
        let dir = scratch("manifest_wins");
        // Both files present, with different frames and formats.
        write_legacy(
            &dir,
            "Theme",
            &[(0, -30.0, 0.0), (1, 0.0, 90.0)],
            "jpg",
            &[1, 2],
        );
        write_manifest_themed(&dir, "Theme", &[(0, -30.0, 0.0), (1, 30.0, 180.0)], "png");

        let data = load_cached_theme_data(&dir.join("Theme")).unwrap();

        assert_eq!(data.image_format, Some(ImageFormat::Png));
        assert_eq!(data.angles.len(), 2);
        assert_eq!(data.angles[1].altitude(), 30.0, "the manifest's frames");

        let _ = fs::remove_dir_all(&dir);
    }

    // ── Round selection over a changing theme list ──────────────────────────

    /// The regression test for a theme deleted mid-round: the draw is kept in
    /// memory, and naming a theme that is gone makes the next cycle fail.
    #[test]
    fn select_next_skips_a_theme_removed_after_the_round_started() {
        let mut selector = DailyRandomThemeSelector::new();
        // A round drawn from ["a", "b", "c"] whose next entry is "b"; the order is
        // set directly so the test does not depend on the shuffle's seed.
        selector.shuffle_order = vec!["b".to_string(), "c".to_string(), "a".to_string()];

        // "b" is deleted from disk before the next draw.
        let available = vec!["a".to_string(), "c".to_string()];

        assert_eq!(
            selector.select_next(&available),
            Some("c".to_string()),
            "the removed theme is skipped and the round keeps its order"
        );
        assert_eq!(selector.select_next(&available), Some("a".to_string()));

        // The round is exhausted, so the next draw starts a new one.
        assert!(available.contains(&selector.select_next(&available).unwrap()));
    }

    #[test]
    fn a_round_still_uses_every_theme_once_while_nothing_changes() {
        let mut selector = DailyRandomThemeSelector::new();
        let themes = vec!["a".to_string(), "b".to_string(), "c".to_string()];

        let mut drawn: Vec<String> = (0..3)
            .map(|_| selector.select_next(&themes).unwrap())
            .collect();
        drawn.sort();

        assert_eq!(drawn, themes);
    }

    #[test]
    fn test_simple_rng_deterministic() {
        let mut rng1 = SimpleRng::new(12345);
        let mut rng2 = SimpleRng::new(12345);

        for _ in 0..10 {
            assert_eq!(rng1.next(), rng2.next());
        }
    }

    #[test]
    fn test_simple_rng_shuffle() {
        let mut rng = SimpleRng::new(42);
        let mut items = vec![1, 2, 3, 4, 5];
        rng.shuffle(&mut items);

        let mut sorted = items.clone();
        sorted.sort();
        assert_eq!(sorted, vec![1, 2, 3, 4, 5]);
    }

    #[test]
    fn test_daily_selector_needs_switch() {
        let selector = DailyRandomThemeSelector::new();
        let today = Date::new(2026, time::Month::August, 1);

        assert!(selector.needs_switch(&today));
    }

    #[test]
    fn test_daily_selector_no_switch_same_day() {
        let mut selector = DailyRandomThemeSelector::new();
        let today = Date::new(2026, time::Month::August, 1);

        selector.mark_applied(&today);
        assert!(!selector.needs_switch(&today));
    }

    #[test]
    fn test_daily_selector_switch_new_day() {
        let mut selector = DailyRandomThemeSelector::new();
        let today = Date::new(2026, time::Month::August, 1);
        let tomorrow = Date::new(2026, time::Month::August, 2);

        selector.mark_applied(&today);
        assert!(selector.needs_switch(&tomorrow));
    }

    #[test]
    fn test_wallpaper_image_path_is_one_based() {
        let dir = Path::new("C:/themes/Demo");

        assert!(wallpaper_image_path(dir, 0, &ImageFormat::Jpeg, false).ends_with("jpg/1.jpg"));
        // `u8::MAX` must widen instead of wrapping to `0.jpg`.
        assert!(
            wallpaper_image_path(dir, u8::MAX, &ImageFormat::Jpeg, false).ends_with("jpg/256.jpg")
        );
        assert!(wallpaper_image_path(dir, 2, &ImageFormat::Png, true).ends_with("images/3.png"));
    }

    #[test]
    fn test_daily_selector_restore_keeps_today_and_avoids_repeat() {
        let mut selector = DailyRandomThemeSelector::new();
        let today = Date::new(2026, time::Month::August, 1);
        let themes = vec!["a".to_string(), "b".to_string(), "c".to_string()];

        assert!(selector.restore("b", &themes, &today));
        assert!(!selector.needs_switch(&today), "today's draw must be kept");

        // The restored theme sits first in the shuffle, so it is not drawn again
        // before the other candidates.
        let next = selector.select_next(&themes).unwrap();
        assert_ne!(next, "b");
    }

    #[test]
    fn test_daily_selector_restore_rejects_missing_theme() {
        let mut selector = DailyRandomThemeSelector::new();
        let today = Date::new(2026, time::Month::August, 1);
        let themes = vec!["a".to_string()];

        assert!(!selector.restore("gone", &themes, &today));
        assert!(selector.needs_switch(&today));
    }

    #[test]
    fn test_daily_selector_select_next() {
        let mut selector = DailyRandomThemeSelector::new();
        let themes = vec![
            "theme1".to_string(),
            "theme2".to_string(),
            "theme3".to_string(),
        ];

        let selected = selector.select_next(&themes);
        assert!(selected.is_some());
        assert!(themes.contains(&selected.unwrap()));
    }

    #[test]
    fn test_daily_selector_empty_themes() {
        let mut selector = DailyRandomThemeSelector::new();
        let themes: Vec<String> = vec![];

        assert!(selector.select_next(&themes).is_none());
    }

    #[test]
    fn test_pool_filtering_empty_pool() {
        let available = vec![
            "theme1".to_string(),
            "theme2".to_string(),
            "theme3".to_string(),
        ];
        let pool: Option<Vec<String>> = Some(vec![]);

        let themes_to_select = filter_themes_by_pool(&available, pool.as_deref());

        assert!(themes_to_select.is_empty());
    }

    #[test]
    fn test_pool_filtering_with_valid_pool() {
        let available = vec![
            "theme1".to_string(),
            "theme2".to_string(),
            "theme3".to_string(),
        ];
        let pool = Some(vec!["theme1".to_string(), "theme3".to_string()]);

        let themes_to_select = filter_themes_by_pool(&available, pool.as_deref());

        assert_eq!(themes_to_select.len(), 2);
        assert!(themes_to_select.contains(&"theme1".to_string()));
        assert!(themes_to_select.contains(&"theme3".to_string()));
    }

    #[test]
    fn test_pool_filtering_pool_has_invalid_themes() {
        let available = vec!["theme1".to_string(), "theme2".to_string()];
        let pool = Some(vec!["theme1".to_string(), "nonexistent".to_string()]);

        let themes_to_select = filter_themes_by_pool(&available, pool.as_deref());

        assert_eq!(themes_to_select.len(), 1);
        assert_eq!(themes_to_select[0], "theme1");
    }

    #[test]
    fn test_pool_filtering_none_pool_uses_all() {
        let available = vec![
            "theme1".to_string(),
            "theme2".to_string(),
            "theme3".to_string(),
        ];
        let pool: Option<Vec<String>> = None;

        let themes_to_select = filter_themes_by_pool(&available, pool.as_deref());

        assert_eq!(themes_to_select.len(), 3);
        assert_eq!(themes_to_select.len(), available.len());
        for (selected, avail) in themes_to_select.iter().zip(available.iter()) {
            assert_eq!(selected, avail);
        }
    }

    #[test]
    fn test_pool_filtering_empty_available() {
        let available: Vec<String> = vec![];
        let pool = Some(vec!["theme1".to_string()]);

        let themes_to_select = filter_themes_by_pool(&available, pool.as_deref());

        assert!(themes_to_select.is_empty());
    }

    #[test]
    fn test_pool_filtering_case_sensitive() {
        let available = vec!["Theme1".to_string(), "theme1".to_string()];
        let pool = Some(vec!["theme1".to_string()]);

        let themes_to_select = filter_themes_by_pool(&available, pool.as_deref());

        assert_eq!(themes_to_select.len(), 1);
        assert_eq!(themes_to_select[0], "theme1");
    }

    #[test]
    fn test_daily_selector_no_repeat_until_all_used() {
        let mut selector = DailyRandomThemeSelector::new();
        let themes = vec!["a".to_string(), "b".to_string(), "c".to_string()];

        let mut selected = Vec::new();
        for _ in 0..3 {
            if let Some(theme) = selector.select_next(&themes) {
                selected.push(theme);
            }
        }

        let mut sorted = selected.clone();
        sorted.sort();
        assert_eq!(sorted, vec!["a", "b", "c"]);

        let next = selector.select_next(&themes);
        assert!(next.is_some());
    }

    // ── Theme directory resolution ──────────────────────────────────────────

    /// Writes a configuration naming the two theme roots and reads it back, the way
    /// the daemon does.
    fn config_with_directories(name: &str, themes: &Path, customized: &Path) -> (Config, PathBuf) {
        let dir = scratch(name);
        let config_path = dir.join("config.toml");
        let themes = themes.display().to_string().replace('\\', "/");
        let customized = customized.display().to_string().replace('\\', "/");
        fs::write(
            &config_path,
            format!(
                "themes_directory = \"{themes}\"\ncustomized_themes_directory = \"{customized}\"\n"
            ),
        )
        .unwrap();

        (
            crate::config::ConfigReader::read_from_path(&config_path).unwrap(),
            dir,
        )
    }

    /// The bundled directory is checked first; the custom one is the fallback, and the
    /// returned flag says which was used.
    #[test]
    fn get_theme_directory_path_prefers_the_bundled_directory_then_the_custom_one() {
        let bundled = scratch("path_bundled");
        let custom = scratch("path_custom");
        let (config, config_dir) = config_with_directories("path_config", &bundled, &custom);

        // Present in neither: the custom path is the fallback.
        let (path, customized) = get_theme_directory_path(&config, "Absent");
        assert_eq!(path, custom.join("Absent"));
        assert!(customized);

        // Present in the custom root alone: it is used and reported as custom.
        fs::create_dir_all(custom.join("OnlyCustom")).unwrap();
        let (path, customized) = get_theme_directory_path(&config, "OnlyCustom");
        assert_eq!(path, custom.join("OnlyCustom"));
        assert!(customized);

        // Present in both: the bundled one wins and is not reported as custom.
        fs::create_dir_all(bundled.join("Both")).unwrap();
        fs::create_dir_all(custom.join("Both")).unwrap();
        let (path, customized) = get_theme_directory_path(&config, "Both");
        assert_eq!(path, bundled.join("Both"));
        assert!(!customized);

        let _ = fs::remove_dir_all(&bundled);
        let _ = fs::remove_dir_all(&custom);
        let _ = fs::remove_dir_all(&config_dir);
    }

    #[test]
    fn is_theme_directory_needs_solar_json_or_a_manifest() {
        let dir = scratch("is_theme");

        let solar = dir.join("solar_theme");
        fs::create_dir_all(&solar).unwrap();
        fs::write(solar.join(SOLAR_CONFIG_FILENAME), "[]").unwrap();
        assert!(is_theme_directory(&solar));

        let manifest = dir.join("manifest_theme");
        fs::create_dir_all(&manifest).unwrap();
        fs::write(manifest.join(THEME_MANIFEST_FILENAME), "").unwrap();
        assert!(is_theme_directory(&manifest));

        let empty = dir.join("empty");
        fs::create_dir_all(&empty).unwrap();
        assert!(!is_theme_directory(&empty));
        assert!(!is_theme_directory(&dir.join("absent")));

        let _ = fs::remove_dir_all(&dir);
    }

    /// A malformed solar.json and a missing one are different failures, so the log and
    /// the caller can tell "corrupt theme" from "not a theme".
    #[test]
    fn a_corrupt_solar_json_is_a_parse_error_not_a_missing_file() {
        let dir = scratch("corrupt_solar");

        let broken = dir.join("Broken");
        fs::create_dir_all(&broken).unwrap();
        fs::write(broken.join(SOLAR_CONFIG_FILENAME), "{not json").unwrap();
        match read_solar_angles(&broken) {
            Err(crate::error::DwallError::SerdeJson(_)) => {}
            other => panic!("expected a JSON parse error, got {other:?}"),
        }

        let missing = dir.join("Missing");
        fs::create_dir_all(&missing).unwrap();
        match read_solar_angles(&missing) {
            Err(crate::error::DwallError::ThemeProcessing(
                ThemeError::SolarConfigurationMissing,
            )) => {}
            other => panic!("expected SolarConfigurationMissing, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }

    // ── SimpleRng ───────────────────────────────────────────────────────────

    #[test]
    fn simple_rng_new_zero_is_never_stuck_at_zero() {
        let mut rng = SimpleRng::new(0);
        assert_eq!(rng.state, 1, "xorshift needs a non-zero state");

        let first = rng.next();
        assert_ne!(first, 0, "the first draw cannot be zero from state 1");
        let second = rng.next();
        assert_ne!(second, first, "the state has to keep moving");
    }

    #[test]
    fn shuffle_is_a_permutation() {
        let mut values: Vec<u32> = (0..64).collect();
        let original = values.clone();

        SimpleRng::new(0).shuffle(&mut values);

        let mut sorted = values.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, original, "every element has to survive the shuffle");

        // Empty and single-element slices are no-ops, not panics.
        let mut empty: Vec<u32> = Vec::new();
        SimpleRng::new(0).shuffle(&mut empty);
        assert!(empty.is_empty());

        let mut single = vec![7];
        SimpleRng::new(0).shuffle(&mut single);
        assert_eq!(single, vec![7]);
    }
}
