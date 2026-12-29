import { createRoot, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";

import { useRandomToday, type RandomTodayState } from "./useRandomToday";

const mocks = vi.hoisted(() => ({
  getRandomSelection: vi.fn(),
  catalog: {
    known: [] as string[],
    available: [] as string[],
  },
  signals: {
    setApplied: (_value: boolean) => {},
    setSavedAt: (_value: number | null) => {},
    setChecked: (_value: boolean) => {},
    setRunning: (_value: boolean) => {},
    setSavedPool: (_value: string[] | null) => {},
    setCatalogStatus: (_value: "ready" | "loading" | "error") => {},
    setInstalledRevision: (_value: number) => {},
  },
}));

vi.mock("@/ipc", () => ({
  getRandomSelection: mocks.getRandomSelection,
}));

vi.mock("@/store/random.store", async () => {
  const { createSignal } = await import("solid-js");
  const [applied, setApplied] = createSignal(true);
  const [savedAt, setSavedAt] = createSignal<number | null>(null);
  mocks.signals.setApplied = setApplied;
  mocks.signals.setSavedAt = setSavedAt;
  return {
    randomStore: {
      get applied() {
        return applied();
      },
      get savedAt() {
        return savedAt();
      },
    },
  };
});

vi.mock("@/store/engine.store", async () => {
  const { createSignal } = await import("solid-js");
  const [checked, setChecked] = createSignal(true);
  const [running, setRunning] = createSignal(true);
  mocks.signals.setChecked = setChecked;
  mocks.signals.setRunning = setRunning;
  return {
    engineStore: {
      get checked() {
        return checked();
      },
      get running() {
        return running();
      },
    },
  };
});

vi.mock("@/store/catalog.store", async () => {
  const { createSignal } = await import("solid-js");
  const [status, setStatus] = createSignal<"ready" | "loading" | "error">(
    "ready",
  );
  const [installedRevision, setInstalledRevision] = createSignal(0);
  mocks.signals.setCatalogStatus = setStatus;
  mocks.signals.setInstalledRevision = setInstalledRevision;
  return {
    catalogStore: {
      get status() {
        return status();
      },
      get installedRevision() {
        return installedRevision();
      },
    },
  };
});

vi.mock("@/store/catalog.selectors", () => ({
  availableThemeIds: () => mocks.catalog.available,
  themeList: () => mocks.catalog.known.map((id) => ({ id })),
}));

vi.mock("@/store/settings.store", async () => {
  const { createSignal } = await import("solid-js");
  const [pool, setPool] = createSignal<string[] | null>(null);
  mocks.signals.setSavedPool = setPool;
  return {
    settingsStore: {
      get saved() {
        return { wallpaper_mode: { mode: "random", pool: pool() } };
      },
    },
  };
});

interface FakeDocument {
  visibilityState: "visible" | "hidden";
  addEventListener: (type: string, listener: () => void) => void;
  removeEventListener: (type: string, listener: () => void) => void;
  dispatch: (type: string) => void;
  listenerCount: (type: string) => number;
}

const fakeDocument = (): FakeDocument => {
  const listeners = new Map<string, Set<() => void>>();
  return {
    visibilityState: "visible",
    addEventListener: (type, listener) => {
      const set = listeners.get(type) ?? new Set();
      set.add(listener);
      listeners.set(type, set);
    },
    removeEventListener: (type, listener) => {
      listeners.get(type)?.delete(listener);
    },
    dispatch: (type) => {
      for (const listener of listeners.get(type) ?? []) listener();
    },
    listenerCount: (type) => listeners.get(type)?.size ?? 0,
  };
};

let doc: FakeDocument;
const disposers: Array<() => void> = [];

const mount = () => {
  let state!: RandomTodayState;
  let disposeRoot!: () => void;
  createRoot((dispose) => {
    disposeRoot = dispose;
    state = useRandomToday();
  });
  let disposed = false;
  const dispose = () => {
    if (disposed) return;
    disposed = true;
    disposeRoot();
  };
  disposers.push(dispose);
  flush();
  return { state, dispose };
};

/** Lets the mocked IPC promise settle, then flushes Solid's queued writes. */
const settle = async (advanceMs = 0) => {
  for (let i = 0; i < 4; i++) await Promise.resolve();
  if (advanceMs > 0) await vi.advanceTimersByTimeAsync(advanceMs);
  for (let i = 0; i < 4; i++) await Promise.resolve();
  flush();
};

const draw = (date: string, themeId: string) => ({
  date,
  theme_id: themeId,
});

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date(2026, 11, 29, 9, 0, 0));
  mocks.getRandomSelection.mockReset();
  mocks.signals.setApplied(true);
  mocks.signals.setSavedAt(null);
  mocks.signals.setChecked(true);
  mocks.signals.setRunning(true);
  mocks.signals.setSavedPool(null);
  mocks.signals.setCatalogStatus("ready");
  mocks.signals.setInstalledRevision(0);
  mocks.catalog.known = ["Big Sur", "Catalina"];
  mocks.catalog.available = ["Big Sur", "Catalina"];
  doc = fakeDocument();
  vi.stubGlobal("document", doc);
});

afterEach(() => {
  for (const dispose of disposers.splice(0)) dispose();
  vi.clearAllTimers();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("useRandomToday", () => {
  test("keeps loading while the daemon has not drawn today's theme yet", async () => {
    mocks.getRandomSelection
      .mockResolvedValueOnce(null)
      .mockResolvedValueOnce(draw("2026-12-29", "Big Sur"));

    const { state } = mount();
    await settle();

    expect(mocks.getRandomSelection).toHaveBeenCalledTimes(1);
    expect(state.loading()).toBe(true);
    expect(state.themeId()).toBeNull();

    await settle(500);

    expect(mocks.getRandomSelection).toHaveBeenCalledTimes(2);
    expect(state.themeId()).toBe("Big Sur");
    expect(state.loading()).toBe(false);
  });

  test("does not show yesterday's persisted draw and settles after retrying", async () => {
    mocks.getRandomSelection.mockResolvedValue(draw("2026-12-28", "Big Sur"));

    const { state } = mount();
    await settle();
    expect(state.loading()).toBe(true);
    expect(state.themeId()).toBeNull();

    for (const delay of [500, 1000, 2000, 4000, 8000, 16000]) {
      await settle(delay);
    }

    // One immediate read plus the six delayed retries.
    expect(mocks.getRandomSelection).toHaveBeenCalledTimes(7);
    expect(state.themeId()).toBeNull();
    expect(state.loading()).toBe(false);

    await settle(60_000);
    expect(mocks.getRandomSelection).toHaveBeenCalledTimes(7);
  });

  test("drops yesterday's draw after local midnight and picks up the new day", async () => {
    vi.setSystemTime(new Date(2026, 11, 29, 23, 59, 0));
    mocks.getRandomSelection
      .mockResolvedValueOnce(draw("2026-12-29", "Big Sur"))
      .mockResolvedValueOnce(draw("2026-12-29", "Big Sur"))
      .mockResolvedValueOnce(draw("2026-12-30", "Catalina"));

    const { state } = mount();
    await settle();
    expect(state.themeId()).toBe("Big Sur");
    expect(state.loading()).toBe(false);

    vi.setSystemTime(new Date(2026, 11, 30, 0, 0, 5));
    await settle(10 * 60_000);

    // The poll ran before the daemon wrote the new day's draw: the stale theme is
    // withdrawn and the view waits instead of showing it as today's.
    expect(mocks.getRandomSelection).toHaveBeenCalledTimes(2);
    expect(state.themeId()).toBeNull();
    expect(state.loading()).toBe(true);

    await settle(500);
    expect(mocks.getRandomSelection).toHaveBeenCalledTimes(3);
    expect(state.themeId()).toBe("Catalina");
    expect(state.loading()).toBe(false);
  });

  test("a transient same-day poll failure keeps the draw already shown", async () => {
    mocks.getRandomSelection
      .mockResolvedValueOnce(draw("2026-12-29", "Big Sur"))
      .mockRejectedValueOnce(new Error("daemon busy"))
      .mockResolvedValueOnce(draw("2026-12-29", "Big Sur"));

    const { state } = mount();
    await settle();
    expect(state.themeId()).toBe("Big Sur");

    await settle(10 * 60_000);
    expect(mocks.getRandomSelection).toHaveBeenCalledTimes(2);
    expect(state.themeId()).toBe("Big Sur");
    expect(state.loading()).toBe(false);

    await settle(10 * 60_000);
    expect(mocks.getRandomSelection).toHaveBeenCalledTimes(3);
    expect(state.themeId()).toBe("Big Sur");
  });

  test("rejects a stale same-day draw after a pool save and waits for the redraw", async () => {
    mocks.getRandomSelection
      .mockResolvedValueOnce(draw("2026-12-29", "Big Sur"))
      .mockResolvedValueOnce(draw("2026-12-29", "Big Sur"))
      .mockResolvedValueOnce(draw("2026-12-29", "Catalina"));

    const { state } = mount();
    await settle();
    expect(state.themeId()).toBe("Big Sur");

    // Saving a pool without Big Sur restarts the daemon; its first read can still see
    // the old same-day selection before the redraw is written.
    mocks.signals.setSavedPool(["Catalina"]);
    mocks.signals.setSavedAt(Date.now());
    flush();
    await settle();

    expect(mocks.getRandomSelection).toHaveBeenCalledTimes(2);
    expect(state.themeId()).toBeNull();
    expect(state.loading()).toBe(true);

    await settle(500);
    expect(mocks.getRandomSelection).toHaveBeenCalledTimes(3);
    expect(state.themeId()).toBe("Catalina");
    expect(state.loading()).toBe(false);
  });

  test("keeps a same-day draw that is still in the saved pool after a restart", async () => {
    mocks.getRandomSelection.mockResolvedValue(draw("2026-12-29", "Big Sur"));

    const { state } = mount();
    await settle();
    expect(state.themeId()).toBe("Big Sur");

    // The daemon restores a persisted draw whose theme is still a candidate instead of
    // re-rolling it, so the same selection is the settled answer.
    mocks.signals.setSavedPool(["Big Sur", "Catalina"]);
    mocks.signals.setSavedAt(Date.now());
    flush();
    await settle();

    expect(mocks.getRandomSelection).toHaveBeenCalledTimes(2);
    expect(state.themeId()).toBe("Big Sur");
    expect(state.loading()).toBe(false);
  });

  test("accepts a draw from a daemon-available theme the catalog does not list", async () => {
    mocks.signals.setSavedPool(["Curated Legacy"]);
    mocks.catalog.known = ["Big Sur", "Catalina"];
    mocks.catalog.available = ["Big Sur", "Catalina"];
    mocks.getRandomSelection.mockResolvedValue(
      draw("2026-12-29", "Curated Legacy"),
    );

    const { state } = mount();
    await settle();

    expect(state.themeId()).toBe("Curated Legacy");
    expect(state.loading()).toBe(false);
  });

  test("accepts a newly installed theme when the saved pool is null", async () => {
    mocks.getRandomSelection
      .mockResolvedValueOnce(draw("2026-12-29", "Big Sur"))
      .mockResolvedValueOnce(draw("2026-12-29", "New Theme"));

    const { state } = mount();
    await settle();
    expect(state.themeId()).toBe("Big Sur");

    // Downloading marks the theme installed in the catalog without re-deriving the
    // random store; the hook reads the live catalog on each read.
    mocks.catalog.known.push("New Theme");
    mocks.catalog.available.push("New Theme");
    mocks.signals.setSavedAt(Date.now());
    flush();
    await settle();

    expect(mocks.getRandomSelection).toHaveBeenCalledTimes(2);
    expect(state.themeId()).toBe("New Theme");
    expect(state.loading()).toBe(false);
  });

  test("re-reads a known theme as soon as its download finishes", async () => {
    mocks.catalog.known = ["Big Sur", "Catalina", "New Theme"];
    mocks.catalog.available = ["Big Sur", "Catalina"];
    mocks.getRandomSelection.mockResolvedValue(draw("2026-12-29", "New Theme"));

    const { state } = mount();
    await settle();
    // The catalog knows the theme but has not marked it installed yet.
    expect(state.themeId()).toBeNull();
    expect(state.loading()).toBe(true);

    // Downloading moves it into the available set and bumps the installed revision.
    mocks.catalog.available.push("New Theme");
    mocks.signals.setInstalledRevision(1);
    flush();
    await settle();

    expect(mocks.getRandomSelection).toHaveBeenCalledTimes(2);
    expect(state.themeId()).toBe("New Theme");
    expect(state.loading()).toBe(false);
  });

  test("a slow poll after settling retries without showing loading again", async () => {
    mocks.getRandomSelection.mockResolvedValue(draw("2026-12-28", "Big Sur"));

    const { state } = mount();
    await settle();
    for (const delay of [500, 1000, 2000, 4000, 8000, 16000]) {
      await settle(delay);
    }
    expect(mocks.getRandomSelection).toHaveBeenCalledTimes(7);
    expect(state.themeId()).toBeNull();
    expect(state.loading()).toBe(false);

    mocks.getRandomSelection
      .mockResolvedValueOnce(draw("2026-12-28", "Big Sur"))
      .mockResolvedValueOnce(draw("2026-12-29", "Catalina"));
    // Reach the 10-minute poll without advancing into its 500 ms retry.
    await settle(10 * 60_000 - 31_500);
    expect(mocks.getRandomSelection).toHaveBeenCalledTimes(8);
    // The poll's first read is still stale; the retry stays silent while loading.
    expect(state.themeId()).toBeNull();
    expect(state.loading()).toBe(false);

    await settle(500);
    expect(mocks.getRandomSelection).toHaveBeenCalledTimes(9);
    expect(state.themeId()).toBe("Catalina");
    expect(state.loading()).toBe(false);
  });

  test("rejects every draw when the saved pool is explicitly empty", async () => {
    mocks.signals.setSavedPool([]);
    mocks.getRandomSelection.mockResolvedValue(draw("2026-12-29", "Big Sur"));

    const { state } = mount();
    await settle();
    expect(state.themeId()).toBeNull();
    expect(state.loading()).toBe(true);

    for (const delay of [500, 1000, 2000, 4000, 8000, 16000]) {
      await settle(delay);
    }

    expect(mocks.getRandomSelection).toHaveBeenCalledTimes(7);
    expect(state.themeId()).toBeNull();
    expect(state.loading()).toBe(false);
  });

  test("does not reject a draw while the catalog has not loaded", async () => {
    mocks.signals.setCatalogStatus("loading");
    mocks.catalog.known = [];
    mocks.catalog.available = [];
    mocks.getRandomSelection.mockResolvedValue(draw("2026-12-29", "Big Sur"));

    const { state } = mount();
    await settle();

    expect(state.themeId()).toBe("Big Sur");
    expect(state.loading()).toBe(false);
  });

  test("reloads when the window becomes visible, not while it is hidden", async () => {
    mocks.getRandomSelection
      .mockResolvedValueOnce(draw("2026-12-29", "Big Sur"))
      .mockResolvedValueOnce(draw("2026-12-29", "Catalina"));

    const { state } = mount();
    await settle();
    expect(state.themeId()).toBe("Big Sur");

    doc.visibilityState = "hidden";
    doc.dispatch("visibilitychange");
    await settle();
    expect(mocks.getRandomSelection).toHaveBeenCalledTimes(1);

    doc.visibilityState = "visible";
    doc.dispatch("visibilitychange");
    await settle();
    expect(mocks.getRandomSelection).toHaveBeenCalledTimes(2);
    expect(state.themeId()).toBe("Catalina");
  });

  test("waits for live random mode, then stops polling when it goes away", async () => {
    mocks.signals.setRunning(false);
    mocks.getRandomSelection.mockResolvedValue(draw("2026-12-29", "Big Sur"));

    const { state, dispose } = mount();
    await settle();
    expect(mocks.getRandomSelection).not.toHaveBeenCalled();
    expect(state.loading()).toBe(false);
    expect(state.themeId()).toBeNull();
    expect(doc.listenerCount("visibilitychange")).toBe(0);

    mocks.signals.setRunning(true);
    flush();
    await settle();
    expect(mocks.getRandomSelection).toHaveBeenCalledTimes(1);
    expect(state.themeId()).toBe("Big Sur");
    expect(doc.listenerCount("visibilitychange")).toBe(1);

    mocks.signals.setRunning(false);
    flush();
    await settle();
    expect(state.themeId()).toBeNull();
    expect(state.loading()).toBe(false);
    await settle(10 * 60_000);
    expect(mocks.getRandomSelection).toHaveBeenCalledTimes(1);
    expect(doc.listenerCount("visibilitychange")).toBe(0);

    dispose();
  });
});
