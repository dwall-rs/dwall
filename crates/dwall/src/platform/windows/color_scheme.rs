//! Windows implementation of [`ColorSchemeProvider`].

use windows::Win32::{
    Foundation::{ERROR_MORE_DATA, LPARAM, WPARAM},
    System::Registry::{KEY_QUERY_VALUE, KEY_SET_VALUE, REG_DWORD, REG_VALUE_TYPE},
    UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    },
};
use windows::core::w;

use crate::{
    DwallResult,
    color_scheme::{ColorScheme, ColorSchemeProvider},
    platform::{RegistryError, RegistryKey},
};

/// Color scheme manager for Windows system theme management
pub struct ColorSchemeScheduler;

impl ColorSchemeScheduler {
    const PERSONALIZE_KEY_PATH: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    const APPS_THEME_VALUE: &str = "AppsUseLightTheme";
    const SYSTEM_THEME_VALUE: &str = "SystemUsesLightTheme";

    pub fn new() -> Self {
        Self
    }
}

impl Default for ColorSchemeScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl ColorSchemeScheduler {
    /// Reads one of the two `*UseLightTheme` values, `None` when it is missing or not a
    /// usable DWORD.
    fn read_scheme(
        &self,
        registry_key: &RegistryKey,
        value_name: &str,
    ) -> Result<Option<ColorScheme>, RegistryError> {
        let mut data: u32 = 0;
        let mut data_size = std::mem::size_of_val(&data) as u32;
        let mut data_type = REG_DWORD;

        match registry_key.query_optional(
            value_name,
            Some(std::ptr::addr_of_mut!(data_type)),
            Some(std::ptr::addr_of_mut!(data) as *mut u8),
            Some(&mut data_size),
        ) {
            Ok(Some(())) => {}
            Ok(None) => return Ok(None),
            // The value exists but does not fit a DWORD (for example a REG_SZ with more
            // than four bytes). It cannot be decoded; treat it as missing so the write
            // path replaces it instead of failing every cycle on the read.
            Err(RegistryError::Query(error)) if error == ERROR_MORE_DATA => {
                warn!(
                    value_name = value_name,
                    "Theme registry value is larger than a DWORD; treating it as missing"
                );
                return Ok(None);
            }
            Err(error) => return Err(error),
        }

        let decoded = decode_scheme(data_type, data_size, data);
        if decoded.is_none() {
            warn!(
                value_name = value_name,
                data_type = data_type.0,
                data_size = data_size,
                "Theme registry value is not a 0/1 DWORD; treating it as missing"
            );
        } else {
            debug!(value = data, value_name = value_name, "Read theme value");
        }

        Ok(decoded)
    }

    /// The two `*UseLightTheme` values the daemon writes: apps and the system/taskbar.
    ///
    /// `None` means missing or malformed. A missing value is a state the write path can
    /// repair — a profile that never opened Personalization, a policy-managed image — and
    /// the old code filled it in from a fallback (apps as Dark, system as apps), which
    /// could match the target and let the equality fast path skip the write. Any other
    /// failure to read the apps value is a failed observation: reporting it as Dark would
    /// look like a manual switch to `someone_else_changed` and start a pause on nothing.
    /// A failure to read the system value is warned and treated as missing, so the write
    /// path rewrites both values.
    fn current_schemes(&self) -> DwallResult<(Option<ColorScheme>, Option<ColorScheme>)> {
        let registry_key = RegistryKey::open(Self::PERSONALIZE_KEY_PATH, KEY_QUERY_VALUE)?;
        let apps = self.read_scheme(&registry_key, Self::APPS_THEME_VALUE)?;
        if apps.is_none() {
            warn!("The apps theme value is absent or invalid; assuming dark until it is written");
        }
        let system = match self.read_scheme(&registry_key, Self::SYSTEM_THEME_VALUE) {
            Ok(value) => value,
            Err(e) => {
                warn!(error = ?e, "Could not read the system theme value; treating it as missing");
                None
            }
        };

        Ok((apps, system))
    }
}

/// Decode a `*UseLightTheme` value from its registry type, length and DWORD contents.
///
/// Only a 4-byte `REG_DWORD` holding 0 (dark) or 1 (light) is a usable answer. A
/// `REG_SZ` read into the DWORD buffer used to be taken as a random value, a shorter
/// value was read as partial data, an oversized value failed every cycle, and any
/// non-1 DWORD was silently called dark.
fn decode_scheme(data_type: REG_VALUE_TYPE, data_size: u32, data: u32) -> Option<ColorScheme> {
    if data_type != REG_DWORD || data_size != std::mem::size_of::<u32>() as u32 {
        return None;
    }

    match data {
        0 => Some(ColorScheme::Dark),
        1 => Some(ColorScheme::Light),
        _ => None,
    }
}

/// Whether both stored values already show `scheme`.
///
/// `None` (missing or malformed) is never equal: the old code filled a missing value in
/// from a fallback (apps as Dark, system as apps), so a Dark target could match and the
/// write that would have repaired the value never ran.
fn both_schemes_are(
    apps: Option<ColorScheme>,
    system: Option<ColorScheme>,
    scheme: ColorScheme,
) -> bool {
    apps == Some(scheme) && system == Some(scheme)
}

impl ColorSchemeProvider for ColorSchemeScheduler {
    /// Retrieve the current app color scheme from registry.
    fn get_current_scheme(&self) -> DwallResult<ColorScheme> {
        debug!("Retrieving current system color scheme");
        Ok(self.current_schemes()?.0.unwrap_or(ColorScheme::Dark))
    }

    fn set_color_scheme(&self, scheme: ColorScheme) -> DwallResult<()> {
        let (apps, system) = self.current_schemes()?;
        if both_schemes_are(apps, system, scheme) {
            // Runs once per cycle, so keep it out of the info stream.
            debug!(scheme = %scheme, "Color scheme is already set");
            return Ok(());
        }

        info!(scheme = %scheme, "Setting system color scheme");
        let registry_key = RegistryKey::open(Self::PERSONALIZE_KEY_PATH, KEY_SET_VALUE)?;

        let value = scheme.to_le_bytes();

        registry_key
            .set(Self::APPS_THEME_VALUE, REG_DWORD, &value)
            .map_err(|e| {
                error!(error = ?e, "Failed to set apps theme value");
                e
            })?;
        info!(scheme = %scheme, "Successfully set apps theme value");

        registry_key
            .set(Self::SYSTEM_THEME_VALUE, REG_DWORD, &value)
            .map_err(|e| {
                error!(error = ?e, "Failed to set system theme value");
                e
            })?;
        info!(scheme = %scheme, "Successfully set system theme value");

        notify_theme_change()?;

        if !verify_theme_change(scheme)? {
            warn!("Theme change may not have been applied correctly");
        }

        Ok(())
    }
}

/// Waits briefly for the shell to apply a change, then re-reads the current value.
///
/// The sleep has to happen *before* the re-read, otherwise the comparison inspects
/// the pre-change value (and the wait buys nothing).
fn verify_theme_change(expected: ColorScheme) -> DwallResult<bool> {
    std::thread::sleep(std::time::Duration::from_millis(100));

    Ok(ColorSchemeScheduler.get_current_scheme()? == expected)
}

/// Notify the system about theme changes
fn notify_theme_change() -> DwallResult<()> {
    trace!("Broadcasting theme change notifications");

    // A broadcast of `WM_SETTINGCHANGE` with a string is what Windows itself sends for
    // a theme change, and `SendMessageTimeoutW` is the API for it: delivery is
    // synchronous, bounded, and gives up on a hung shell instead of leaving the daemon
    // waiting. `SendNotifyMessageW` returns as soon as the message is posted to a
    // window owned by another thread, so a receiver could read the string after the
    // call returned. The macro yields a static, NUL-terminated literal, which keeps the
    // pointer valid for the whole delivery either way.
    let theme_changed = w!("ImmersiveColorSet");

    let sent = unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(theme_changed.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            1_000,
            None,
        )
    };

    if sent.0 == 0 {
        // The values are written; a shell that did not answer is worth a line, but not
        // a failed cycle, and the next cycle's equality fast path would not retry it.
        warn!(
            error = ?std::io::Error::last_os_error(),
            "Timed out broadcasting the theme change; the values are written"
        );
    }

    debug!("Notified system about theme change");

    Ok(())
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Registry::{REG_DWORD, REG_SZ};

    use super::*;

    /// A missing (or malformed) value must not match the target, or the equality fast
    /// path would skip the write that repairs it — the case the old Dark assumption hid.
    #[test]
    fn a_missing_theme_value_is_not_already_the_target() {
        assert!(both_schemes_are(
            Some(ColorScheme::Light),
            Some(ColorScheme::Light),
            ColorScheme::Light
        ));
        assert!(!both_schemes_are(
            None,
            Some(ColorScheme::Dark),
            ColorScheme::Dark
        ));
        assert!(!both_schemes_are(
            Some(ColorScheme::Dark),
            None,
            ColorScheme::Dark
        ));
        assert!(!both_schemes_are(
            Some(ColorScheme::Light),
            Some(ColorScheme::Dark),
            ColorScheme::Light
        ));
    }

    /// Only a 4-byte `REG_DWORD` holding 0 or 1 is a usable theme value. A short
    /// `REG_SZ` read into the DWORD buffer used to be taken as a random value, a shorter
    /// value was read as partial data, an oversized value failed the read every cycle,
    /// and any non-1 DWORD was called dark.
    #[test]
    fn a_theme_value_is_only_a_zero_or_one_dword() {
        assert_eq!(decode_scheme(REG_DWORD, 4, 0), Some(ColorScheme::Dark));
        assert_eq!(decode_scheme(REG_DWORD, 4, 1), Some(ColorScheme::Light));
        assert_eq!(decode_scheme(REG_DWORD, 4, 2), None);
        assert_eq!(decode_scheme(REG_DWORD, 4, u32::MAX), None);
        assert_eq!(decode_scheme(REG_SZ, 4, 1), None, "a string is not a DWORD");
        assert_eq!(decode_scheme(REG_DWORD, 2, 1), None, "short data");
        assert_eq!(decode_scheme(REG_DWORD, 8, 1), None, "long data");
    }

    fn wide(text: &str) -> Vec<u8> {
        text.encode_utf16()
            .flat_map(|unit| unit.to_le_bytes())
            .collect()
    }

    /// The whole read path against scratch HKCU\Software values: a valid 0/1 DWORD is
    /// decoded; a non-0/1 DWORD, a short or oversized `REG_SZ`, a 2-byte DWORD holding
    /// 1, a `REG_SZ` whose bytes look like 1, and a missing value all become `None` so
    /// the write path can repair them. The `string_one_bytes` and `short_dword_one`
    /// cases make the type and length check (not the 0/1 value check) the deciding factor.
    #[test]
    fn read_scheme_accepts_only_a_four_byte_zero_or_one_dword() {
        use windows::Win32::System::Registry::{KEY_QUERY_VALUE, KEY_SET_VALUE, REG_VALUE_TYPE};

        let key = RegistryKey::open("Software", KEY_QUERY_VALUE | KEY_SET_VALUE)
            .expect("HKCU Software opens");
        let scheduler = ColorSchemeScheduler::new();
        let prefix = format!("DwallTestThemeRead_{}", std::process::id());

        let cases: [(&str, REG_VALUE_TYPE, Vec<u8>, Option<ColorScheme>); 7] = [
            (
                "zero",
                REG_DWORD,
                0u32.to_le_bytes().to_vec(),
                Some(ColorScheme::Dark),
            ),
            (
                "one",
                REG_DWORD,
                1u32.to_le_bytes().to_vec(),
                Some(ColorScheme::Light),
            ),
            ("two", REG_DWORD, 2u32.to_le_bytes().to_vec(), None),
            ("short_string", REG_SZ, wide("1\0"), None),
            ("long_string", REG_SZ, wide("0123456789\0"), None),
            // The bytes are a 1 DWORD, but the type is REG_SZ: only the type check rejects it.
            ("string_one_bytes", REG_SZ, vec![1, 0, 0, 0], None),
            // The value is 1 but only two bytes long: only the length check rejects it.
            (
                "short_dword_one",
                REG_DWORD,
                1u16.to_le_bytes().to_vec(),
                None,
            ),
        ];

        for (label, value_type, bytes, expected) in cases {
            let name = format!("{prefix}_{label}");
            key.set(&name, value_type, &bytes)
                .expect("scratch value is written");
            let read = scheduler
                .read_scheme(&key, &name)
                .expect("a scratch read must not fail");
            assert_eq!(read, expected, "{label}");
            key.delete(&name).expect("scratch value is removed");
        }

        let missing = format!("{prefix}_missing");
        assert_eq!(
            scheduler
                .read_scheme(&key, &missing)
                .expect("a missing value is not an error"),
            None
        );
    }
}
