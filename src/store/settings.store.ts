// Responsibility: preferences — startup/coordinate/lock-screen toggles, check interval, mirror template,
//       language. Inline fields carry their own saved snapshot.
//       Note: "auto follow system" does not live here — it belongs to the theme domain (see theme.store).

import { createStore, flush } from "solid-js";
import type {
  Config,
  PositionSource,
  PositionSourceManual,
  WallpaperMode,
} from "@/models/config";
import type { Socks5 } from "@/models/config";
import { isSocks5 } from "@/models/config";
import {
  applyTheme,
  moveDirectory,
  readConfigFile,
  writeConfigFile,
} from "@/ipc";
import { toast } from "@neut/ui/components/toast";
import { t } from "@/i18n";
import { logger } from "@/utils";
import { queueConfigWrite, waitForConfigWrites } from "./config-write-queue";
import { refresh as refreshEngine } from "./engine.store";
import { setMode } from "./mode.store";
import { registerStoppedSync } from "./settings-refresh";

const log = logger.child("settings");

type Status = "idle" | "loading" | "ready" | "error";

interface SettingsState {
  status: Status;
  error: string | null;
  saveError: string | null;
  config: Config | null;
  saved: Config | null;
  saving: boolean;
  /**
   * Whether a theme-directory move is in flight.
   *
   * Separate from `saving`: the move copies the whole theme tree, and a second one
   * started before it finishes copies from the same source again — the first removes
   * the source, the second fails after its copy is already in place, leaving a
   * duplicate tree and a rolled-back configuration.
   */
  movingDirectory: boolean;
}

const [settingsStore, setSettingsStore] = createStore<SettingsState>({
  status: "idle",
  error: null,
  saveError: null,
  config: null,
  saved: null,
  saving: false,
  movingDirectory: false,
});

/**
 * A deep copy of a configuration, for the "saved" snapshot.
 *
 * A shallow copy is not enough: `setStore` merges into the existing object rather
 * than replacing it, so any object still shared with the draft is updated in place
 * by the next edit. `load` used to store the very same object as both the draft and
 * the snapshot, which made `isConfigDirty` permanently false on a freshly opened
 * window — the header's Save and Discard buttons never enabled.
 */
const snapshot = (config: Config): Config =>
  JSON.parse(JSON.stringify(config)) as Config;

/**
 * Reads the configuration into the draft.
 *
 * Also the retry path behind the settings view's error panel: a failed read used
 * to leave the page looking like an empty but working form, with `config` staying
 * `null` forever and nothing to click to try again.
 */
const load = async () => {
  setSettingsStore((prev) => ({
    ...prev,
    status: "loading",
    error: null,
    saveError: null,
  }));

  try {
    const cfg = await readConfigFile();
    // The file is the truth for this window: a value remembered from a previous
    // configuration (a retry after an error, a reload) must not resurface.
    lastManual = null;
    lastAutomatic = null;
    rememberPositionSource(cfg.position_source);
    setSettingsStore((prev) => ({
      ...prev,
      config: cfg,
      saved: snapshot(cfg),
      status: "ready",
      error: null,
    }));
  } catch (e) {
    setSettingsStore((prev) => ({
      ...prev,
      status: "error",
      error: String(e),
    }));
  }
};

/**
 * Merges a partial config into the draft.
 *
 * Does nothing while the configuration is missing: the sections used to be
 * rendered before the load finished, and a click then turned `config` into `{}`
 * (the path-scoped setter stores whatever the updater returns), which made every
 * later `config.position_source.type` read throw. Callers only ever run from a
 * rendered setting, and those now wait for the load, so this is the second guard.
 */
const patch = (p: Partial<Config>) => {
  if (!settingsStore.config) return;

  setSettingsStore((state) => {
    if (state.config) state.config = { ...state.config, ...p };
  });
};

/**
 * Rounds a number field into the range the daemon accepts.
 *
 * The HTML `min`/`max` attributes only steer the spinner: a typed `1.5`, `0` or
 * `4000` reaches `onChange` unchanged, and the configuration is typed as an integer
 * (a fractional value fails serde in the backend). Doing the rounding here keeps the
 * user's text out of the configuration file instead of surfacing a deserialization
 * message.
 */
export const normalizeInteger = (
  value: number,
  min: number,
  max: number,
  fallback: number,
): number => {
  if (!Number.isFinite(value)) return fallback;

  return Math.min(max, Math.max(min, Math.round(value)));
};

/** The decimal form of the same guard, for coordinates. */
export const normalizeDecimal = (
  value: number,
  min: number,
  max: number,
  fallback: number,
): number => {
  if (!Number.isFinite(value)) return fallback;

  return Math.min(max, Math.max(min, value));
};

/// The refresh window a machine gets when it switches to automatic coordinates.
///
/// Two hours: a stationary machine wakes the location sensor 12 times a day instead of
/// 48, and a laptop that changed city is still corrected a few times a day.
const AUTOMATIC_CACHE_MINUTES = 120;

/**
 * The last seen value of each `position_source` variant.
 *
 * The field is a tagged union, so the configuration file can only ever hold one of
 * the two. Rebuilding the target variant from scratch therefore discarded the values
 * that were not in the file — the manual coordinates, or the chosen refresh window —
 * the moment the switch was flipped. The coordinates were then unrecoverable: switching
 * back seeded 0/0, and the next whole-draft save (a row's save button, Ctrl+S, any
 * toggle that calls `ok()`) committed them.
 */
let lastManual: PositionSourceManual | null = null;
let lastAutomatic: Extract<PositionSource, { type: "AUTOMATIC" }> | null = null;

const rememberPositionSource = (source: PositionSource) => {
  if (source.type === "MANUAL") {
    lastManual = { ...source };
  } else {
    lastAutomatic = { ...source };
  }
};

const setPositionType = (t: PositionSource["type"]) => {
  const config = settingsStore.config;
  if (!config) return;

  rememberPositionSource(config.position_source);

  const positionSource: PositionSource =
    t === "AUTOMATIC"
      ? {
          type: "AUTOMATIC",
          cache_minutes:
            lastAutomatic?.cache_minutes ?? AUTOMATIC_CACHE_MINUTES,
        }
      : {
          ...(lastManual ?? { latitude: 0, longitude: 0, altitude: 875 }),
          type: "MANUAL",
        };

  setSettingsStore((state) => {
    if (state.config) state.config.position_source = positionSource;
  });
};

/**
 * Updates the manual coordinates.
 *
 * Only meaningful in manual mode, and only the manual fields are ever patched
 * here, so the patch is applied to that variant explicitly: spreading the
 * `PositionSource` union would widen it into a shape neither variant accepts (and
 * would slip coordinates into the automatic variant).
 */
const patchPosition = (p: Partial<PositionSourceManual>) => {
  const current = settingsStore.config?.position_source;
  if (current?.type !== "MANUAL") return;

  setSettingsStore((state) => {
    if (state.config) state.config.position_source = { ...current, ...p };
  });
};

/** Updates the automatic variant's fields; same variant guard as `patchPosition`. */
const patchAutomatic = (
  p: Partial<Omit<Extract<PositionSource, { type: "AUTOMATIC" }>, "type">>,
) => {
  const current = settingsStore.config?.position_source;
  if (current?.type !== "AUTOMATIC") return;

  setSettingsStore((state) => {
    if (state.config) state.config.position_source = { ...current, ...p };
  });
};

/** The three shapes the single `cache_minutes` number can take. */
export type PositionCacheMode =
  "every-calculation" | "interval" | "startup-only";

/// Which of the three modes the configuration currently describes.
const positionCacheMode = (): PositionCacheMode => {
  const source = settingsStore.config?.position_source;
  if (source?.type !== "AUTOMATIC") return "interval";

  if (source.cache_minutes < 0) return "startup-only";
  if (source.cache_minutes === 0) return "every-calculation";

  return "interval";
};

/// Switches mode, keeping the minutes the user last chose for the timed one.
const setPositionCacheMode = (mode: PositionCacheMode) => {
  const source = settingsStore.config?.position_source;
  const minutes =
    source?.type === "AUTOMATIC" && source.cache_minutes > 0
      ? source.cache_minutes
      : AUTOMATIC_CACHE_MINUTES;

  patchAutomatic({
    cache_minutes:
      mode === "every-calculation" ? 0 : mode === "startup-only" ? -1 : minutes,
  });
};

/**
 * Enables or disables the daemon's system light/dark switching.
 *
 * The daemon reads the flag from the config and reloads when the file changes, so the
 * next cycle applies it. It is deliberately independent of this window's own appearance:
 * the appearance control owns that, and the window can only follow the system if the user
 * picks "System" there.
 */
const setAutoDetectColorScheme = (enabled: boolean) => {
  patch({ auto_detect_color_scheme: enabled });
};

export type NetworkType = "none" | "mirror" | "socks5";

const networkType = (): NetworkType => {
  const network = settingsStore.config?.network;
  if (network == null) return "none";

  return typeof network === "string" ? "mirror" : "socks5";
};

const setNetworkType = (t: NetworkType) => {
  if (!settingsStore.config) return;

  const network =
    t === "none"
      ? null
      : t === "mirror"
        ? ""
        : { host: "127.0.0.1", port: 1080 };
  setSettingsStore((state) => {
    if (state.config) state.config.network = network;
  });
};

const patchSocks5 = (p: Partial<Socks5>) => {
  if (!settingsStore.config) return;

  setSettingsStore((state) => {
    const config = state.config;
    if (config && isSocks5(config.network)) {
      config.network = { ...config.network, ...p };
    }
  });
};

/**
 * Builds the configuration a save writes: the whole draft for the page-level save, or
 * the saved snapshot with only the named fields taken from the draft for a row's own
 * save button. A row's switch must not commit half-finished edits elsewhere on the page.
 */
const snapshotForSave = (
  draft: Config,
  saved: Config | null,
  fields: readonly (keyof Config)[] | undefined,
): Config => {
  if (fields === undefined || !saved) return snapshot(draft);

  const committed = snapshot(saved);
  const next = snapshot(draft);
  for (const field of fields) {
    (committed as Record<string, unknown>)[field] = next[field];
  }
  return committed;
};

const saveNow = async (
  fields?: readonly (keyof Config)[],
): Promise<boolean> => {
  // Solid's client store applies a write when the reactive queue flushes (the next
  // microtask). A handler that patches a field and immediately calls save()/ok() in the
  // same tick (a Switch toggle, a section's save button, Ctrl+S after blur) would
  // otherwise snapshot the pre-patch draft and write the old value while reporting
  // success. Flush the queued write first so the snapshot is what the user see
  // changed. Do this before reading `saving` too: a queued flag has the same lag.
  flush();

  if (
    !settingsStore.config ||
    settingsStore.saving ||
    settingsStore.movingDirectory
  )
    return false;

  setSettingsStore((state) => {
    state.saving = true;
    state.saveError = null;
  });

  // Snapshot before awaiting: an edit made while the write is in flight is not in
  // the file that was sent, so it must stay dirty after the save completes.
  const toSave = snapshotForSave(
    settingsStore.config,
    settingsStore.saved,
    fields,
  );

  try {
    await writeConfigFile(toSave);
    setSettingsStore((state) => {
      state.saved = toSave;
      state.saving = false;
    });
    return true;
  } catch (e) {
    setSettingsStore((state) => {
      state.saving = false;
      state.saveError = String(e);
    });
    toast.error(t("common.operationFailed"), { description: String(e) });
    return false;
  }
};

/**
 * Saves the draft, or only the named fields of it when a row's save button names its
 * own. The queue is what keeps a save from overtaking an apply or a stop that was
 * already running, and from writing a snapshot older than the one the previous
 * operation committed.
 */
const save = (fields?: readonly (keyof Config)[]): Promise<boolean> =>
  queueConfigWrite(() => saveNow(fields));

/**
 * Write wallpaper_mode and apply it to the engine (write the config file + restart the daemon).
 * Both fixed and random mode "apply/save" go through here.
 */
const applyWallpaperModeNow = async (mode: WallpaperMode) => {
  const draft = settingsStore.config;
  const saved = settingsStore.saved;
  if (!draft || !saved) return;

  // Apply only the mode. The draft may carry edits the user has not saved yet, and
  // applying a theme from the stage must not write them to disk or mark them saved —
  // the old code applied `{ ...draft, wallpaper_mode }`, which committed them silently.
  const applied: Config = { ...saved, wallpaper_mode: mode };
  const previousMode = draft.wallpaper_mode;

  // The mode itself is optimistic: the toggle reflects it before the daemon answers.
  // Assign the union as a whole: a draft write to a nested property replaces the value
  // instead of merging it, so the other variant's fields (pool vs monitor map) do not
  // survive.
  setSettingsStore((state) => {
    if (state.config) state.config.wallpaper_mode = mode;
  });

  try {
    await applyTheme(applied);
    // Apply/stop starts or stops the daemon, so sync the engine state right away.
    void refreshEngine();
    setSettingsStore((state) => {
      state.saved = snapshot(applied);
      state.saveError = null;
    });
  } catch (e) {
    // The optimistic mode is only a preview of the request. If the daemon rejects it,
    // put the draft back so the UI does not keep a mode that was never applied.
    setSettingsStore((state) => {
      if (state.config) state.config.wallpaper_mode = previousMode;
    });
    setSettingsStore((state) => {
      state.saveError = String(e);
    });
    // Also surface it: the caller usually discards the rejection (`void apply…`).
    toast.error(t("common.operationFailed"), { description: String(e) });
    throw e;
  }
};

/**
 * Applies a wallpaper mode after every earlier configuration write.
 *
 * This is the same queue as `save`: a fixed apply and a random save, or a save and a
 * stop, can otherwise overlap. The slower request's failure rollback would restore a
 * mode the newer request already replaced, and a save could commit a snapshot taken
 * before the apply. Each call reads the draft and saved snapshot only when its turn
 * starts.
 */
const applyWallpaperMode = (mode: WallpaperMode): Promise<void> =>
  queueConfigWrite(() => applyWallpaperModeNow(mode));

const discard = () => {
  const saved = settingsStore.saved;
  if (!saved) return;

  // The remembered variants belong to the draft that was just thrown away; keeping
  // them would let a discarded coordinate reappear on the next source switch.
  lastManual = null;
  lastAutomatic = null;
  rememberPositionSource(saved.position_source);

  setSettingsStore((state) => {
    state.config = snapshot(saved);
    state.saveError = null;
  });
};

/**
 * Discards the draft once every configuration write already in flight has settled.
 *
 * A row save or a theme apply replaces `saved` when it completes; restoring the
 * snapshot before that would leave the page dirty with the old value after the write
 * landed. The leave dialog awaits this before closing the window or changing views.
 */
const discardAfterWrites = async () => {
  await waitForConfigWrites();
  discard();
};

/** Moves an already-resolved directory and persists the configuration. */
const moveThemesDirectoryNow = async (current: string, dir: string) => {
  try {
    await moveDirectory(current, dir);
  } catch (e) {
    // The move is what can fail here (a non-empty destination, a permission
    // problem). Without this the user's choice was discarded with only a log line,
    // while the row kept showing the old directory as if nothing had happened.
    log.error("Failed to move themes directory", e);
    toast.error(t("common.operationFailed"), { description: String(e) });
    return;
  }

  patch({ themes_directory: dir });

  // Persist only the directory, not the whole draft: picking a folder must not commit
  // a half-typed proxy host or a coordinate the user has not saved yet. The write goes
  // through the same queue as the other configuration writes, and reads the committed
  // snapshot only when its turn starts.
  let persisted = false;
  try {
    await queueConfigWrite(async () => {
      const saved = settingsStore.saved;
      if (!saved) throw new Error("configuration is not loaded");

      const applied: Config = { ...saved, themes_directory: dir };
      await writeConfigFile(applied);

      setSettingsStore((state) => {
        state.saved = snapshot(applied);
        state.saveError = null;
      });
    });
    persisted = true;
  } catch (e) {
    setSettingsStore((state) => {
      state.saveError = String(e);
    });
    log.error("Themes directory moved but the configuration was not saved", e);
    toast.error(t("common.operationFailed"), { description: String(e) });
  }

  // The directory is already at the new path, so leaving the old config behind would
  // make the next start look at an empty directory; move it back and keep the old value.
  if (!persisted) {
    patch({ themes_directory: current });

    try {
      await moveDirectory(dir, current);
    } catch (e) {
      log.error("Failed to move the themes directory back", e);
      toast.error(t("common.operationFailed"), { description: String(e) });
    }
  }
};

/**
 * Move the themes directory to `dir` (when it changed) and persist the config.
 *
 * One move at a time: the copy takes as long as the theme tree is large, and a second
 * move started meanwhile reads the same source (the patch happens only after the first
 * finishes). The first then removes that source, the second fails after its own copy is
 * already in place, and the window is left with a duplicate tree and a rollback that
 * cannot succeed.
 */
const changeThemesDirectory = async (dir: string) => {
  if (settingsStore.movingDirectory) return;

  const current = settingsStore.config?.themes_directory;
  if (!current || current === dir) return;

  setSettingsStore((state) => {
    state.movingDirectory = true;
  });
  try {
    await moveThemesDirectoryNow(current, dir);
  } finally {
    setSettingsStore((state) => {
      state.movingDirectory = false;
    });
  }
};

/** Derived dirty state: deep-compare the whole config. */
const isConfigDirty = (s: SettingsState): boolean =>
  !!s.config &&
  !!s.saved &&
  JSON.stringify(s.config) !== JSON.stringify(s.saved);

/**
 * The Ctrl+S save: flush what the current event queued, commit the focused field (its
 * blur fires a synchronous change that patches the draft), flush that patch too, and
 * only then ask whether the draft is dirty and save it.
 *
 * Without the flushes the shortcut read the pre-blur saving flag and dirty memo: it
 * either skipped the save or wrote the value from before the edit.
 */
const saveFromShortcut = (commitFocusedField: () => void) => {
  flush();
  if (settingsStore.saving || settingsStore.movingDirectory) return;
  commitFocusedField();
  flush();
  if (!isConfigDirty(settingsStore)) return;
  void save();
};

/**
 * Mirrors "stop engine" in the draft.
 *
 * The command writes a cleared `wallpaper_mode` to config.toml — that is what keeps
 * the window from starting the daemon again on the next open. Reloading the whole
 * file to see it also dropped every unsaved edit on the page without a word, so only
 * the mode is updated.
 */
const syncStoppedEngine = () => {
  const cleared = (): Config["wallpaper_mode"] => ({
    mode: "fixed",
    monitor_specific_wallpapers: {},
  });

  setSettingsStore((state) => {
    const mode = cleared();
    if (state.config) state.config.wallpaper_mode = mode;
    if (state.saved) state.saved.wallpaper_mode = mode;
  });

  // The engine now has no theme to apply, so the random stage must not keep showing
  // "today's theme" and the next Start must not look like it will re-apply one.
  setMode("fixed");
};

registerStoppedSync(syncStoppedEngine);

export {
  settingsStore,
  load,
  patch,
  setPositionType,
  patchPosition,
  patchAutomatic,
  positionCacheMode,
  setPositionCacheMode,
  setAutoDetectColorScheme,
  networkType,
  setNetworkType,
  patchSocks5,
  save,
  applyWallpaperMode,
  discard,
  discardAfterWrites,
  isConfigDirty,
  saveFromShortcut,
  changeThemesDirectory,
};
