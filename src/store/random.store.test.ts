import { flush } from "solid-js";
import { beforeEach, describe, expect, test, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  applyWallpaperMode: vi.fn(),
}));

vi.mock("./settings.store", () => ({
  applyWallpaperMode: mocks.applyWallpaperMode,
}));

const storage = new Map<string, string>();

vi.stubGlobal("localStorage", {
  getItem: (key: string) => storage.get(key) ?? null,
  setItem: (key: string, value: string) => {
    storage.set(key, value);
  },
  removeItem: (key: string) => {
    storage.delete(key);
  },
  clear: () => storage.clear(),
});

import { rememberPool } from "./random-pool-memory";

/** A fresh store holding `pool`, as a window that just loaded a random configuration. */
async function storeWithPool(pool: string[]) {
  vi.resetModules();
  const store = await import("./random.store");
  store.syncFromConfig(
    { wallpaper_mode: { mode: "random", pool } } as never,
    pool,
  );
  flush();
  return store;
}

beforeEach(() => {
  vi.clearAllMocks();
  storage.clear();
});

describe("random store: saving the pool", () => {
  /// The library stays clickable while the daemon restarts, so the store can change
  /// between the request and its answer. What was written is what the request carried,
  /// not what the store happens to hold when it returns.
  test("a pool change made while saving stays dirty", async () => {
    let release!: () => void;
    mocks.applyWallpaperMode.mockImplementation(
      () =>
        new Promise<void>((resolve) => {
          release = resolve;
        }),
    );

    const store = await storeWithPool(["Alpha", "Beta", "Gamma"]);
    store.toggle("Gamma");
    flush();
    expect(store.isDirty(store.randomStore)).toBe(true);

    const saving = store.save();
    // Sent: Alpha, Beta. The user keeps working while the daemon restarts.
    store.toggle("Beta");
    flush();

    release();
    await saving;
    flush();

    expect(store.randomStore.saved).toEqual(["Alpha", "Beta"]);
    expect(store.randomStore.selected).toEqual(["Alpha"]);
    expect(
      store.isDirty(store.randomStore),
      "the change made during the save was never written",
    ).toBe(true);
  });

  test("a save that succeeds records what it sent", async () => {
    mocks.applyWallpaperMode.mockResolvedValue(undefined);

    const store = await storeWithPool(["Alpha", "Beta"]);
    store.toggle("Beta");
    flush();

    await store.save();
    flush();

    expect(mocks.applyWallpaperMode).toHaveBeenCalledWith({
      mode: "random",
      pool: ["Alpha"],
    });
    expect(store.randomStore.saved).toEqual(["Alpha"]);
    expect(store.randomStore.applied).toBe(true);
    expect(store.isDirty(store.randomStore)).toBe(false);
  });

  test("a failed save leaves the pool dirty and clears the saving flag", async () => {
    mocks.applyWallpaperMode.mockRejectedValue(
      new Error("daemon did not start"),
    );

    const store = await storeWithPool(["Alpha", "Beta"]);
    store.toggle("Beta");
    flush();

    await store.save();
    flush();

    expect(store.randomStore.saving).toBe(false);
    expect(store.isDirty(store.randomStore)).toBe(true);
  });
});

describe("random store: keeping the pool across fixed mode", () => {
  /// The pool is part of the random variant, so applying fixed mode writes it away;
  /// the remembered copy is what stops the next load from seeding every installed
  /// theme over a curated selection.
  test("a fixed configuration restores the pool remembered from random mode", async () => {
    rememberPool(["Alpha", "Beta"]);
    vi.resetModules();
    const store = await import("./random.store");

    store.syncFromConfig(
      {
        wallpaper_mode: { mode: "fixed", monitor_specific_wallpapers: {} },
      } as never,
      ["Alpha", "Beta", "Gamma"],
    );
    flush();

    expect(store.randomStore.selected).toEqual(["Alpha", "Beta"]);
    expect(store.randomStore.applied).toBe(false);
  });

  test("a random configuration without a pool forgets the stored copy", async () => {
    rememberPool(["Alpha"]);
    vi.resetModules();
    const store = await import("./random.store");

    store.syncFromConfig(
      { wallpaper_mode: { mode: "random", pool: null } } as never,
      ["Alpha", "Beta"],
    );
    flush();

    expect(store.randomStore.selected).toEqual(["Alpha", "Beta"]);
    expect(storage.get("random-pool")).toBeUndefined();
  });
  test("a random configuration without a pool still means all themes", async () => {
    rememberPool(["Alpha"]);
    vi.resetModules();
    const store = await import("./random.store");

    store.syncFromConfig(
      { wallpaper_mode: { mode: "random", pool: null } } as never,
      ["Alpha", "Beta"],
    );
    flush();

    expect(store.randomStore.selected).toEqual(["Alpha", "Beta"]);
  });

  test("a saved pool is remembered for the next fixed-mode load", async () => {
    mocks.applyWallpaperMode.mockResolvedValue(undefined);

    const store = await storeWithPool(["Alpha", "Beta"]);
    store.toggle("Beta");
    flush();
    await store.save();
    flush();

    expect(JSON.parse(storage.get("random-pool") ?? "null")).toEqual(["Alpha"]);
  });
});
