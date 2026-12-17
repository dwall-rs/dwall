//! Windows implementation of [`ColorSchemeProvider`].

use windows::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, LPARAM, WPARAM},
    System::Registry::{KEY_QUERY_VALUE, KEY_SET_VALUE, REG_DWORD},
    UI::WindowsAndMessaging::{HWND_BROADCAST, SendNotifyMessageW, WM_SETTINGCHANGE},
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
    /// Reads one of the two `*UseLightTheme` values.
    fn read_scheme(
        &self,
        registry_key: &RegistryKey,
        value_name: &str,
    ) -> Result<ColorScheme, RegistryError> {
        let mut data: u32 = 0;
        let mut data_size = std::mem::size_of_val(&data) as u32;
        let mut data_type = REG_DWORD;

        registry_key.query(
            value_name,
            Some(std::ptr::addr_of_mut!(data_type)),
            Some(std::ptr::addr_of_mut!(data) as *mut u8),
            Some(&mut data_size),
        )?;

        debug!(value = data, value_name = value_name, "Read theme value");

        Ok(if data == 1 {
            ColorScheme::Light
        } else {
            ColorScheme::Dark
        })
    }

    /// Both values the daemon writes: apps and the system/taskbar.
    ///
    /// A missing system value is treated as equal to the apps value; the write path
    /// then repairs it instead of failing the whole cycle over one absent value.
    fn current_schemes(&self) -> DwallResult<(ColorScheme, ColorScheme)> {
        let registry_key = RegistryKey::open(Self::PERSONALIZE_KEY_PATH, KEY_QUERY_VALUE)?;
        // An absent value is a state the write path can repair — a profile that never
        // opened Personalization, a policy-managed image — and it used to fail every
        // cycle, so the write that would have repaired it never ran. Any other failure
        // is a failed observation: reporting that as Dark would look like a manual
        // switch to `someone_else_changed` and start a pause on nothing.
        let apps = match self.read_scheme(&registry_key, Self::APPS_THEME_VALUE) {
            Ok(scheme) => scheme,
            Err(RegistryError::Query(ERROR_FILE_NOT_FOUND)) => {
                warn!("The apps theme value is absent; assuming dark until it is written");
                ColorScheme::Dark
            }
            Err(e) => return Err(e.into()),
        };
        let system = self
            .read_scheme(&registry_key, Self::SYSTEM_THEME_VALUE)
            .unwrap_or_else(|e| {
                warn!(error = ?e, "Could not read the system theme value; assuming it matches apps");
                apps
            });

        Ok((apps, system))
    }
}

impl ColorSchemeProvider for ColorSchemeScheduler {
    /// Retrieve the current app color scheme from registry.
    fn get_current_scheme(&self) -> DwallResult<ColorScheme> {
        debug!("Retrieving current system color scheme");
        Ok(self.current_schemes()?.0)
    }

    fn set_color_scheme(&self, scheme: ColorScheme) -> DwallResult<()> {
        let (apps, system) = self.current_schemes()?;
        if apps == scheme && system == scheme {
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

    // `SendNotifyMessageW` returns as soon as it has posted the message to the other
    // threads, and the broadcast reaches every top-level window; the `lParam` therefore
    // has to outlive the call. A stack `Vec<u16>` did not: receivers read the string
    // after it had been freed. The macro yields a static, NUL-terminated literal, which
    // is what the canonical examples pass.
    let theme_changed = w!("ImmersiveColorSet");

    unsafe {
        SendNotifyMessageW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(theme_changed.as_ptr() as isize),
        )?;
    }

    debug!("Notified system about theme change");

    Ok(())
}
