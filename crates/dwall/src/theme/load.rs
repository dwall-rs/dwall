//! Reading and caching a theme's solar frames.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use crate::config::{Config, ImageFormat};
use crate::theme_manifest::{THEME_MANIFEST_FILENAME, ThemeManifest};
use crate::wallpaper::FrameIndex;
use crate::{DwallResult, SolarAngle};

use super::{MAX_THEME_FRAMES, ThemeError, read_theme_source};

/// Solar configuration filename
pub(crate) const SOLAR_CONFIG_FILENAME: &str = "solar.json";

// ── Theme directory & solar angle loading ───────────────────────────────────

/// Resolves the theme directory, returning `(path, is_customized)`.
pub fn get_theme_directory_path(configuration: &Config, theme_identifier: &str) -> (PathBuf, bool) {
    let path = configuration.themes_directory().join(theme_identifier);
    if path.exists() {
        return (path, false);
    }

    let path = configuration
        .customized_themes_directory()
        .join(theme_identifier);

    (path, true)
}

/// Whether a directory looks like a valid theme (has `solar.json` or `theme.toml`).
pub(crate) fn is_theme_directory(theme_dir: &Path) -> bool {
    theme_dir.join(SOLAR_CONFIG_FILENAME).is_file() || ThemeManifest::exists(theme_dir)
}

/// Maximum number of theme solar-angle sets kept resident.
///
/// Random mode can cycle through an unbounded theme pool; a small LRU bounds
/// memory without meaningfully hurting the common case of 1–3 active themes.
pub(crate) const SOLAR_CACHE_CAPACITY: usize = 32;

/// Parsed theme data: the solar frames plus, for `theme.toml` themes, the image
/// format declared by the manifest. Legacy `solar.json` themes fall back to the
/// global config's image format (`None`).
pub(crate) struct ThemeData {
    /// The frames as they were declared, for callers that report or highlight them.
    pub(crate) angles: Rc<Vec<SolarAngle>>,
    /// The same frames with their trigonometry precomputed, for the match itself.
    ///
    /// Both are kept: the declared angles are what the settings window shows, while the
    /// match runs once per cycle and, through the schedule, thousands of times per
    /// recomputation.
    pub(crate) frames: FrameIndex,
    pub(crate) image_format: Option<ImageFormat>,
}

/// Bounded LRU cache of parsed theme data.
pub(crate) struct SolarAngleCache {
    pub(crate) entries: HashMap<PathBuf, CacheEntry>,
    pub(crate) order: VecDeque<PathBuf>,
}

/// The identity of the file a theme's data was read from.
///
/// The modification time alone is not enough where the filesystem clock is coarse
/// (FAT/exFAT store it with a two-second resolution, a network share can be no
/// better): a rewrite inside the same tick keeps the old timestamp. The length comes
/// from the same `fs::metadata` call and catches the common case — a replaced
/// `solar.json` or `theme.toml` whose frame set changed size — for eight bytes and
/// one comparison. `config.rs` uses the same pair for the configuration file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SourceStamp {
    modified: Option<SystemTime>,
    len: u64,
}

/// One theme's parsed data together with what it was read from.
pub(crate) struct CacheEntry {
    data: Rc<ThemeData>,
    /// The file the data came from: `theme.toml` when the theme has one, otherwise
    /// `solar.json`.
    source: PathBuf,
    /// That file's stamp when it was read.
    ///
    /// The cache used to be keyed by directory alone, so a theme whose files were
    /// replaced under an unchanged path — a re-downloaded theme, an edited custom
    /// theme — kept serving the previous contents for the life of the daemon.
    stamp: Option<SourceStamp>,
}

impl SolarAngleCache {
    pub(crate) fn new() -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    /// The cached data for `key`, when it is still the data `source` describes.
    pub(crate) fn get(
        &mut self,
        key: &Path,
        source: &Path,
        stamp: Option<SourceStamp>,
    ) -> Option<Rc<ThemeData>> {
        let entry = self.entries.get(key)?;

        if entry.source != source || entry.stamp != stamp {
            debug!(
                theme_directory = %key.display(),
                "Theme data changed on disk, dropping the cached copy"
            );
            self.remove(key);

            return None;
        }

        let data = Rc::clone(&entry.data);
        self.touch(key);

        Some(data)
    }

    pub(crate) fn insert(
        &mut self,
        key: PathBuf,
        source: PathBuf,
        stamp: Option<SourceStamp>,
        data: Rc<ThemeData>,
    ) {
        let entry = CacheEntry {
            data,
            source,
            stamp,
        };

        if self.entries.contains_key(&key) {
            self.entries.insert(key.clone(), entry);
            self.touch(&key);
            return;
        }

        if self.entries.len() >= SOLAR_CACHE_CAPACITY
            && let Some(oldest) = self.order.pop_front()
        {
            self.entries.remove(&oldest);
        }

        self.entries.insert(key.clone(), entry);
        self.order.push_back(key);
    }

    fn remove(&mut self, key: &Path) {
        self.entries.remove(key);
        self.order.retain(|tracked| tracked != key);
    }

    fn touch(&mut self, key: &Path) {
        if let Some(position) = self.order.iter().position(|k| k == key)
            && let Some(k) = self.order.remove(position)
        {
            self.order.push_back(k);
        }
    }
}

/// The file a theme's data is read from, and the identity it last had.
fn theme_data_source(theme_dir: &Path) -> (PathBuf, Option<SourceStamp>) {
    let source = if ThemeManifest::exists(theme_dir) {
        theme_dir.join(THEME_MANIFEST_FILENAME)
    } else {
        theme_dir.join(SOLAR_CONFIG_FILENAME)
    };

    let stamp = fs::metadata(&source).ok().map(|metadata| SourceStamp {
        modified: metadata.modified().ok(),
        len: metadata.len(),
    });

    (source, stamp)
}

thread_local! {
    /// Cache solar configuration to avoid repeated reads
    static SOLAR_CACHE: RefCell<SolarAngleCache> = RefCell::new(SolarAngleCache::new());
}

/// Builds the on-disk path of a theme's wallpaper image for the given index.
///
/// Image files are 1-based (`index + 1`), so the index is widened before the
/// increment: `u8::MAX` would otherwise wrap to `0.jpg` in release builds.
pub fn wallpaper_image_path(
    theme_dir: &Path,
    index: u8,
    image_format: &ImageFormat,
    is_customized: bool,
) -> PathBuf {
    let file_name = format!("{}.{}", u16::from(index) + 1, image_format.as_str());
    if is_customized {
        theme_dir.join("images").join(file_name)
    } else {
        theme_dir.join(image_format.as_str()).join(file_name)
    }
}

/// Reads a theme's frames — from `theme.toml` when present (custom themes),
/// otherwise the legacy `solar.json` — without caching.
pub fn read_solar_angles(theme_dir: &Path) -> DwallResult<Vec<SolarAngle>> {
    Ok(read_theme_data(theme_dir)?.angles.as_ref().clone())
}

/// Reads a theme's frames and image format without caching.
pub(crate) fn read_theme_data(theme_dir: &Path) -> DwallResult<ThemeData> {
    let (angles, image_format) = if ThemeManifest::exists(theme_dir) {
        let manifest = ThemeManifest::read(theme_dir)?;

        (
            manifest.solar_angles()?,
            Some(manifest.image_format().clone()),
        )
    } else {
        (read_solar_json(theme_dir)?, None)
    };

    Ok(ThemeData {
        frames: FrameIndex::new(&angles),
        angles: Rc::new(angles),
        image_format,
    })
}

/// Reads a legacy theme's `solar.json`.
fn read_solar_json(theme_dir: &Path) -> DwallResult<Vec<SolarAngle>> {
    let solar_config_path = theme_dir.join(SOLAR_CONFIG_FILENAME);
    if !solar_config_path.exists() {
        // Debug rather than error: the engine reports this once per failure (see
        // `ThemeEngine`'s failure reporter), and a broken theme is retried every
        // cycle — one error line per cycle rotated the log within days.
        debug!(
            solar_config_path = %solar_config_path.display(),
            "Solar configuration file is missing"
        );
        return Err(ThemeError::SolarConfigurationMissing.into());
    }

    let solar_config_content = read_theme_source(&solar_config_path).map_err(|read_error| {
        debug!(
            solar_config_path = %solar_config_path.display(),
            error = ?read_error,
            "Failed to read solar configuration file"
        );
        read_error
    })?;

    let solar_angles: Vec<SolarAngle> =
        serde_json::from_str(&solar_config_content).map_err(|parse_error| {
            debug!(
                solar_config_path = %solar_config_path.display(),
                error = ?parse_error,
                "Failed to parse solar configuration JSON"
            );
            parse_error
        })?;

    // The frame count is bounded here as well as in the manifest path: a hand-deployed
    // `solar.json` is external input, and its frames stay resident once parsed.
    if solar_angles.len() > MAX_THEME_FRAMES {
        debug!(
            solar_config_path = %solar_config_path.display(),
            frames = solar_angles.len(),
            limit = MAX_THEME_FRAMES,
            "Solar configuration declares more frames than the daemon accepts"
        );
        return Err(ThemeError::TooManyFrames {
            frames: solar_angles.len(),
            limit: MAX_THEME_FRAMES,
        }
        .into());
    }

    // The manifest path rejects a theme with no frames (`NoSolarFrames`); this path
    // accepted an empty array, so a theme whose `solar.json` was `[]` passed
    // validation and then failed every cycle with "expected 0, found 0".
    if solar_angles.is_empty() {
        // The error is returned and the engine reports it with the other failures, so a
        // second ERROR here repeated it every cycle.
        debug!(
            solar_config_path = %solar_config_path.display(),
            "Solar configuration declares no frames"
        );
        return Err(ThemeError::NoSolarFrames.into());
    }

    debug!(
        solar_angles_count = solar_angles.len(),
        "Successfully loaded solar configuration"
    );

    Ok(solar_angles)
}

/// Load theme data (frames + image format) for a specific theme directory.
///
/// Returns a shared handle so callers never clone the angle list on a hit.
pub(crate) fn load_cached_theme_data(theme_directory: &Path) -> DwallResult<Rc<ThemeData>> {
    #[cfg(test)]
    loads::bump();

    if !theme_directory.is_dir() {
        return Err(
            ThemeError::ThemeDirectoryNotFound(theme_directory.display().to_string()).into(),
        );
    }

    let theme_directory = theme_directory.canonicalize()?;
    debug!(path = %theme_directory.display(), "Loading theme data from canonical and absolute path");

    let (source, stamp) = theme_data_source(&theme_directory);

    if let Some(cached) =
        SOLAR_CACHE.with(|cache| cache.borrow_mut().get(&theme_directory, &source, stamp))
    {
        debug!("Using cached theme data");
        return Ok(cached);
    }

    let data = Rc::new(read_theme_data(&theme_directory)?);
    SOLAR_CACHE.with(|cache| {
        cache
            .borrow_mut()
            .insert(theme_directory.to_path_buf(), source, stamp, data.clone());
    });

    Ok(data)
}

/// How many times theme data was loaded on this thread.
///
/// The schedule probe visits thousands of instants, and resolving a theme inside it
/// canonicalizes a path and stats a manifest. The test that pins "resolved once per
/// probe" counts these calls instead of timing the search.
#[cfg(test)]
pub(crate) mod loads {
    use std::cell::Cell;

    thread_local! {
        static LOADS: Cell<u32> = const { Cell::new(0) };
    }

    pub(crate) fn bump() {
        LOADS.with(|value| value.set(value.get() + 1));
    }

    pub(crate) fn read() -> u32 {
        LOADS.with(Cell::get)
    }
}
