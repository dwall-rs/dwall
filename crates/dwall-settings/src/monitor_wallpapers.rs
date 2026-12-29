//! The fixed wallpaper mode's monitor → theme mapping.
//!
//! The configuration stores that mapping in one of two shapes: a single theme for
//! every monitor, or a map with one entry per monitor. The renderer works with the
//! resolved form instead, and this module is the only place that knows both shapes
//! and the "all monitors" pseudo-scope.

use std::collections::HashMap;

use dwall::config::{MonitorSpecificWallpapers, WallpaperMode};
use serde::{Deserialize, Serialize};

/// The "all monitors" scope. It is a UI pseudo-monitor, never a device path, and it is
/// not stored as an individual entry.
pub const ALL_MONITORS: &str = "all";

/// One scope and the theme it uses.
#[cfg_attr(feature = "typegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "typegen", ts(export))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorTheme {
    /// A monitor's device path, or [`ALL_MONITORS`].
    pub monitor_id: String,
    pub theme_id: String,
}

/// A requested change to the resolved mapping.
#[cfg_attr(feature = "typegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "typegen", ts(export))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorThemeChange {
    /// The scope being applied or stopped.
    pub monitor_id: String,
    pub theme_id: String,
    /// Whether the change concerns the "all monitors" scope.
    pub unified: bool,
    /// Whether the scope is currently applied; an applied scope is stopped instead.
    pub applied: bool,
}

/// The resolved mapping, plus the mode a requested change produces.
#[cfg_attr(feature = "typegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "typegen", ts(export))]
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorThemes {
    /// Whether the mode stores one theme for every monitor.
    pub unified: bool,
    /// The effective theme per scope: [`ALL_MONITORS`] first, then the configured
    /// entries in their stored order. A monitor without an entry is absent.
    pub themes: Vec<MonitorTheme>,
    /// The scopes the configuration stores. [`ALL_MONITORS`] is absent from an
    /// individual map: there it is a representative, not a stored entry.
    pub configured: Vec<String>,
    /// The mode to write: the current one, or the one the requested change produces.
    pub mode: WallpaperMode,
}

/// Resolve the fixed-mode wallpapers, optionally applying a requested change.
pub fn resolve(
    mode: &WallpaperMode,
    monitors: &[String],
    change: Option<&MonitorThemeChange>,
) -> MonitorThemes {
    let mode = match change {
        Some(change) => apply_change(mode, monitors, change),
        None => mode.clone(),
    };
    let mode = normalize_mode(mode);

    let (unified, themes, configured) = match &mode {
        WallpaperMode::Fixed {
            monitor_specific_wallpapers,
        } => resolve_wallpapers(monitor_specific_wallpapers, monitors),
        // Random mode has no monitor mapping. A caller reaches that branch only while
        // reading a random configuration; a change above has already made it fixed.
        WallpaperMode::Random { .. } => (false, Vec::new(), Vec::new()),
    };

    MonitorThemes {
        unified,
        themes,
        configured,
        mode,
    }
}

/// Drops entries that name no theme from a fixed mapping.
///
/// A hand-edited configuration can contain an empty theme id. It can never be applied,
/// so the resolver treats it as absent in both the returned metadata and the mode a
/// change writes; the renderer then consumes the result without a second normalization
/// pass of its own.
fn normalize_mode(mode: WallpaperMode) -> WallpaperMode {
    match mode {
        WallpaperMode::Fixed {
            monitor_specific_wallpapers: MonitorSpecificWallpapers::Individual(entries),
        } => WallpaperMode::Fixed {
            monitor_specific_wallpapers: MonitorSpecificWallpapers::Individual(
                entries
                    .into_iter()
                    .filter(|(_, theme_id)| !theme_id.is_empty())
                    .collect(),
            ),
        },
        // An empty shared theme names no theme either; the empty individual map is the
        // canonical "nothing configured" shape the rest of the resolver already uses.
        WallpaperMode::Fixed {
            monitor_specific_wallpapers: MonitorSpecificWallpapers::All(theme_id),
        } if theme_id.is_empty() => WallpaperMode::Fixed {
            monitor_specific_wallpapers: MonitorSpecificWallpapers::Individual(HashMap::new()),
        },
        other => other,
    }
}

/// The effective scope → theme list for one shape of the configuration.
fn resolve_wallpapers(
    wallpapers: &MonitorSpecificWallpapers,
    monitors: &[String],
) -> (bool, Vec<MonitorTheme>, Vec<String>) {
    match wallpapers {
        MonitorSpecificWallpapers::All(theme_id) => {
            let mut themes = Vec::with_capacity(monitors.len() + 1);
            themes.push(MonitorTheme {
                monitor_id: ALL_MONITORS.to_string(),
                theme_id: theme_id.clone(),
            });
            themes.extend(monitors.iter().map(|monitor_id| MonitorTheme {
                monitor_id: monitor_id.clone(),
                theme_id: theme_id.clone(),
            }));

            let configured = std::iter::once(ALL_MONITORS.to_string())
                .chain(monitors.iter().cloned())
                .collect::<Vec<_>>();

            (true, themes, configured)
        }
        MonitorSpecificWallpapers::Individual(entries) => {
            // A hash map has no order of its own, so the order the stage sees is taken
            // from the monitors as they are reported: one with an entry comes first, in
            // display order. Anything left over — a monitor that is no longer attached,
            // or a headless run that reports none — follows sorted by id, so starting
            // twice on the same configuration resolves the same way both times.
            let mut ordered: Vec<(&str, &String)> = Vec::with_capacity(entries.len());

            if let Some(theme_id) = entries.get(ALL_MONITORS) {
                ordered.push((ALL_MONITORS, theme_id));
            }
            for monitor_id in monitors {
                if let Some(theme_id) = entries.get(monitor_id) {
                    ordered.push((monitor_id.as_str(), theme_id));
                }
            }

            let mut leftover: Vec<(&str, &String)> = entries
                .iter()
                .filter(|(monitor_id, _)| {
                    monitor_id.as_str() != ALL_MONITORS && !monitors.contains(monitor_id)
                })
                .map(|(monitor_id, theme_id)| (monitor_id.as_str(), theme_id))
                .collect();
            leftover.sort_by_key(|(monitor_id, _)| *monitor_id);
            ordered.extend(leftover);

            let mut themes = Vec::with_capacity(ordered.len() + 1);

            // An individual map has no single theme, so the "all monitors" scope shows
            // the first stored entry — the rule the stage has always used.
            if !entries.contains_key(ALL_MONITORS)
                && let Some((_, theme_id)) = ordered.first()
            {
                themes.push(MonitorTheme {
                    monitor_id: ALL_MONITORS.to_string(),
                    theme_id: (*theme_id).clone(),
                });
            }

            themes.extend(ordered.iter().map(|(monitor_id, theme_id)| MonitorTheme {
                monitor_id: (*monitor_id).to_string(),
                theme_id: (*theme_id).clone(),
            }));

            let configured = ordered
                .iter()
                .map(|(monitor_id, _)| (*monitor_id).to_string())
                .collect::<Vec<_>>();

            (false, themes, configured)
        }
    }
}

/// The mode a requested apply/stop writes.
fn apply_change(
    mode: &WallpaperMode,
    monitors: &[String],
    change: &MonitorThemeChange,
) -> WallpaperMode {
    if change.unified {
        // The unified scope is not one entry among others: applying it stores the
        // single-theme variant, and stopping it clears the mapping.
        let wallpapers = if change.applied {
            MonitorSpecificWallpapers::Individual(HashMap::new())
        } else {
            MonitorSpecificWallpapers::All(change.theme_id.clone())
        };

        return WallpaperMode::Fixed {
            monitor_specific_wallpapers: wallpapers,
        };
    }

    let mut entries = match mode {
        WallpaperMode::Fixed {
            monitor_specific_wallpapers: MonitorSpecificWallpapers::Individual(entries),
        } => entries.clone(),
        // Leaving the unified shape must not silently drop the theme every other
        // monitor was showing. Seed the individual map with the unified theme, then
        // apply the one requested change on top of it.
        WallpaperMode::Fixed {
            monitor_specific_wallpapers: MonitorSpecificWallpapers::All(theme_id),
        } => monitors
            .iter()
            .map(|monitor_id| (monitor_id.clone(), theme_id.clone()))
            .collect(),
        _ => HashMap::new(),
    };

    if change.applied {
        entries.remove(&change.monitor_id);
    } else {
        entries.insert(change.monitor_id.clone(), change.theme_id.clone());
    }

    WallpaperMode::Fixed {
        monitor_specific_wallpapers: MonitorSpecificWallpapers::Individual(entries),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitors(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_string()).collect()
    }

    fn individual(entries: &[(&str, &str)]) -> MonitorSpecificWallpapers {
        MonitorSpecificWallpapers::Individual(
            entries
                .iter()
                .map(|(monitor, theme)| ((*monitor).to_string(), (*theme).to_string()))
                .collect(),
        )
    }

    fn fixed(wallpapers: MonitorSpecificWallpapers) -> WallpaperMode {
        WallpaperMode::Fixed {
            monitor_specific_wallpapers: wallpapers,
        }
    }

    fn theme(monitor: &str, theme_id: &str) -> MonitorTheme {
        MonitorTheme {
            monitor_id: monitor.to_string(),
            theme_id: theme_id.to_string(),
        }
    }

    fn change(monitor: &str, theme_id: &str, unified: bool, applied: bool) -> MonitorThemeChange {
        MonitorThemeChange {
            monitor_id: monitor.to_string(),
            theme_id: theme_id.to_string(),
            unified,
            applied,
        }
    }

    #[test]
    fn all_expands_to_every_monitor_and_the_pseudo_scope() {
        let mode = fixed(MonitorSpecificWallpapers::All("Sunrise".to_string()));

        let resolved = resolve(&mode, &monitors(&["MONITOR#1", "MONITOR#2"]), None);

        assert!(resolved.unified);
        assert_eq!(
            resolved.themes,
            vec![
                theme(ALL_MONITORS, "Sunrise"),
                theme("MONITOR#1", "Sunrise"),
                theme("MONITOR#2", "Sunrise"),
            ]
        );
        assert_eq!(
            resolved.configured,
            vec![
                ALL_MONITORS.to_string(),
                "MONITOR#1".to_string(),
                "MONITOR#2".to_string(),
            ]
        );
    }

    #[test]
    fn leaving_unified_keeps_the_other_monitors() {
        let mode = fixed(MonitorSpecificWallpapers::All("Sunrise".to_string()));

        let resolved = resolve(
            &mode,
            &monitors(&["MONITOR#1", "MONITOR#2"]),
            Some(&change("MONITOR#1", "Sunrise", false, true)),
        );

        assert!(!resolved.unified);
        assert_eq!(resolved.configured, vec!["MONITOR#2".to_string()]);
        assert_eq!(
            resolved.themes,
            vec![
                theme(ALL_MONITORS, "Sunrise"),
                theme("MONITOR#2", "Sunrise")
            ],
            "the monitor that was stopped must not clear its sibling",
        );
    }

    #[test]
    fn applying_one_monitor_after_unified_keeps_the_rest() {
        let mode = fixed(MonitorSpecificWallpapers::All("Sunrise".to_string()));

        let resolved = resolve(
            &mode,
            &monitors(&["MONITOR#1", "MONITOR#2"]),
            Some(&change("MONITOR#1", "Catalina", false, false)),
        );

        assert!(!resolved.unified);
        assert_eq!(
            resolved.configured,
            vec!["MONITOR#1".to_string(), "MONITOR#2".to_string()]
        );
        assert_eq!(
            resolved.themes,
            vec![
                theme(ALL_MONITORS, "Catalina"),
                theme("MONITOR#1", "Catalina"),
                theme("MONITOR#2", "Sunrise"),
            ],
        );
    }

    #[test]
    fn a_monitor_without_an_entry_is_absent() {
        let mode = fixed(individual(&[("MONITOR#1", "Catalina")]));

        let resolved = resolve(&mode, &monitors(&["MONITOR#1", "MONITOR#2"]), None);

        assert!(!resolved.unified);
        assert_eq!(
            resolved.themes,
            vec![
                theme(ALL_MONITORS, "Catalina"),
                theme("MONITOR#1", "Catalina"),
            ],
            "the unconfigured monitor must not gain a theme"
        );
        assert_eq!(resolved.configured, vec!["MONITOR#1".to_string()]);
    }

    #[test]
    fn an_empty_individual_map_resolves_to_nothing() {
        let mode = fixed(individual(&[]));

        let resolved = resolve(&mode, &monitors(&["MONITOR#1"]), None);

        assert!(!resolved.unified);
        assert!(resolved.themes.is_empty());
        assert!(resolved.configured.is_empty());
    }

    #[test]
    fn an_empty_individual_entry_is_dropped_from_the_mapping() {
        let resolved = resolve(
            &fixed(individual(&[("MONITOR#1", ""), ("MONITOR#2", "Sunrise")])),
            &monitors(&["MONITOR#1", "MONITOR#2"]),
            None,
        );

        assert_eq!(
            resolved.mode,
            fixed(individual(&[("MONITOR#2", "Sunrise")]))
        );
        assert!(!resolved.unified);
        assert_eq!(
            resolved.themes,
            vec![
                theme(ALL_MONITORS, "Sunrise"),
                theme("MONITOR#2", "Sunrise"),
            ]
        );
        assert_eq!(resolved.configured, vec!["MONITOR#2".to_string()]);
    }

    #[test]
    fn an_empty_unified_theme_normalizes_to_an_empty_individual_mapping() {
        let resolved = resolve(
            &fixed(MonitorSpecificWallpapers::All(String::new())),
            &monitors(&["MONITOR#1"]),
            None,
        );

        assert_eq!(resolved.mode, fixed(individual(&[])));
        assert!(!resolved.unified);
        assert!(resolved.themes.is_empty());
        assert!(resolved.configured.is_empty());
    }

    #[test]
    fn stopping_a_monitor_drops_empty_siblings_from_the_written_mode() {
        let resolved = resolve(
            &fixed(individual(&[("MONITOR#1", ""), ("MONITOR#2", "Sunrise")])),
            &monitors(&["MONITOR#1", "MONITOR#2"]),
            Some(&change("MONITOR#2", "Sunrise", false, true)),
        );

        assert_eq!(resolved.mode, fixed(individual(&[])));
        assert!(resolved.themes.is_empty());
        assert!(resolved.configured.is_empty());
    }

    #[test]
    fn the_all_scope_representative_is_the_first_reported_monitor_with_an_entry() {
        // Stored in the opposite order to the monitors, and in an order a hash map
        // would not preserve: the representative follows the display order, not the
        // map, so it cannot change between two starts of the same configuration.
        let resolved = resolve(
            &fixed(individual(&[
                ("MONITOR#2", "Big Sur"),
                ("MONITOR#1", "Catalina"),
            ])),
            &monitors(&["MONITOR#1", "MONITOR#2"]),
            None,
        );

        assert_eq!(
            resolved.themes.first(),
            Some(&theme(ALL_MONITORS, "Catalina"))
        );
    }

    #[test]
    fn stored_entries_follow_the_reported_monitor_order() {
        let resolved = resolve(
            &fixed(individual(&[
                ("MONITOR#3", "Mojave"),
                ("MONITOR#1", "Catalina"),
                ("MONITOR#2", "Big Sur"),
            ])),
            &monitors(&["MONITOR#1", "MONITOR#2", "MONITOR#3"]),
            None,
        );

        assert_eq!(
            &resolved.themes[1..],
            &[
                theme("MONITOR#1", "Catalina"),
                theme("MONITOR#2", "Big Sur"),
                theme("MONITOR#3", "Mojave"),
            ]
        );
        assert_eq!(
            resolved.configured,
            vec!["MONITOR#1", "MONITOR#2", "MONITOR#3"]
        );
    }

    #[test]
    fn an_entry_for_a_monitor_that_is_not_reported_comes_last_in_id_order() {
        let resolved = resolve(
            &fixed(individual(&[
                ("ZZZ#detached", "Mojave"),
                ("MONITOR#1", "Catalina"),
                ("AAA#detached", "Big Sur"),
            ])),
            &monitors(&["MONITOR#1"]),
            None,
        );

        assert_eq!(
            &resolved.themes[1..],
            &[
                theme("MONITOR#1", "Catalina"),
                theme("AAA#detached", "Big Sur"),
                theme("ZZZ#detached", "Mojave"),
            ]
        );
    }

    #[test]
    fn applying_to_all_monitors_stores_the_shared_theme() {
        let resolved = resolve(
            &fixed(individual(&[("MONITOR#1", "Catalina")])),
            &monitors(&["MONITOR#1", "MONITOR#2"]),
            Some(&change(ALL_MONITORS, "Sunrise", true, false)),
        );

        assert_eq!(
            resolved.mode,
            fixed(MonitorSpecificWallpapers::All("Sunrise".to_string()))
        );
        assert!(resolved.unified);
        assert_eq!(
            resolved.themes,
            vec![
                theme(ALL_MONITORS, "Sunrise"),
                theme("MONITOR#1", "Sunrise"),
                theme("MONITOR#2", "Sunrise"),
            ]
        );
    }

    #[test]
    fn stopping_all_monitors_clears_the_mapping() {
        let resolved = resolve(
            &fixed(MonitorSpecificWallpapers::All("Sunrise".to_string())),
            &monitors(&["MONITOR#1"]),
            Some(&change(ALL_MONITORS, "Sunrise", true, true)),
        );

        assert_eq!(resolved.mode, fixed(individual(&[])));
        assert!(!resolved.unified);
        assert!(resolved.themes.is_empty());
    }

    #[test]
    fn applying_a_monitor_adds_only_its_entry() {
        let resolved = resolve(
            &fixed(individual(&[("MONITOR#1", "Catalina")])),
            &monitors(&["MONITOR#1", "MONITOR#2"]),
            Some(&change("MONITOR#2", "Big Sur", false, false)),
        );

        assert_eq!(
            resolved.mode,
            fixed(individual(&[
                ("MONITOR#1", "Catalina"),
                ("MONITOR#2", "Big Sur"),
            ]))
        );
        assert_eq!(
            resolved.themes,
            vec![
                theme(ALL_MONITORS, "Catalina"),
                theme("MONITOR#1", "Catalina"),
                theme("MONITOR#2", "Big Sur"),
            ]
        );
    }

    #[test]
    fn stopping_a_monitor_removes_only_its_entry() {
        let resolved = resolve(
            &fixed(individual(&[
                ("MONITOR#1", "Catalina"),
                ("MONITOR#2", "Big Sur"),
            ])),
            &monitors(&["MONITOR#1", "MONITOR#2"]),
            Some(&change("MONITOR#2", "Big Sur", false, true)),
        );

        assert_eq!(
            resolved.mode,
            fixed(individual(&[("MONITOR#1", "Catalina")]))
        );
        assert_eq!(
            resolved.themes,
            vec![
                theme(ALL_MONITORS, "Catalina"),
                theme("MONITOR#1", "Catalina"),
            ]
        );
    }

    #[test]
    fn a_change_from_random_mode_starts_a_fixed_mapping() {
        let resolved = resolve(
            &WallpaperMode::Random {
                pool: Some(vec!["Sunrise".to_string()]),
            },
            &monitors(&["MONITOR#1"]),
            Some(&change(ALL_MONITORS, "Sunrise", true, false)),
        );

        assert_eq!(
            resolved.mode,
            fixed(MonitorSpecificWallpapers::All("Sunrise".to_string()))
        );
        assert!(resolved.unified);
    }

    #[test]
    fn the_all_scope_uses_the_single_theme_when_the_monitor_list_is_empty() {
        let resolved = resolve(
            &fixed(MonitorSpecificWallpapers::All("Sunrise".to_string())),
            &[],
            None,
        );

        assert_eq!(resolved.themes, vec![theme(ALL_MONITORS, "Sunrise")]);
        assert_eq!(resolved.configured, vec![ALL_MONITORS.to_string()]);
    }

    #[test]
    fn reading_a_random_mode_has_no_monitor_mapping() {
        let mode = WallpaperMode::Random { pool: None };

        let resolved = resolve(&mode, &monitors(&["MONITOR#1"]), None);

        assert!(!resolved.unified);
        assert!(resolved.themes.is_empty());
        assert!(resolved.configured.is_empty());
        assert_eq!(resolved.mode, mode);
    }
}
