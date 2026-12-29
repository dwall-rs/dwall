import { flush } from "solid-js";
import { beforeEach, describe, expect, test, vi } from "vitest";
import type { Config } from "@/models/config";

// `vi.hoisted` because `vi.mock` factories are lifted above the imports: a plain
// `const` referenced from a factory is not initialised yet.
const mocks = vi.hoisted(() => ({
  readConfigFile: vi.fn(),
  writeConfigFile: vi.fn(),
  applyTheme: vi.fn(),
  moveDirectory: vi.fn(),
  refreshEngine: vi.fn(),
  toastError: vi.fn(),
}));

vi.mock("@/ipc", () => ({
  readConfigFile: mocks.readConfigFile,
  writeConfigFile: mocks.writeConfigFile,
  applyTheme: mocks.applyTheme,
  moveDirectory: mocks.moveDirectory,
}));

vi.mock("@neut/ui/components/toast", () => ({
  toast: { error: mocks.toastError, success: vi.fn(), info: vi.fn() },
}));

vi.mock("@/i18n", () => ({ t: (key: string) => key }));

vi.mock("./engine.store", () => ({ refresh: mocks.refreshEngine }));

const config = (overrides: Partial<Config> = {}): Config => ({
  network: null,
  title_bar_color_follows_windows_theme: false,
  image_format: "jpeg",
  position_source: {
    type: "AUTOMATIC",
    cache_minutes: 30,
  },
  auto_detect_color_scheme: true,
  dark_on_battery: false,
  lock_screen_wallpaper_enabled: true,
  themes_directory: "C:\\Users\\test\\AppData\\Roaming\\dwall\\themes",
  customized_themes_directory:
    "C:\\Users\\test\\AppData\\Roaming\\dwall\\customize",
  wallpaper_mode: { mode: "fixed", monitor_specific_wallpapers: {} },
  interval: 15,
  ...overrides,
});

/**
 * A fresh store, as a fresh window would see it.
 *
 * The store is a module-level singleton, so without this each test would inherit
 * the previous one's configuration.
 */
async function freshStore() {
  vi.resetModules();

  return await import("./settings.store");
}

beforeEach(() => {
  vi.clearAllMocks();
});

describe("settings store: numeric input guards", () => {
  test("integer fields are rounded and clamped into the daemon's range", async () => {
    const { normalizeInteger } = await import("./settings.store");

    expect(normalizeInteger(1.5, 1, 3600, 15)).toBe(2);
    expect(normalizeInteger(0, 1, 3600, 15)).toBe(1);
    expect(normalizeInteger(4000, 1, 3600, 15)).toBe(3600);
    expect(normalizeInteger(-5, 1, 3600, 15)).toBe(1);
    expect(normalizeInteger(Number.NaN, 1, 3600, 15)).toBe(15);
    expect(normalizeInteger(1080.4, 1, 65535, 1080)).toBe(1080);
  });

  test("coordinate fields are clamped without losing their decimals", async () => {
    const { normalizeDecimal } = await import("./settings.store");

    expect(normalizeDecimal(39.9042, -90, 90, 0)).toBe(39.9042);
    expect(normalizeDecimal(-91, -90, 90, 0)).toBe(-90);
    expect(normalizeDecimal(181, -180, 180, 0)).toBe(180);
    expect(normalizeDecimal(Number.NaN, -90, 90, 0)).toBe(0);
  });
});

describe("settings store: a configuration that is not loaded yet", () => {
  test("patch leaves a missing configuration missing instead of writing an empty one", async () => {
    const store = await freshStore();

    expect(store.settingsStore.config).toBeNull();

    store.patch({ interval: 30 });

    // Regression: an empty object here made `config.position_source.type` throw
    // inside the settings view's reactive tree, which the app's <Errored> boundary
    // would then show as a failed render.
    expect(store.settingsStore.config).toBeNull();
  });

  test("patchPosition and the other draft writers are equally inert", async () => {
    const store = await freshStore();

    store.patchPosition({ latitude: 12.5 });
    store.setPositionType("MANUAL");
    store.patchSocks5({ host: "127.0.0.1" });

    expect(store.settingsStore.config).toBeNull();
  });

  test("save does nothing, so a stray click cannot persist an empty configuration", async () => {
    const store = await freshStore();

    await store.save();

    expect(mocks.writeConfigFile).not.toHaveBeenCalled();
  });
});

describe("settings store: loading", () => {
  test("a successful load fills the draft and the saved snapshot", async () => {
    const cfg = config({ interval: 60 });
    mocks.readConfigFile.mockResolvedValue(cfg);

    const store = await freshStore();
    await store.load();

    expect(store.settingsStore.status).toBe("ready");
    expect(store.settingsStore.error).toBeNull();
    expect(store.settingsStore.config).toEqual(cfg);
    expect(store.settingsStore.saved).toEqual(cfg);
  });

  test("a failed load is recorded rather than rendering as an empty form", async () => {
    mocks.readConfigFile.mockRejectedValue(new Error("invalid TOML"));

    const store = await freshStore();
    await store.load();

    expect(store.settingsStore.status).toBe("error");
    expect(store.settingsStore.error).toContain("invalid TOML");
    expect(store.settingsStore.config).toBeNull();
  });

  test("retrying after a failure recovers and clears the error", async () => {
    const cfg = config();
    mocks.readConfigFile
      .mockRejectedValueOnce(new Error("invalid TOML"))
      .mockResolvedValueOnce(cfg);

    const store = await freshStore();
    await store.load();
    expect(store.settingsStore.status).toBe("error");

    await store.load();

    expect(store.settingsStore.status).toBe("ready");
    expect(store.settingsStore.error).toBeNull();
    expect(store.settingsStore.config).toEqual(cfg);
  });
});

describe("settings store: the draft", () => {
  async function loadedStore(cfg: Config = config()) {
    mocks.readConfigFile.mockResolvedValue(cfg);

    const store = await freshStore();
    await store.load();

    return store;
  }

  test("patch merges into the loaded configuration", async () => {
    const store = await loadedStore();

    store.patch({ interval: 30 });
    flush();

    expect(store.settingsStore.config?.interval).toBe(30);
    expect(store.settingsStore.config?.image_format).toBe("jpeg");
  });

  test("patchPosition replaces only the given coordinate", async () => {
    const store = await loadedStore(
      config({
        position_source: {
          type: "MANUAL",
          latitude: 1,
          longitude: 2,
          altitude: 3,
        },
      }),
    );

    store.patchPosition({ latitude: 45.5 });
    flush();

    expect(store.settingsStore.config?.position_source).toEqual({
      type: "MANUAL",
      latitude: 45.5,
      longitude: 2,
      altitude: 3,
    });
  });

  test("switching the position source seeds the fields of the target variant", async () => {
    const store = await loadedStore();

    store.setPositionType("MANUAL");
    flush();
    expect(store.settingsStore.config?.position_source).toEqual({
      type: "MANUAL",
      latitude: 0,
      longitude: 0,
      altitude: 875,
    });

    store.setPositionType("AUTOMATIC");
    flush();
    expect(store.settingsStore.config?.position_source).toEqual({
      type: "AUTOMATIC",
      // The configured window is kept: only a machine that had never been on
      // automatic gets the two-hour default.
      cache_minutes: 30,
    });
  });

  test("switching the position source and back keeps the manual coordinates", async () => {
    const store = await loadedStore(
      config({
        position_source: {
          type: "MANUAL",
          latitude: 51.5,
          longitude: -0.12,
          altitude: 30,
        },
      }),
    );

    store.setPositionType("AUTOMATIC");
    flush();
    store.setPositionType("MANUAL");
    flush();

    // Regression: rebuilding the MANUAL variant seeded 0/0/875, and the next
    // whole-draft save committed the placeholder over the user's coordinates.
    expect(store.settingsStore.config?.position_source).toEqual({
      type: "MANUAL",
      latitude: 51.5,
      longitude: -0.12,
      altitude: 30,
    });
  });

  test("a reload drops a memory that no longer matches the file", async () => {
    mocks.readConfigFile.mockResolvedValue(
      config({
        position_source: {
          type: "MANUAL",
          latitude: 51.5,
          longitude: -0.12,
          altitude: 30,
        },
      }),
    );

    const store = await freshStore();
    await store.load();
    store.setPositionType("AUTOMATIC");
    flush();

    mocks.readConfigFile.mockResolvedValue(config());
    await store.load();
    store.setPositionType("MANUAL");
    flush();

    expect(store.settingsStore.config?.position_source).toEqual({
      type: "MANUAL",
      latitude: 0,
      longitude: 0,
      altitude: 875,
    });
  });

  test("dirty follows the draft against the saved snapshot, and discard restores it", async () => {
    const store = await loadedStore();
    expect(store.isConfigDirty(store.settingsStore)).toBe(false);

    store.patch({ interval: 30 });
    flush();
    expect(store.isConfigDirty(store.settingsStore)).toBe(true);

    store.discard();
    flush();
    expect(store.isConfigDirty(store.settingsStore)).toBe(false);
    expect(store.settingsStore.config?.interval).toBe(15);
  });

  test("discarding after an in-flight save waits and restores the committed snapshot", async () => {
    mocks.readConfigFile.mockResolvedValue(config());
    let finishWrite!: () => void;
    mocks.writeConfigFile.mockImplementationOnce(
      () =>
        new Promise<void>((resolve) => {
          finishWrite = resolve;
        }),
    );

    const store = await freshStore();
    await store.load();
    store.patch({ interval: 30 });
    flush();

    const saving = store.save();
    await vi.waitFor(() =>
      expect(mocks.writeConfigFile).toHaveBeenCalledTimes(1),
    );
    const discarding = store.discardAfterWrites();
    await Promise.resolve();

    // The write has not landed yet, so the discard must not restore the stale snapshot.
    expect(store.isConfigDirty(store.settingsStore)).toBe(true);
    expect(store.settingsStore.config?.interval).toBe(30);

    finishWrite();
    await saving;
    await discarding;
    flush();

    expect(store.settingsStore.config?.interval).toBe(30);
    expect(store.isConfigDirty(store.settingsStore)).toBe(false);
  });

  test("discarding after an in-flight apply waits and restores the applied mode", async () => {
    mocks.readConfigFile.mockResolvedValue(config());
    let finishApply!: () => void;
    mocks.applyTheme.mockImplementationOnce(
      () =>
        new Promise<void>((resolve) => {
          finishApply = resolve;
        }),
    );

    const store = await freshStore();
    await store.load();

    const applying = store.applyWallpaperMode({
      mode: "random",
      pool: ["Big Sur"],
    });
    await vi.waitFor(() => expect(mocks.applyTheme).toHaveBeenCalledTimes(1));
    store.patch({ interval: 60 });
    flush();
    expect(store.settingsStore.config?.interval).toBe(60);

    const discarding = store.discardAfterWrites();
    await Promise.resolve();
    expect(store.settingsStore.config?.interval).toBe(60);

    finishApply();
    await applying;
    await discarding;
    flush();

    expect(store.settingsStore.config?.wallpaper_mode).toEqual({
      mode: "random",
      pool: ["Big Sur"],
    });
    expect(store.settingsStore.config?.interval).toBe(15);
    expect(store.isConfigDirty(store.settingsStore)).toBe(false);
  });
});

describe("settings store: writing", () => {
  test("save persists the draft and moves the saved snapshot with it", async () => {
    mocks.readConfigFile.mockResolvedValue(config());
    mocks.writeConfigFile.mockResolvedValue(undefined);

    const store = await freshStore();
    await store.load();
    store.patch({ interval: 30 });
    flush();
    await store.save();
    flush();

    expect(mocks.writeConfigFile).toHaveBeenCalledTimes(1);
    expect(mocks.writeConfigFile.mock.calls[0][0].interval).toBe(30);
    expect(store.settingsStore.saving).toBe(false);
    expect(store.isConfigDirty(store.settingsStore)).toBe(false);
  });

  test("a row save writes only its field and leaves other pending edits dirty", async () => {
    mocks.readConfigFile.mockResolvedValue(config());
    mocks.writeConfigFile.mockResolvedValue(undefined);

    const store = await freshStore();
    await store.load();
    // Two edits are pending; saving the interval row must not commit the lock-screen
    // switch the user has not confirmed.
    store.patch({ interval: 30, lock_screen_wallpaper_enabled: false });
    await store.save(["interval"]);
    flush();

    const written = mocks.writeConfigFile.mock.calls[0][0] as Config;
    expect(written.interval).toBe(30);
    expect(written.lock_screen_wallpaper_enabled).toBe(true);
    expect(store.settingsStore.saved?.interval).toBe(30);
    expect(store.settingsStore.saved?.lock_screen_wallpaper_enabled).toBe(true);
    expect(store.settingsStore.config?.lock_screen_wallpaper_enabled).toBe(
      false,
    );
    expect(store.isConfigDirty(store.settingsStore)).toBe(true);

    // The page-level save still commits the whole draft.
    await store.save();
    flush();
    expect(
      (mocks.writeConfigFile.mock.calls[1][0] as Config)
        .lock_screen_wallpaper_enabled,
    ).toBe(false);
    expect(store.isConfigDirty(store.settingsStore)).toBe(false);
  });

  /**
   * Solid's client store applies a write on the next reactive flush. A handler that
   * patches and then calls save()/ok() in the same tick must still write what the user
   * just changed; saveNow flushes the pending write before snapshotting the draft.
   */
  test("a save in the same tick as a patch writes the patched value", async () => {
    mocks.readConfigFile.mockResolvedValue(config());
    mocks.writeConfigFile.mockResolvedValue(undefined);

    const store = await freshStore();
    await store.load();

    store.patch({ interval: 30 });
    // No flush between the two: this is the shape of `patch(...); void ok(...)`.
    await store.save();

    expect(mocks.writeConfigFile).toHaveBeenCalledTimes(1);
    expect(mocks.writeConfigFile.mock.calls[0][0].interval).toBe(30);
    expect(store.settingsStore.config?.interval).toBe(30);
    expect(store.isConfigDirty(store.settingsStore)).toBe(false);
  });

  test("the Ctrl+S path saves the patch a field's blur queues", async () => {
    mocks.readConfigFile.mockResolvedValue(config());
    mocks.writeConfigFile.mockResolvedValue(undefined);

    const store = await freshStore();
    await store.load();

    store.saveFromShortcut(() => {
      // A focused number field commits its change handler synchronously on blur.
      store.patch({ interval: 45 });
    });

    await vi.waitFor(() =>
      expect(mocks.writeConfigFile).toHaveBeenCalledTimes(1),
    );
    flush();
    expect(mocks.writeConfigFile.mock.calls[0][0].interval).toBe(45);
    expect(store.isConfigDirty(store.settingsStore)).toBe(false);
  });

  test("the Ctrl+S path does nothing when the flushed draft is not dirty", async () => {
    mocks.readConfigFile.mockResolvedValue(config());
    mocks.writeConfigFile.mockResolvedValue(undefined);

    const store = await freshStore();
    await store.load();

    store.saveFromShortcut(() => {});
    await Promise.resolve();

    expect(mocks.writeConfigFile).not.toHaveBeenCalled();
  });

  test("a same-tick position-source switch is saved with the new variant", async () => {
    mocks.readConfigFile.mockResolvedValue(config());
    mocks.writeConfigFile.mockResolvedValue(undefined);

    const store = await freshStore();
    await store.load();

    store.setPositionType("MANUAL");
    await store.save();

    expect(mocks.writeConfigFile).toHaveBeenCalledTimes(1);
    expect(mocks.writeConfigFile.mock.calls[0][0].position_source).toEqual({
      type: "MANUAL",
      latitude: 0,
      longitude: 0,
      altitude: 875,
    });
  });

  test("save reports success only when the file was written", async () => {
    mocks.readConfigFile.mockResolvedValue(config());
    mocks.writeConfigFile.mockResolvedValue(undefined);

    const store = await freshStore();
    expect(
      await store.save(),
      "nothing to save without a loaded configuration",
    ).toBe(false);

    await store.load();
    store.patch({ interval: 20 });
    expect(await store.save()).toBe(true);

    mocks.writeConfigFile.mockRejectedValueOnce(new Error("read-only file"));
    store.patch({ interval: 25 });
    expect(
      await store.save(),
      "a rejected write is not reported as saved",
    ).toBe(false);
  });

  test("an edit made while the save is in flight stays dirty", async () => {
    mocks.readConfigFile.mockResolvedValue(config());
    let finishWrite!: () => void;
    mocks.writeConfigFile.mockImplementationOnce(
      () =>
        new Promise<void>((resolve) => {
          finishWrite = resolve;
        }),
    );

    const store = await freshStore();
    await store.load();
    store.patch({ interval: 30 });
    flush();

    const saving = store.save();
    // The write is still pending; this edit is not in the payload that was sent.
    store.patch({ interval: 60 });
    flush();
    finishWrite();
    await saving;
    flush();

    expect(store.settingsStore.saved?.interval).toBe(30);
    expect(store.isConfigDirty(store.settingsStore)).toBe(true);
  });

  test("a failed save keeps the draft dirty and surfaces the error", async () => {
    mocks.readConfigFile.mockResolvedValue(config());
    mocks.writeConfigFile.mockRejectedValue(new Error("read-only file"));

    const store = await freshStore();
    await store.load();
    store.patch({ interval: 30 });
    await store.save();

    expect(store.settingsStore.saveError).toContain("read-only file");
    expect(store.isConfigDirty(store.settingsStore)).toBe(true);
    expect(mocks.toastError).toHaveBeenCalled();
  });

  test("applying a wallpaper mode keeps the previous snapshot when the engine call fails", async () => {
    mocks.readConfigFile.mockResolvedValue(config());
    mocks.applyTheme.mockRejectedValue(new Error("daemon refused"));

    const store = await freshStore();
    await store.load();

    const mode = {
      mode: "random" as const,
      pool: ["Big Sur"],
    };

    await expect(store.applyWallpaperMode(mode)).rejects.toThrow(
      "daemon refused",
    );

    // Neither the saved snapshot nor the optimistic draft keeps the rejected mode.
    expect(store.settingsStore.saved?.wallpaper_mode).toEqual({
      mode: "fixed",
      monitor_specific_wallpapers: {},
    });
    expect(store.settingsStore.config?.wallpaper_mode).toEqual({
      mode: "fixed",
      monitor_specific_wallpapers: {},
    });
    expect(mocks.toastError).toHaveBeenCalled();
  });

  test("a failed apply cannot roll back a newer apply", async () => {
    mocks.readConfigFile.mockResolvedValue(config());

    let rejectFirst!: (error: Error) => void;
    let resolveSecond!: () => void;
    mocks.applyTheme
      .mockImplementationOnce(
        () =>
          new Promise<void>((_, reject) => {
            rejectFirst = reject;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise<void>((resolve) => {
            resolveSecond = resolve;
          }),
      );

    const store = await freshStore();
    await store.load();

    const first = store.applyWallpaperMode({
      mode: "random",
      pool: ["Big Sur"],
    });
    const second = store.applyWallpaperMode({
      mode: "random",
      pool: ["Catalina"],
    });

    await vi.waitFor(() => expect(mocks.applyTheme).toHaveBeenCalledTimes(1));

    rejectFirst(new Error("first failed"));
    await expect(first).rejects.toThrow("first failed");
    await vi.waitFor(() => expect(mocks.applyTheme).toHaveBeenCalledTimes(2));

    resolveSecond();
    await second;

    expect(store.settingsStore.saved?.wallpaper_mode).toEqual({
      mode: "random",
      pool: ["Catalina"],
    });
    expect(store.settingsStore.config?.wallpaper_mode).toEqual({
      mode: "random",
      pool: ["Catalina"],
    });
  });

  /**
   * A save requested while an apply is in flight has to wait for it: otherwise the
   * write that lands last is the one that carries the older mode (or the older
   * snapshot), and the daemon and the form disagree about what was applied.
   */
  test("a save requested during an apply waits for it and writes the applied mode", async () => {
    mocks.readConfigFile.mockResolvedValue(config());
    let finishApply!: () => void;
    mocks.applyTheme.mockImplementationOnce(
      () =>
        new Promise<void>((resolve) => {
          finishApply = resolve;
        }),
    );
    mocks.writeConfigFile.mockResolvedValue(undefined);

    const store = await freshStore();
    await store.load();
    store.patch({ interval: 30 });

    const applying = store.applyWallpaperMode({
      mode: "random",
      pool: ["Big Sur"],
    });
    const saving = store.save();

    await vi.waitFor(() => expect(mocks.applyTheme).toHaveBeenCalledTimes(1));
    expect(
      mocks.writeConfigFile,
      "the save must not overtake the apply",
    ).not.toHaveBeenCalled();

    finishApply();
    await applying;
    await saving;

    expect(mocks.writeConfigFile).toHaveBeenCalledTimes(1);
    const written = mocks.writeConfigFile.mock.calls[0][0] as Config;
    expect(written.interval).toBe(30);
    expect(written.wallpaper_mode).toEqual({
      mode: "random",
      pool: ["Big Sur"],
    });
  });

  /**
   * Applying a theme from the stage is not "save the settings form": a draft edit the
   * user has not committed must stay out of the file and keep the form dirty.
   */
  test("applying a mode does not commit unrelated unsaved edits", async () => {
    mocks.readConfigFile.mockResolvedValue(config());
    mocks.applyTheme.mockResolvedValue(undefined);

    const store = await freshStore();
    await store.load();

    store.patch({ interval: 30 });
    flush();
    expect(store.isConfigDirty(store.settingsStore)).toBe(true);

    await store.applyWallpaperMode({ mode: "random", pool: ["Big Sur"] });
    flush();

    const applied = mocks.applyTheme.mock.calls[0][0] as Config;
    expect(applied.interval).toBe(15);
    expect(applied.wallpaper_mode).toEqual({
      mode: "random",
      pool: ["Big Sur"],
    });

    expect(store.settingsStore.config?.interval).toBe(30);
    expect(store.isConfigDirty(store.settingsStore)).toBe(true);
  });
});

describe("settings store: a stopped engine", () => {
  test("a stop clears the saved mode and returns the window to fixed editing", async () => {
    mocks.readConfigFile.mockResolvedValue(
      config({
        wallpaper_mode: { mode: "random", pool: ["Big Sur"] },
      }),
    );

    const store = await freshStore();
    await store.load();
    const { modeStore } = await import("./mode.store");
    const { syncStoppedSettings } = await import("./settings-refresh");

    syncStoppedSettings();
    flush();

    expect(store.settingsStore.config?.wallpaper_mode).toEqual({
      mode: "fixed",
      monitor_specific_wallpapers: {},
    });
    expect(store.settingsStore.saved?.wallpaper_mode).toEqual({
      mode: "fixed",
      monitor_specific_wallpapers: {},
    });
    expect(
      modeStore.mode,
      "the random stage must not stay on after the theme was cleared",
    ).toBe("fixed");
  });
});

describe("settings store: moving the themes directory", () => {
  test("a successful move patches the directory and saves", async () => {
    mocks.readConfigFile.mockResolvedValue(config());
    mocks.moveDirectory.mockResolvedValue(undefined);
    mocks.writeConfigFile.mockResolvedValue(undefined);

    const store = await freshStore();
    await store.load();

    await store.changeThemesDirectory("D:\\themes");

    expect(mocks.moveDirectory).toHaveBeenCalledWith(
      "C:\\Users\\test\\AppData\\Roaming\\dwall\\themes",
      "D:\\themes",
    );
    expect(store.settingsStore.config?.themes_directory).toBe("D:\\themes");
    expect(mocks.writeConfigFile).toHaveBeenCalledTimes(1);
    expect(mocks.toastError).not.toHaveBeenCalled();
  });

  /**
   * A move can fail (a non-empty destination, a permission problem). The row has to
   * say so instead of leaving the old directory in place with only a log line.
   */
  test("a failed move is reported and nothing is written", async () => {
    mocks.readConfigFile.mockResolvedValue(config());
    mocks.moveDirectory.mockRejectedValue(
      new Error("destination is not empty"),
    );

    const store = await freshStore();
    await store.load();

    await store.changeThemesDirectory("D:\\themes");

    expect(mocks.toastError).toHaveBeenCalled();
    expect(store.settingsStore.config?.themes_directory).toBe(
      "C:\\Users\\test\\AppData\\Roaming\\dwall\\themes",
    );
    expect(mocks.writeConfigFile).not.toHaveBeenCalled();
  });

  /**
   * Picking a folder is not "save the whole form": an unrelated draft edit must stay
   * out of the file (and dirty) while the new directory is persisted immediately.
   */
  test("moving the themes directory does not commit unrelated unsaved edits", async () => {
    mocks.readConfigFile.mockResolvedValue(config());
    mocks.moveDirectory.mockResolvedValue(undefined);
    mocks.writeConfigFile.mockResolvedValue(undefined);

    const store = await freshStore();
    await store.load();
    store.patch({ interval: 30 });

    await store.changeThemesDirectory("D:\\themes");

    const written = mocks.writeConfigFile.mock.calls[0][0] as Config;
    expect(written.interval).toBe(15);
    expect(written.themes_directory).toBe("D:\\themes");
    expect(store.settingsStore.config?.interval).toBe(30);
    expect(store.settingsStore.saved?.interval).toBe(15);
    expect(store.isConfigDirty(store.settingsStore)).toBe(true);
  });

  /**
   * Two moves copy from the same source: the first removes it, the second fails after
   * its copy is already in place, and the rollback cannot succeed either.
   */
  test("a second move is refused while the first is still running", async () => {
    mocks.readConfigFile.mockResolvedValue(config());
    let release: (() => void) | undefined;
    mocks.moveDirectory.mockReturnValue(
      new Promise<void>((resolve) => {
        release = resolve;
      }),
    );
    mocks.writeConfigFile.mockResolvedValue(undefined);

    const store = await freshStore();
    await store.load();

    const first = store.changeThemesDirectory("D:\\themes");
    flush();
    expect(store.settingsStore.movingDirectory).toBe(true);

    await store.changeThemesDirectory("E:\\themes");
    expect(mocks.moveDirectory).toHaveBeenCalledTimes(1);

    release?.();
    await first;
    flush();

    expect(mocks.moveDirectory).toHaveBeenCalledTimes(1);
    expect(mocks.moveDirectory).toHaveBeenCalledWith(
      "C:\\Users\\test\\AppData\\Roaming\\dwall\\themes",
      "D:\\themes",
    );
    expect(store.settingsStore.movingDirectory).toBe(false);
  });

  test("a save during a directory move is not dropped and the move's path wins", async () => {
    mocks.readConfigFile.mockResolvedValue(config());
    let release: (() => void) | undefined;
    mocks.moveDirectory.mockReturnValue(
      new Promise<void>((resolve) => {
        release = resolve;
      }),
    );
    mocks.writeConfigFile.mockResolvedValue(undefined);

    const store = await freshStore();
    await store.load();
    store.patch({ interval: 30 });
    flush();

    const moving = store.changeThemesDirectory("D:\\themes");
    flush();
    expect(store.settingsStore.movingDirectory).toBe(true);
    await expect(store.save()).resolves.toBe(true);
    expect(mocks.writeConfigFile).toHaveBeenCalledTimes(1);
    const duringMove = mocks.writeConfigFile.mock.calls[0][0] as Config;
    expect(duringMove.interval).toBe(30);
    expect(duringMove.themes_directory).toBe(
      "C:\\Users\\test\\AppData\\Roaming\\dwall\\themes",
    );

    release?.();
    await moving;
    flush();

    // The move persists its new path after the save; its snapshot carries the saved
    // interval and overwrites the old directory the save still saw.
    expect(mocks.writeConfigFile).toHaveBeenCalledTimes(2);
    const afterMove = mocks.writeConfigFile.mock.calls[1][0] as Config;
    expect(afterMove.themes_directory).toBe("D:\\themes");
    expect(afterMove.interval).toBe(30);
    expect(store.settingsStore.saved?.themes_directory).toBe("D:\\themes");
    expect(store.settingsStore.saved?.interval).toBe(30);
    expect(store.isConfigDirty(store.settingsStore)).toBe(false);
  });

  test("a failed save moves the themes directory back", async () => {
    mocks.readConfigFile.mockResolvedValue(config());
    mocks.moveDirectory.mockResolvedValue(undefined);
    mocks.writeConfigFile.mockRejectedValue(new Error("read-only file"));

    const store = await freshStore();
    await store.load();

    await store.changeThemesDirectory("D:\\themes");

    expect(mocks.moveDirectory).toHaveBeenNthCalledWith(
      1,
      "C:\\Users\\test\\AppData\\Roaming\\dwall\\themes",
      "D:\\themes",
    );
    expect(mocks.moveDirectory).toHaveBeenNthCalledWith(
      2,
      "D:\\themes",
      "C:\\Users\\test\\AppData\\Roaming\\dwall\\themes",
    );
    expect(store.settingsStore.config?.themes_directory).toBe(
      "C:\\Users\\test\\AppData\\Roaming\\dwall\\themes",
    );
  });
});
