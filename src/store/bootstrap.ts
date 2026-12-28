// Responsibility: the load of settings + catalog and the derivation of the editing
// stores from them, in one place that a retry can call again.
//
// The shell used to do this inline once. Both loads swallow their own errors, so when
// the catalog read failed the random pool was seeded from an empty available set and
// marked saved; the retry in the library only reloaded the catalog and never re-ran
// the derivation. The pool then showed zero members with no unsaved state, and saving
// it would overwrite the configured pool.

import { load as loadCatalog, catalogStore } from "./catalog.store";
import { availableThemeIds } from "./catalog.selectors";
import { syncFromConfig as syncFixed } from "./fixed.store";
import { setMode } from "./mode.store";
import { syncFromConfig as syncRandom } from "./random.store";
import { load as loadSettings, settingsStore } from "./settings.store";

/**
 * Re-derives the editing stores from the configuration that is loaded now.
 *
 * Runs after every successful settings or catalog load: the fixed mapping needs the
 * monitor list, and the random pool needs the themes that are actually on disk.
 */
export const syncDerivedState = async (): Promise<void> => {
  const config = settingsStore.config;

  await syncFixed(config);
  syncRandom(config, availableThemeIds());

  if (config?.wallpaper_mode?.mode === "random") setMode("random");
};

/**
 * Whether a load has published its final state. Both loaders settle to `ready` or
 * `error`, never back to `loading`, so this is the store-level completion signal.
 */
const loadsSettled = (): boolean =>
  (settingsStore.status === "ready" || settingsStore.status === "error") &&
  (catalogStore.status === "ready" || catalogStore.status === "error");

/**
 * Wait until both loads' store writes are visible to readers.
 *
 * Solid 2's client store applies a write on a later reactive flush than the loader's
 * promise resolution. Deriving immediately after `await Promise.all(...)` read the
 * pre-load state instead: a configured random pool was seeded as 0 / N and the
 * editing mode could stay on fixed. Waiting for the stores to leave `loading` is the
 * signal that the final state is actually readable; the timeout only keeps a broken
 * loader from hanging the window forever (the caller still derives from whatever the
 * stores hold).
 */
const waitForStores = async (): Promise<void> => {
  const deadline = Date.now() + 2_000;
  while (!loadsSettled() && Date.now() < deadline) {
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
};

/** First load of the window: settings and catalog, then the editing state. */
export const bootstrap = async (): Promise<void> => {
  await Promise.all([loadSettings(), loadCatalog()]);
  await waitForStores();
  await syncDerivedState();
};

/** Retry from the settings error panel, re-deriving only when the read succeeded. */
export const reloadSettings = async (): Promise<void> => {
  await loadSettings();
  await waitForStores();

  if (settingsStore.status === "ready") {
    await syncDerivedState();
  }
};

/** Retry from the library error panel, re-deriving only when the read succeeded. */
export const reloadCatalog = async (): Promise<void> => {
  await loadCatalog();
  await waitForStores();

  if (catalogStore.status === "ready") {
    await syncDerivedState();
  }
};
