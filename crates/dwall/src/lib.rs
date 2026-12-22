pub mod color_scheme;
pub mod color_scheme_pause;
pub mod config;
mod config_watcher;
pub mod daemon;
pub mod error;
pub mod lazy;
pub mod monitor;
pub mod platform;
pub mod random_state;
pub mod solar;
pub mod theme;
pub mod theme_manifest;
pub mod utils;
pub mod wallpaper;

mod schedule;
mod theme_engine;

#[macro_use]
extern crate logging;

// Re-export core functionality
pub use config::Config;
pub use daemon::DaemonApplication;
pub use error::DwallResult;
pub use lazy::{DWALL_CACHE_DIR, DWALL_CONFIG_DIR, DWALL_LOG_DIR};

// Re-export domain types
pub use color_scheme::{ColorScheme, ColorSchemeProvider, DaylightState, ThresholdConfig};
pub use monitor::MonitorProvider;
pub use solar::{
    CoordinateError, GeographicPositionProvider, Position, PositionCache, PositionProvider,
    SolarAngle, SolarPosition,
};
pub use theme::{ThemeError, ThemeValidator};
pub use utils::SharedCache;
pub use wallpaper::{WallpaperProvider, WallpaperSelector};

// Re-export platform types
#[cfg(windows)]
pub use platform::{
    DaemonInstance, DisplayMonitor, DisplayMonitorProvider, Positioner, RegistryError, RegistryKey,
    acquire_daemon_instance, daemon_is_running, executable_opens_console, install_autostart,
    is_autostart_installed, registered_autostart_command, uninstall_autostart,
};

// Backwards compatibility aliases
pub use solar::Position as GeographicPosition;
