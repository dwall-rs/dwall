// Responsibility: fixed mode — unified/per-monitor exclusivity, current monitor, per-monitor theme drafts,
//               per-entry "apply/stop". Config is the source of truth: apply = write the draft into config.wallpaper_mode and restart the engine.
import { createStore } from "solid-js";

import { resolveMonitorThemes } from "@/ipc";
import type { MonitorTheme, MonitorThemes } from "@/ipc";
import type { Config } from "@/models/config";
import { logger } from "@/utils";
import { catalogStore } from "./catalog.store";
import { availableThemeIds, availableThemes } from "./catalog.selectors";
import { engineStore } from "./engine.store";
import { registerStoppedSync } from "./settings-refresh";
import { applyWallpaperMode, settingsStore } from "./settings.store";

const log = logger.child("fixed");

type StrMap = Record<string, string>;

interface FixedState {
  allUnified: boolean; // unify all monitors (structurally mutually exclusive with per-monitor settings)
  curMon: string; // id of the monitor being edited
  selIndex: number | null; // null = preview the currently matching entry
  monitorThemes: StrMap; // draft: monId -> themeId ("all" means unified)
  configThemes: StrMap; // effective themes of the config, "all" expanded
  configUnified: boolean; // whether the config stores one theme for every monitor
  applying: boolean; // a resolve/apply round trip is in flight
}

const [fixedStore, setFixedStore] = createStore<FixedState>({
  allUnified: true,
  curMon: "all",
  selIndex: null,
  monitorThemes: {},
  configThemes: {},
  configUnified: false,
  applying: false,
});

/** The current scope key. */
const scopeKey = (): string =>
  fixedStore.allUnified ? "all" : fixedStore.curMon;

/** Device paths of the monitors Rust reported, in its order. */
const monitorIds = (): string[] =>
  catalogStore.monitors.map((m) => m.device_path);

const toRecord = (themes: MonitorTheme[]): StrMap =>
  Object.fromEntries(
    themes.map(({ monitorId, themeId }) => [monitorId, themeId]),
  );

/**
 * The config's effective themes; random mode has no monitor mapping.
 *
 * "Stop engine" writes an empty fixed mapping to the file, but the resolved mapping
 * this store keeps from the last apply is still in memory. Reading it then made the
 * window claim a theme was "ready" that the configuration no longer contains, so a
 * mapping the config has cleared reads as empty here too.
 */
const configMappingIsEmpty = (): boolean => {
  const map = settingsStore.config?.wallpaper_mode;
  if (map?.mode !== "fixed") return true;
  if (typeof map.monitor_specific_wallpapers === "string") {
    return map.monitor_specific_wallpapers.length === 0;
  }

  return Object.keys(map.monitor_specific_wallpapers).length === 0;
};

const configuredThemes = (): StrMap =>
  settingsStore.config?.wallpaper_mode?.mode === "fixed" &&
  !configMappingIsEmpty()
    ? fixedStore.configThemes
    : {};

/** Seed the draft from the config (called once config and monitors are loaded). */
const syncFromConfig = async (config: Config | null) => {
  const mode = config?.wallpaper_mode;
  if (mode?.mode !== "fixed") return;

  try {
    const { unified, themes, configured } = await resolveMonitorThemes(
      mode,
      monitorIds(),
    );
    const resolved = toRecord(themes);

    setFixedStore((state) => {
      state.allUnified = unified;
      state.curMon = unified
        ? "all"
        : (catalogStore.monitors[0]?.device_path ?? "all");
      // The draft is the same shape it has always been seeded in: the unified
      // pseudo-monitor alone, or the entries the config actually stores.
      state.monitorThemes = unified
        ? { all: resolved.all }
        : Object.fromEntries(configured.map((id) => [id, resolved[id]]));
      state.configThemes = resolved;
      state.configUnified = unified;
    });
  } catch (e) {
    log.error("Failed to resolve the monitor themes", e);
  }
};

/** Theme in effect for a monitor (draft → config → first installed catalog entry). */
const themeForMon = (monId: string): string | undefined =>
  fixedStore.monitorThemes[monId] ??
  configuredThemes()[monId] ??
  availableThemes()[0]?.id;

/** Whether this scope has been written into the config (regardless of whether the engine is running). */
const isConfigured = (key: string): boolean => {
  if (settingsStore.config?.wallpaper_mode?.mode !== "fixed") return false;
  // The configuration may have been cleared by a stop without this store being
  // notified; the resolved mapping is stale in that case, not evidence of a theme.
  if (configMappingIsEmpty()) return false;

  const configured = fixedStore.configThemes[key];
  if (configured === undefined) return false;
  // "all" is a pseudo-monitor: an individual map never stores it.
  if (!fixedStore.configUnified && key === "all") return false;

  return (fixedStore.monitorThemes[key] ?? configured) === configured;
};

/** Whether this scope is actually in effect right now: written into the config and the engine is running. */
const isApplied = (key: string): boolean =>
  engineStore.running && isConfigured(key);

/** Apply/stop that scope (write the config and restart the engine). */
const toggleApply = async (key: string) => {
  if (fixedStore.applying) return;
  const config = settingsStore.config;
  if (!config) return;
  // The same resolution the stage displays. It falls back to the first installed
  // catalog entry when this scope has neither a draft nor a configured theme, so the stage
  // was showing (and offering to apply) a theme that this function could not find:
  // the click did nothing at all. Applying acts on what the stage shows.
  const theme = themeForMon(key);
  if (!theme) return;

  const applied = isApplied(key);
  // A theme whose frames are missing can still be stopped, but it must not be applied.
  if (!applied && !availableThemeIds().includes(theme)) return;

  setFixedStore((state) => {
    state.applying = true;
  });

  let next: MonitorThemes;
  try {
    try {
      next = await resolveMonitorThemes(config.wallpaper_mode, monitorIds(), {
        monitorId: key,
        themeId: theme,
        unified: fixedStore.allUnified,
        applied,
      });
    } catch (e) {
      log.error("Failed to resolve the monitor theme change", e);
      return;
    }

    try {
      await applyWallpaperMode(next.mode);
    } catch {
      // applyWallpaperMode has already reported the failure to the user; the callers are
      // fire-and-forget, so the rejection must not escape as an unhandled one.
      return;
    }

    // Only replace the committed mapping after the daemon accepted the change. If
    // the apply failed, the old mapping stays visible and the draft stays retryable.
    setFixedStore((state) => {
      state.configThemes = toRecord(next.themes);
      state.configUnified = next.unified;
    });
  } finally {
    setFixedStore((state) => {
      state.applying = false;
    });
  }
};

const toggleUnified = () => {
  setFixedStore((state) => {
    const unified = !state.allUnified;
    state.allUnified = unified;
    // When unified is turned off, select the first monitor so the scope does not stay on the pseudo-monitor "all".
    state.curMon = unified
      ? "all"
      : (catalogStore.monitors[0]?.device_path ?? "all");
    state.selIndex = null;
  });
};

const selectMon = (id: string) => {
  setFixedStore((state) => {
    state.curMon = id;
    state.selIndex = null;
  });
};

const selectWallpaper = (selIndex: number | null) => {
  setFixedStore((state) => {
    state.selIndex = selIndex;
  });
};

const setMonitorTheme = (monId: string, themeId: string) => {
  setFixedStore((state) => {
    state.monitorThemes[monId] = themeId;
  });
  selectWallpaper(null);
};

/** Whether the scope has a theme written into the applied configuration. */
const isConfiguredTheme = (key: string): boolean => isConfigured(key);

/** Whether the draft theme for a scope is what the configuration stores. */
const isDraftDirty = (key: string): boolean => {
  // Do not report a draft before the configuration loads; the shell renders before
  // get_config completes. A saved Random mode has no fixed baseline, but a fixed
  // draft made after switching the UI back must still surface its apply bar.
  if (!settingsStore.config) return false;
  if (
    Object.keys(fixedStore.configThemes).length === 0 &&
    fixedStore.monitorThemes[key] === undefined
  ) {
    return false;
  }

  // Changing the shape (all ↔ individual) is itself a draft change, even when the
  // representative theme happens to be identical.
  if (fixedStore.allUnified !== fixedStore.configUnified) return true;

  const draft = fixedStore.monitorThemes[key] ?? fixedStore.configThemes[key];
  return draft !== fixedStore.configThemes[key];
};

// A stopped engine has no configured theme left: clear the resolved mapping and the
// draft so the stage, the library and Displays do not present the cleared theme as
// configured. The settings store clears the file's mode in the same notification.
registerStoppedSync(() => {
  setFixedStore((state) => {
    state.allUnified = true;
    state.curMon = "all";
    state.selIndex = null;
    state.monitorThemes = {};
    state.configThemes = {};
    state.configUnified = false;
    state.applying = false;
  });
});

export {
  fixedStore,
  scopeKey,
  themeForMon,
  isApplied,
  isConfiguredTheme,
  isDraftDirty,
  toggleApply,
  toggleUnified,
  selectMon,
  selectWallpaper,
  setMonitorTheme,
  syncFromConfig,
};
