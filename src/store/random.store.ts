// Responsibility: random mode — candidate pool selection + saving to the config (write wallpaper_mode = Random and restart the engine).
import { createStore } from "solid-js";

import type { Config } from "@/models/config";
import { seedPool } from "@/models/pool";
import {
  clearRememberedPool,
  rememberedPool,
  rememberPool,
} from "./random-pool-memory";
import { applyWallpaperMode } from "./settings.store";

interface RandomState {
  selected: string[]; // current selection (= the candidate pool)
  saved: string[]; // config snapshot
  applied: boolean; // whether wallpaper_mode in the config is already Random
  saving: boolean;
  savedAt: number | null;
}

const [randomStore, setRandomStore] = createStore<RandomState>({
  selected: [],
  saved: [],
  applied: false,
  saving: false,
  savedAt: null,
});

/** Seed the candidate pool from the config (called once config + theme catalog are loaded). */
const syncFromConfig = (config: Config | null, availableIds: string[]) => {
  const mode = config?.wallpaper_mode;
  // The pool lives inside the random variant, so applying fixed mode writes it away.
  // A remembered pool is the copy that survives that switch: when the configuration is
  // fixed, seed from it instead of replacing a curated selection with every theme. A
  // random configuration with `pool: null` still means all installed themes.
  const configured = mode?.mode === "random" ? mode.pool : rememberedPool();

  if (mode?.mode === "random") {
    if (mode.pool && mode.pool.length > 0) {
      rememberPool(mode.pool);
    } else {
      // `pool: null` means every installed theme; a pool remembered from an older
      // configuration must not come back on the next fixed-mode load.
      clearRememberedPool();
    }
  }

  // Only themes whose frames are on disk can enter the pool; the library offers the
  // download for the rest (see `models/pool`).
  const selected = seedPool(configured ?? null, availableIds);
  setRandomStore((state) => {
    state.selected = selected;
    state.saved = [...selected];
    state.applied = mode?.mode === "random";
    state.saving = false;
    state.savedAt = null;
  });
};

const toggle = (id: string) =>
  setRandomStore((state) => {
    state.selected = state.selected.includes(id)
      ? state.selected.filter((x) => x !== id)
      : [...state.selected, id];
  });

/** Select all (set the pool to every given theme id). */
const selectAll = (ids: string[]) =>
  setRandomStore((state) => {
    state.selected = [...ids];
  });

/** Deselect all (empty the pool). */
const clearAll = () =>
  setRandomStore((state) => {
    state.selected = [];
  });

const save = async () => {
  if (randomStore.selected.length === 0 || randomStore.saving) return;
  setRandomStore((state) => {
    state.saving = true;
  });

  // Snapshot before awaiting. The save button is disabled while the request is in
  // flight, but the tiles in the library are not: a theme toggled during the round
  // trip is not in the pool that was written, and recording the store's contents on
  // return marked it saved anyway — the row lost its dirty state and the change was
  // never written.
  const payload = [...randomStore.selected];

  try {
    await applyWallpaperMode({
      mode: "random",
      pool: payload,
    });
    rememberPool(payload);

    setRandomStore((state) => {
      state.saved = payload;
      state.applied = true;
      state.saving = false;
      state.savedAt = Date.now();
    });
  } catch {
    // `applyWallpaperMode` already reports the failure to the user.
    setRandomStore((state) => {
      state.saving = false;
    });
  }
};

const discard = () => {
  const saved = [...randomStore.saved];
  setRandomStore((state) => {
    state.selected = saved;
  });
};

/** Align the "applied" flag with the last successfully saved configuration. */
const setApplied = (applied: boolean) =>
  setRandomStore((state) => {
    state.applied = applied;
  });

/** Derived: whether unsaved changes exist (random mode not applied, or the pool set changed). */
const isDirty = (s: RandomState): boolean => {
  if (!s.applied) return true;
  if (s.selected.length !== s.saved.length) return true;
  const saved = new Set(s.saved);
  return s.selected.some((id) => !saved.has(id));
};

export {
  randomStore,
  syncFromConfig,
  toggle,
  selectAll,
  clearAll,
  save,
  discard,
  setApplied,
  isDirty,
};
