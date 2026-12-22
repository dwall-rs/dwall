//! Validating a theme directory before it is applied or shown.

use std::path::Path;
use std::rc::Rc;

use crate::DwallResult;
use crate::config::ImageFormat;

use super::ThemeError;
use super::load::{ThemeData, load_cached_theme_data, read_theme_data};

// ── Validation ──────────────────────────────────────────────────────────────

/// Validates that a solar theme exists and has the proper configuration and
/// image files.
pub struct ThemeValidator;

impl ThemeValidator {
    /// Validates a solar theme directory.
    pub fn validate(
        themes_directory: &Path,
        theme_identifier: &str,
        is_customized: bool,
        image_format: &ImageFormat,
    ) -> DwallResult<()> {
        Self::validate_with(
            themes_directory,
            theme_identifier,
            is_customized,
            image_format,
            load_cached_theme_data,
        )
    }

    /// Validates a solar theme directory, reading its files instead of the cache.
    ///
    /// [`validate`](Self::validate) reuses the daemon's parse cache, which is keyed
    /// by path. A caller that has just replaced the *contents* of a directory under
    /// an unchanged path — the settings app checking a freshly extracted staging
    /// directory, which reuses `<id>.staging` for every download of that theme —
    /// would otherwise be shown the previous download's frames and image format.
    pub fn validate_uncached(
        themes_directory: &Path,
        theme_identifier: &str,
        is_customized: bool,
        image_format: &ImageFormat,
    ) -> DwallResult<()> {
        Self::validate_with(
            themes_directory,
            theme_identifier,
            is_customized,
            image_format,
            |theme_directory| Ok(Rc::new(read_theme_data(theme_directory)?)),
        )
    }

    fn validate_with(
        themes_directory: &Path,
        theme_identifier: &str,
        is_customized: bool,
        image_format: &ImageFormat,
        load_theme_data: impl Fn(&Path) -> DwallResult<Rc<ThemeData>>,
    ) -> DwallResult<()> {
        trace!(
            theme_id = theme_identifier,
            themes_directory = %themes_directory.display(),
            "Starting solar theme validation"
        );

        let theme_directory_path = themes_directory.join(theme_identifier);

        if !theme_directory_path.exists() {
            warn!(
                theme_id = theme_identifier,
                theme_path = %theme_directory_path.display(),
                "Solar theme directory not found"
            );
            return Err(ThemeError::ThemeDirectoryNotFound(theme_identifier.to_string()).into());
        }

        let theme_data = load_theme_data(&theme_directory_path)?;

        // Manifest themes: enforce the documented angle ranges (solar.json is trusted).
        if theme_data.image_format.is_some() {
            for angle in theme_data.angles.iter() {
                if !(-90.0..=90.0).contains(&angle.altitude()) {
                    return Err(ThemeError::InvalidAltitude(angle.altitude()).into());
                }
                if !(0.0..360.0).contains(&angle.azimuth()) {
                    return Err(ThemeError::InvalidAzimuth(angle.azimuth()).into());
                }
            }
        }

        // Custom themes carry their own image format; legacy themes use the config's.
        let effective_format = theme_data
            .image_format
            .clone()
            .unwrap_or_else(|| image_format.clone());

        let expected_image_indices: Vec<u8> = theme_data
            .angles
            .iter()
            .map(|angle| angle.index())
            .collect();

        if !validate_theme_image_files(
            &theme_directory_path,
            &expected_image_indices,
            is_customized,
            effective_format.as_str(),
        ) {
            warn!(
                theme_id = theme_identifier,
                expected_images = expected_image_indices.len(),
                "Solar theme image validation failed"
            );
            return Err(ThemeError::ImageSolarConfigurationMismatch {
                expected: expected_image_indices.len(),
                found: 0,
            }
            .into());
        }

        info!(
            theme_id = theme_identifier,
            solar_angles_count = theme_data.angles.len(),
            is_customized = is_customized,
            "Solar theme validation completed successfully"
        );
        Ok(())
    }
}

/// Validates that all required image files exist for the theme's solar configuration
fn validate_theme_image_files(
    theme_directory: &Path,
    expected_image_indices: &[u8],
    is_customized: bool,
    image_file_format: &str,
) -> bool {
    let images_directory_path = if is_customized {
        theme_directory.join("images")
    } else {
        theme_directory.join(image_file_format)
    };

    if !images_directory_path.is_dir() {
        warn!(
            images_directory = %images_directory_path.display(),
            "Theme images directory not found or is not a directory"
        );
        return false;
    }

    let mut missing_images_count = 0;
    let validation_successful = expected_image_indices.iter().all(|&image_index| {
        let image_filename = format!("{}.{}", u16::from(image_index) + 1, image_file_format);
        let image_file_path = images_directory_path.join(image_filename);

        let image_exists = image_file_path.exists() && image_file_path.is_file();
        if !image_exists {
            missing_images_count += 1;
            warn!(
                image_path = %image_file_path.display(),
                image_index = image_index,
                "Required theme image file is missing"
            );
        }
        image_exists
    });

    if !validation_successful {
        error!(
            missing_images = missing_images_count,
            total_expected = expected_image_indices.len(),
            "Theme image validation failed due to missing files"
        );
    }

    validation_successful
}
