import { flush } from "solid-js";
import { beforeEach, describe, expect, test, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  isConfigDirty: vi.fn(() => false),
  settingsStore: { movingDirectory: false },
}));

vi.mock("./settings.store", () => ({
  settingsStore: mocks.settingsStore,
  isConfigDirty: mocks.isConfigDirty,
}));

/**
 * A stand-in for the webview's storage. The store reads it at module load, so each test
 * resets the modules and installs its own before importing.
 */
function fakeStorage(initial: Record<string, string> = {}) {
  const items = new Map(Object.entries(initial));

  return {
    items,
    getItem: vi.fn((key: string) => items.get(key) ?? null),
    setItem: vi.fn((key: string, value: string) => {
      items.set(key, value);
    }),
  };
}

async function freshStore(storage: unknown) {
  vi.resetModules();
  vi.stubGlobal("localStorage", storage);

  return await import("./ui.store");
}

beforeEach(() => {
  vi.unstubAllGlobals();
  mocks.isConfigDirty.mockReturnValue(false);
  mocks.settingsStore.movingDirectory = false;
});

describe("ui store: the title bar separator", () => {
  test("is off when nothing was saved", async () => {
    const store = await freshStore(fakeStorage());

    expect(store.uiStore.titlebarBorder).toBe(false);
  });

  test("is restored from a saved choice", async () => {
    const store = await freshStore(
      fakeStorage({ "dwall.ui.titlebar-border": "true" }),
    );

    expect(store.uiStore.titlebarBorder).toBe(true);
  });

  /**
   * Anything but the literals this module writes is treated as off: storage can hold a
   * value from another build, or something a user typed.
   */
  test("ignores a value it did not write", async () => {
    for (const value of ["1", "yes", "TRUE", ""]) {
      const store = await freshStore(
        fakeStorage({ "dwall.ui.titlebar-border": value }),
      );

      expect(store.uiStore.titlebarBorder).toBe(false);
    }
  });

  test("setting it updates the window and remembers the choice", async () => {
    const storage = fakeStorage();
    const store = await freshStore(storage);

    store.setTitlebarBorder(true);
    flush();

    expect(store.uiStore.titlebarBorder).toBe(true);
    expect(storage.items.get("dwall.ui.titlebar-border")).toBe("true");

    store.setTitlebarBorder(false);
    flush();

    expect(store.uiStore.titlebarBorder).toBe(false);
    expect(storage.items.get("dwall.ui.titlebar-border")).toBe("false");
  });

  /** A webview without storage still has to open and still has to toggle. */
  test("works when storage is unavailable", async () => {
    const store = await freshStore(undefined);

    expect(store.uiStore.titlebarBorder).toBe(false);

    store.setTitlebarBorder(true);
    flush();

    expect(store.uiStore.titlebarBorder).toBe(true);
  });

  test("works when storage throws", async () => {
    const throwing = {
      getItem: () => {
        throw new Error("denied");
      },
      setItem: () => {
        throw new Error("denied");
      },
    };

    const store = await freshStore(throwing);

    expect(store.uiStore.titlebarBorder).toBe(false);

    store.setTitlebarBorder(true);
    flush();

    expect(store.uiStore.titlebarBorder).toBe(true);
  });
});

describe("ui store: view switching", () => {
  test("starts on the wallpaper surface", async () => {
    const store = await freshStore(fakeStorage());

    expect(store.uiStore.view).toBe("wallpaper");
  });

  test("closing settings returns to the surface it was opened from", async () => {
    const store = await freshStore(fakeStorage());

    store.setView("themes");
    flush();
    store.toggleView();
    flush();

    expect(store.uiStore.view).toBe("settings");

    store.toggleView();
    flush();

    expect(store.uiStore.view).toBe("themes");
  });

  test("opening settings from another working surface remembers that surface", async () => {
    const store = await freshStore(fakeStorage());

    store.setView("displays");
    flush();
    store.setView("settings");
    flush();
    store.toggleView();
    flush();

    expect(store.uiStore.view).toBe("displays");
  });
});

describe("ui store: unsaved settings guard", () => {
  test("leaving settings with unsaved changes waits for a choice", async () => {
    mocks.isConfigDirty.mockReturnValue(true);
    const store = await freshStore(fakeStorage());
    store.setView("settings");
    flush();

    store.setView("themes");
    flush();

    expect(store.uiStore.view).toBe("settings");
    expect(store.uiStore.pendingView).toBe("themes");
    expect(store.uiStore.pendingClose).toBe(false);

    store.cancelLeave();
    flush();
    expect(store.uiStore.pendingView).toBeNull();
    expect(store.uiStore.view).toBe("settings");
  });

  test("finishLeave navigates to the requested view", async () => {
    mocks.isConfigDirty.mockReturnValue(true);
    const store = await freshStore(fakeStorage());
    store.setView("settings");
    flush();

    store.setView("displays");
    flush();
    expect(store.finishLeave()).toBe("view");
    flush();

    expect(store.uiStore.view).toBe("displays");
    expect(store.uiStore.pendingView).toBeNull();
  });

  test("a clean settings page leaves without a prompt", async () => {
    const store = await freshStore(fakeStorage());
    store.setView("settings");
    flush();

    store.setView("themes");
    flush();

    expect(store.uiStore.view).toBe("themes");
    expect(store.uiStore.pendingView).toBeNull();
  });

  test("a directory move guards leaving and closing even when the draft is clean", async () => {
    mocks.settingsStore.movingDirectory = true;
    const store = await freshStore(fakeStorage());

    expect(store.hasPendingSettingsWork()).toBe(true);
    store.setView("settings");
    flush();
    store.setView("themes");
    flush();

    expect(store.uiStore.view).toBe("settings");
    expect(store.uiStore.pendingView).toBe("themes");

    store.cancelLeave();
    mocks.settingsStore.movingDirectory = false;
    expect(store.hasPendingSettingsWork()).toBe(false);
  });

  test("promptClose opens the guard and finishLeave reports that the window should close", async () => {
    mocks.isConfigDirty.mockReturnValue(true);
    const store = await freshStore(fakeStorage());
    store.setView("settings");
    flush();

    store.promptClose();
    flush();
    expect(store.uiStore.pendingClose).toBe(true);

    expect(store.finishLeave()).toBe("close");
    flush();
    expect(store.uiStore.pendingClose).toBe(false);
    expect(store.uiStore.view).toBe("settings");
  });

  test("promptRestart opens the guard and finishLeave reports that the app should restart", async () => {
    mocks.isConfigDirty.mockReturnValue(true);
    const store = await freshStore(fakeStorage());
    store.setView("settings");
    flush();

    store.promptRestart();
    flush();
    expect(store.uiStore.pendingRestart).toBe(true);
    expect(store.uiStore.pendingView).toBeNull();
    expect(store.uiStore.pendingClose).toBe(false);

    expect(store.finishLeave()).toBe("restart");
    flush();
    expect(store.uiStore.pendingRestart).toBe(false);
    expect(store.uiStore.view).toBe("settings");
  });

  test("a pending restart is cleared by cancelling or another leave request", async () => {
    mocks.isConfigDirty.mockReturnValue(true);
    const store = await freshStore(fakeStorage());
    store.setView("settings");
    flush();

    store.promptRestart();
    flush();
    store.cancelLeave();
    flush();
    expect(store.uiStore.pendingRestart).toBe(false);

    store.promptRestart();
    flush();
    store.promptClose();
    flush();
    expect(store.uiStore.pendingRestart).toBe(false);
    expect(store.uiStore.pendingClose).toBe(true);
  });

  test("promptRestart does not replace an already-open leave choice", async () => {
    mocks.isConfigDirty.mockReturnValue(true);
    const store = await freshStore(fakeStorage());
    store.setView("settings");
    flush();
    store.setView("themes");
    flush();

    store.promptRestart();
    flush();

    expect(store.uiStore.pendingRestart).toBe(false);
    expect(store.uiStore.pendingView).toBe("themes");
  });

  test("promptRestart does not replace a pending window close", async () => {
    mocks.isConfigDirty.mockReturnValue(true);
    const store = await freshStore(fakeStorage());
    store.setView("settings");
    flush();
    store.promptClose();
    flush();

    store.promptRestart();
    flush();

    expect(store.uiStore.pendingRestart).toBe(false);
    expect(store.uiStore.pendingClose).toBe(true);
  });

  test("toggleView from a dirty settings page also waits", async () => {
    mocks.isConfigDirty.mockReturnValue(true);
    const store = await freshStore(fakeStorage());
    store.setView("themes");
    flush();
    store.setView("settings");
    flush();

    store.toggleView();
    flush();

    expect(store.uiStore.view).toBe("settings");
    expect(store.uiStore.pendingView).toBe("themes");
  });
});
