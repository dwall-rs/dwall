//! Auto-start commands.
//!
//! The registry/Startup-folder rules live in `crate::autostart`; this module only
//! exposes them to the window.

use crate::autostart::AutoStartProvider;
use crate::error::DwallSettingsResult;

#[tauri::command]
pub fn check_auto_start() -> DwallSettingsResult<bool> {
    AutoStartProvider::is_enabled()
}

#[tauri::command]
pub fn disable_auto_start() -> DwallSettingsResult<()> {
    AutoStartProvider::disable()
}

#[tauri::command]
pub fn enable_auto_start() -> DwallSettingsResult<()> {
    AutoStartProvider::enable()
}
