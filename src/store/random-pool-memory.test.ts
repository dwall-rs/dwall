import { beforeEach, describe, expect, test, vi } from "vitest";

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

import {
  clearRememberedPool,
  rememberedPool,
  rememberPool,
} from "./random-pool-memory";

beforeEach(() => {
  storage.clear();
});

describe("random pool memory", () => {
  test("a saved pool survives the module reload a window restart performs", async () => {
    (await import("./random-pool-memory")).rememberPool(["Alpha", "Beta"]);

    // A window restart starts from a fresh module instance; nothing may be cached in
    // memory or the stored copy would be the only thing that matters.
    vi.resetModules();
    const reloaded = await import("./random-pool-memory");

    expect(reloaded.rememberedPool()).toEqual(["Alpha", "Beta"]);
  });

  test("clearing forgets the stored pool", () => {
    rememberPool(["Alpha"]);
    clearRememberedPool();

    expect(rememberedPool()).toBeNull();
  });

  /// The save path refuses an empty pool, so an empty value can only be a corrupt
  /// leftover; it must not replace a usable one.
  test("an empty list never replaces a remembered pool", () => {
    rememberPool(["Alpha"]);
    rememberPool([]);

    expect(rememberedPool()).toEqual(["Alpha"]);
  });

  test("a corrupt value is ignored instead of failing the load", () => {
    storage.set("random-pool", "{not json");

    expect(rememberedPool()).toBeNull();
  });

  test("a value that is not a string list is ignored", () => {
    storage.set("random-pool", JSON.stringify([1, 2]));

    expect(rememberedPool()).toBeNull();
  });
});
