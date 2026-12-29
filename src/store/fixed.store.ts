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

/**
 * Theme id → scope map. Empty ids name no theme and are dropped everywhere: the loader
 * accepts a hand-edited mapping containing one, and keeping it made a saved mapping look
 * configured while nothing could ever be applied.
 */
const toRecord = (themes: MonitorTheme[]): StrMap =>
  Object.fromEntries(
    themes
      .filter(({ themeId }) => themeId !== "")
      .map(({ monitorId, themeId }) => [monitorId, themeId]),
  );

/** Drop empty entries from the mode a resolve returned before writing it back. */
const normalizeMode = (mode: MonitorThemes["mode"]): MonitorThemes["mode"] => {
  if (mode.mode !== "fixed") return mode;
  if (typeof mode.monitor_specific_wallpapers === "string") return mode;

  const entries = Object.entries(mode.monitor_specific_wallpapers).filter(
    ([, themeId]) => themeId !== "",
  );
  if (entries.length === Object.keys(mode.monitor_specific_wallpapers).length) {
    return mode;
  }
  return {
    mode: "fixed",
    monitor_specific_wallpapers: Object.fromEntries(entries),
  };
};

/** Whether a fixed-mode mapping contains no theme at all. */
const mappingIsEmpty = (
  mode: Config["wallpaper_mode"] | undefined,
): boolean => {
  if (mode?.mode !== "fixed") return true;
  if (typeof mode.monitor_specific_wallpapers === "string") {
    return mode.monitor_specific_wallpapers.length === 0;
  }

  return Object.keys(mode.monitor_specific_wallpapers).length === 0;
};

/**
 * The live fixed configuration, i.e. what the daemon reads from config.toml.
 *
 * This deliberately uses the saved snapshot, not the settings draft: live state
 * must not change just because the user is editing a form or previewing another
 * theme. The applied result is the saved mapping and whether the engine runs.
 */
const liveFixedMode = (): Extract<
  Config["wallpaper_mode"],
  { mode: "fixed" }
> | null =>
  settingsStore.saved?.wallpaper_mode?.mode === "fixed"
    ? settingsStore.saved.wallpaper_mode
    : null;

const liveMappingIsEmpty = (): boolean => {
  const mode = liveFixedMode();
  return !mode || mappingIsEmpty(mode);
};

/**
 * Whether the saved fixed mapping has any theme the UI can actually apply.
 *
 * A mapping the loader accepts but that resolves to no theme — for example
 * `monitor_specific_wallpapers = ""` — is empty for every purpose here. Checking the
 * resolved themes rather than only the file shape keeps the draft baseline and the
 * "configured" answers in agreement with what the stage can apply.
 */
const hasLiveMapping = (): boolean =>
  liveFixedMode() !== null &&
  !liveMappingIsEmpty() &&
  Object.keys(fixedStore.configThemes).length > 0;

/** The config's effective themes. Random mode has no monitor mapping. */
const configuredThemes = (): StrMap =>
  hasLiveMapping() ? fixedStore.configThemes : {};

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
    // An empty fixed mapping has no shape to preserve: the resolver reports it as an
    // individual empty map. Treat the draft as an empty unified selection instead,
    // otherwise simply opening the picker after a stop looked like a pending change
    // (allUnified false vs no live baseline) and showed an apply bar for a theme the
    // user never picked.
    const hasThemes = Object.keys(resolved).length > 0;

    setFixedStore((state) => {
      state.allUnified = hasThemes ? unified : true;
      state.curMon = state.allUnified
        ? "all"
        : (catalogStore.monitors[0]?.device_path ?? "all");
      // The draft is the same shape it has always been seeded in: the unified
      // pseudo-monitor alone, or the entries the config actually stores.
      state.monitorThemes = hasThemes
        ? unified
          ? resolved.all !== undefined
            ? { all: resolved.all }
            : {}
          : Object.fromEntries(
              configured
                .filter((id) => resolved[id] !== undefined)
                .map((id) => [id, resolved[id]]),
            )
        : {};
      state.configThemes = resolved;
      state.configUnified = hasThemes ? unified : false;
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

/**
 * Whether this scope has a theme in the saved configuration, regardless of the
 * draft and of whether the engine is running.
 */
const isConfigured = (key: string): boolean => {
  if (!hasLiveMapping()) return false;

  const configured = fixedStore.configThemes[key];
  if (configured === undefined || configured === "") return false;
  // "all" is a pseudo-monitor: an individual map never stores it.
  if (!fixedStore.configUnified && key === "all") return false;

  return true;
};

/** Whether this scope is actually in effect right now: saved mapping and a running engine. */
const isApplied = (key: string): boolean =>
  engineStore.running && isConfigured(key);

/** The theme that is live for a scope, independent of the draft being edited. */
const liveThemeForMon = (key: string): string | undefined => {
  if (!isConfigured(key)) return undefined;
  return configuredThemes()[key];
};

/**
 * Applies or stops a scope and restarts the engine.
 *
 * `applied` asks Rust to remove the scope instead of writing it; `unified`
 * picks the unified or individual mapping shape. Callers pass these explicitly
 * so a preview, a draft or the live shape can never decide a stop by accident.
 */
const commitScope = async (
  key: string,
  theme: string,
  applied: boolean,
  unified: boolean,
) => {
  if (fixedStore.applying) return;
  const config = settingsStore.config;
  if (!config) return;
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
        unified,
        applied,
      });
    } catch (e) {
      log.error("Failed to resolve the monitor theme change", e);
      return;
    }

    const nextMode = normalizeMode(next.mode);
    try {
      await applyWallpaperMode(nextMode);
    } catch {
      // applyWallpaperMode has already reported the failure to the user; the callers are
      // fire-and-forget, so the rejection must not escape as an unhandled one.
      return;
    }

    // Only replace the committed mapping after the daemon accepted the change. If
    // the apply failed, the old mapping stays visible and the draft stays retryable.
    setFixedStore((state) => {
      state.configThemes = toRecord(next.themes);
      state.configUnified =
        next.unified && Object.keys(state.configThemes).length > 0;
    });
  } finally {
    setFixedStore((state) => {
      state.applying = false;
    });
  }
};

/**
 * Applies an explicit theme for this scope.
 *
 * Callers pass the theme they display. Without one, only the draft's explicit
 * selection or the saved mapping is used — never the catalog fallback the stage shows
 * as a preview. A view that says "no theme selected" must not apply another theme.
 */
const applyScope = async (key: string, theme?: string): Promise<void> => {
  const target =
    theme ?? fixedStore.monitorThemes[key] ?? configuredThemes()[key];
  if (!target) return;
  await commitScope(key, target, false, fixedStore.allUnified);
};

/** Stops the live mapping for this scope. */
const stopScope = async (key: string): Promise<void> => {
  const theme = liveThemeForMon(key) ?? themeForMon(key);
  if (!theme) return;
  // A monitor stop must never be interpreted as "stop every display", even if
  // the draft currently has the unified switch on.
  await commitScope(key, theme, true, key === "all");
};

/** Restores the fixed draft to the live baseline (or to an empty preview). */
const discardFixed = () => {
  const hasLive = hasLiveMapping();
  const baseline = hasLive ? fixedStore.configThemes : {};
  const baselineUnified = hasLive ? fixedStore.configUnified : true;

  setFixedStore((state) => {
    const sameShape = state.allUnified === baselineUnified;
    state.allUnified = baselineUnified;
    // Discard changes the draft, not which monitor is being edited. Only reset the
    // scope when the baseline's shape forces a different one.
    if (!sameShape) {
      state.curMon = baselineUnified
        ? "all"
        : (catalogStore.monitors[0]?.device_path ?? "all");
    }
    state.selIndex = null;
    state.monitorThemes = baselineUnified
      ? baseline.all !== undefined
        ? { all: baseline.all }
        : {}
      : Object.fromEntries(
          Object.entries(baseline).filter(([id]) => id !== "all"),
        );
  });
};

/**
 * Restores one scope's draft to the live baseline.
 *
 * The library bar applies only the scope it names, so its Discard must not throw away
 * pending picks for another monitor either. A shape change (unified ↔ per-monitor) is
 * global, so that case falls back to restoring the whole draft and its baseline shape.
 */
const discardScope = (key: string) => {
  const hasLive = hasLiveMapping();
  const baseline = hasLive ? fixedStore.configThemes : {};
  const baselineUnified = hasLive ? fixedStore.configUnified : true;

  if (fixedStore.allUnified !== baselineUnified) {
    discardFixed();
    return;
  }

  setFixedStore((state) => {
    if (baselineUnified) {
      // A unified baseline has no per-monitor entries. Keys left over from toggling the
      // shape off and back on are stale drafts, not pending picks; drop them with the
      // scope so they cannot resurface when unified is turned off again.
      for (const id of Object.keys(state.monitorThemes)) {
        if (id !== "all") delete state.monitorThemes[id];
      }
      if (baseline.all === undefined) delete state.monitorThemes.all;
      else state.monitorThemes.all = baseline.all;
    } else {
      // An individual baseline has no "all" entry; a stale one from a unified draft is
      // dropped, while other monitors' pending picks stay untouched.
      delete state.monitorThemes.all;
      if (key !== "all") {
        const base = baseline[key];
        if (base === undefined) delete state.monitorThemes[key];
        else state.monitorThemes[key] = base;
      }
    }
    state.selIndex = null;
  });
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

/** Whether the draft for a scope differs from the live configuration. */
const isDraftDirty = (key: string): boolean => {
  // Do not report a draft before the configuration loads; the shell renders before
  // get_config completes. A saved Random mode has no fixed baseline, but a fixed
  // draft made after switching the UI back must still surface its apply bar.
  if (!settingsStore.config) return false;
  const hasLive = hasLiveMapping();
  const baseline = hasLive ? fixedStore.configThemes : {};
  const baselineUnified = hasLive ? fixedStore.configUnified : true;
  const hasAnyDraft = Object.keys(fixedStore.monitorThemes).length > 0;
  if (!hasLive && !hasAnyDraft) return false;

  // Changing the shape (all ↔ individual) is itself a draft change, even when the
  // representative theme happens to be identical.
  if (fixedStore.allUnified !== baselineUnified) return true;

  const draft = fixedStore.monitorThemes[key] ?? baseline[key];
  return draft !== baseline[key];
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
  liveThemeForMon,
  isApplied,
  isConfiguredTheme,
  isDraftDirty,
  applyScope,
  stopScope,
  discardFixed,
  discardScope,
  toggleUnified,
  selectMon,
  selectWallpaper,
  setMonitorTheme,
  syncFromConfig,
};
