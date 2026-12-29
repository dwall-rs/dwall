import { flush } from "solid-js";
import { beforeEach, describe, expect, test, vi } from "vitest";

import type { Config } from "@/models/config";

const mocks = vi.hoisted(() => ({
  resolveMonitorThemes: vi.fn(),
  applyWallpaperMode: vi.fn(),
  availableThemeIds: vi.fn((): string[] => ["Sunrise"]),
  settingsStore: {
    config: null as Config | null,
    saved: null as Config | null,
  },
}));

vi.mock("@/ipc", () => ({
  resolveMonitorThemes: mocks.resolveMonitorThemes,
}));
vi.mock("@neut/ui/components/toast", () => ({
  toast: { error: vi.fn(), success: vi.fn(), info: vi.fn() },
}));
vi.mock("@/i18n", () => ({ t: (key: string) => key }));
vi.mock("./catalog.store", () => ({
  catalogStore: {
    monitors: [
      { device_path: "MON", friendly_name: "Display", position_index: 0 },
    ],
    themes: [],
  },
}));
vi.mock("./catalog.selectors", () => ({
  availableThemes: () => [
    { id: "Sunrise", name: "Sunrise", needsDownload: false },
  ],
  availableThemeIds: mocks.availableThemeIds,
}));
vi.mock("./engine.store", () => ({ engineStore: { running: true } }));
vi.mock("./settings.store", () => ({
  applyWallpaperMode: mocks.applyWallpaperMode,
  settingsStore: mocks.settingsStore,
}));

const fixedConfig = (theme: string | null): Config =>
  ({
    wallpaper_mode: {
      mode: "fixed",
      monitor_specific_wallpapers: theme === null ? {} : theme,
    },
  }) as Config;

async function freshFixedStore() {
  vi.resetModules();

  return await import("./fixed.store");
}

beforeEach(() => {
  vi.clearAllMocks();
  mocks.availableThemeIds.mockReturnValue(["Sunrise"]);
  mocks.settingsStore.config = fixedConfig("Sunrise");
  mocks.settingsStore.saved = fixedConfig("Sunrise");
  mocks.resolveMonitorThemes.mockImplementation(async (mode: unknown) => ({
    unified: true,
    themes: [
      { monitorId: "all", themeId: "Sunrise" },
      { monitorId: "MON", themeId: "Sunrise" },
    ],
    configured: ["all", "MON"],
    mode,
  }));
});

describe("fixed store: a stopped engine", () => {
  test("the stop notification clears the resolved mapping and the draft", async () => {
    const store = await freshFixedStore();
    await store.syncFromConfig(mocks.settingsStore.config);
    expect(store.isConfiguredTheme("all")).toBe(true);

    // A stop clears wallpaper_mode in the file; the settings store fires the
    // notification after mirroring that into its snapshot.
    const { syncStoppedSettings } = await import("./settings-refresh");
    syncStoppedSettings();
    flush();

    expect(store.fixedStore.configThemes).toEqual({});
    expect(store.fixedStore.monitorThemes).toEqual({});
    expect(
      store.isConfiguredTheme("all"),
      "a cleared configuration is not a configured theme",
    ).toBe(false);
  });

  test("an empty mapping in the loaded config is not read as the stale resolved one", async () => {
    const store = await freshFixedStore();
    await store.syncFromConfig(mocks.settingsStore.config);
    expect(store.isConfiguredTheme("all")).toBe(true);

    // What the window sees after the stop command wrote the file, without the
    // in-memory stop notification (for example a reload that raced the command).
    mocks.settingsStore.config = fixedConfig(null);
    mocks.settingsStore.saved = fixedConfig(null);

    expect(store.isConfiguredTheme("all")).toBe(false);
    expect(store.isApplied("all")).toBe(false);
  });
});

describe("fixed store: live state versus the draft", () => {
  test("previewing another theme keeps the live theme applied and exposes the draft", async () => {
    const store = await freshFixedStore();
    await store.syncFromConfig(mocks.settingsStore.config);
    flush();

    store.setMonitorTheme("all", "Draft");
    flush();

    expect(store.isApplied("all"), "the live theme stays applied").toBe(true);
    expect(store.liveThemeForMon("all")).toBe("Sunrise");
    expect(store.themeForMon("all"), "the stage previews the draft").toBe(
      "Draft",
    );
    expect(store.isDraftDirty("all")).toBe(true);

    store.discardFixed();
    flush();

    expect(store.fixedStore.monitorThemes).toEqual({ all: "Sunrise" });
    expect(store.isDraftDirty("all")).toBe(false);
    expect(store.liveThemeForMon("all")).toBe("Sunrise");
  });

  test("applying a draft writes it while the old mapping stays live until accepted", async () => {
    mocks.availableThemeIds.mockReturnValue(["Sunrise", "Draft"]);
    const appliedMode = {
      mode: "fixed" as const,
      monitor_specific_wallpapers: "Draft",
    };
    mocks.resolveMonitorThemes.mockImplementation(
      async (
        mode: unknown,
        _monitors: string[],
        change?: { themeId: string },
      ) => ({
        unified: true,
        themes: [
          { monitorId: "all", themeId: change?.themeId ?? "Sunrise" },
          { monitorId: "MON", themeId: change?.themeId ?? "Sunrise" },
        ],
        configured: ["all", "MON"],
        mode: change ? appliedMode : mode,
      }),
    );
    const store = await freshFixedStore();
    await store.syncFromConfig(mocks.settingsStore.config);
    flush();
    store.setMonitorTheme("all", "Draft");
    flush();

    await store.applyScope("all");
    flush();

    expect(mocks.resolveMonitorThemes).toHaveBeenLastCalledWith(
      mocks.settingsStore.config?.wallpaper_mode,
      ["MON"],
      {
        monitorId: "all",
        themeId: "Draft",
        unified: true,
        applied: false,
      },
    );
    // The mode the resolver produced for the Draft change is what reached the
    // daemon; asserting only the call count would accept the unchanged mode.
    expect(mocks.applyWallpaperMode).toHaveBeenCalledWith(appliedMode);
    expect(store.liveThemeForMon("all")).toBe("Draft");
  });

  test("an apply with no selected or saved theme does nothing", async () => {
    // The stage previews the first installed theme, but a view that says "no theme
    // selected" must not silently apply that preview.
    mocks.availableThemeIds.mockReturnValue(["Sunrise", "Draft"]);
    const empty = fixedConfig(null);
    mocks.settingsStore.config = empty;
    mocks.settingsStore.saved = empty;
    mocks.resolveMonitorThemes.mockResolvedValue({
      unified: false,
      themes: [],
      configured: [],
      mode: empty.wallpaper_mode,
    });
    const store = await freshFixedStore();
    await store.syncFromConfig(empty);
    flush();
    mocks.resolveMonitorThemes.mockClear();

    await store.applyScope("all");

    expect(mocks.resolveMonitorThemes).not.toHaveBeenCalled();
    expect(mocks.applyWallpaperMode).not.toHaveBeenCalled();
  });

  test("an apply uses the theme the view displays, not a different draft", async () => {
    mocks.availableThemeIds.mockReturnValue(["Sunrise", "Draft"]);
    mocks.resolveMonitorThemes.mockImplementation(
      async (
        mode: unknown,
        _monitors: string[],
        change?: { themeId: string },
      ) => ({
        unified: true,
        themes: [
          { monitorId: "all", themeId: change?.themeId ?? "Sunrise" },
          { monitorId: "MON", themeId: change?.themeId ?? "Sunrise" },
        ],
        configured: ["all", "MON"],
        mode: change
          ? {
              mode: "fixed" as const,
              monitor_specific_wallpapers: change.themeId,
            }
          : mode,
      }),
    );
    const store = await freshFixedStore();
    await store.syncFromConfig(mocks.settingsStore.config);
    flush();
    store.setMonitorTheme("all", "Draft");
    flush();

    // The Displays card still shows the live Sunrise theme; its Apply button must
    // commit Sunrise, leaving the Draft preview for the stage to apply.
    await store.applyScope("all", "Sunrise");
    flush();

    expect(mocks.resolveMonitorThemes).toHaveBeenLastCalledWith(
      mocks.settingsStore.config?.wallpaper_mode,
      ["MON"],
      {
        monitorId: "all",
        themeId: "Sunrise",
        unified: true,
        applied: false,
      },
    );
    expect(mocks.applyWallpaperMode).toHaveBeenLastCalledWith({
      mode: "fixed",
      monitor_specific_wallpapers: "Sunrise",
    });
    expect(store.liveThemeForMon("all")).toBe("Sunrise");
    expect(store.isDraftDirty("all")).toBe(true);
  });

  test("stopping a single monitor never becomes a stop-all request", async () => {
    const store = await freshFixedStore();
    await store.syncFromConfig(mocks.settingsStore.config);
    flush();

    await store.stopScope("MON");

    expect(mocks.resolveMonitorThemes).toHaveBeenLastCalledWith(
      mocks.settingsStore.config?.wallpaper_mode,
      ["MON"],
      {
        monitorId: "MON",
        themeId: "Sunrise",
        unified: false,
        applied: true,
      },
    );
  });

  test("a fixed draft can be discarded against a random configuration", async () => {
    const random = {
      wallpaper_mode: { mode: "random", pool: ["Sunrise"] },
    } as Config;
    mocks.settingsStore.config = random;
    mocks.settingsStore.saved = random;
    const store = await freshFixedStore();

    store.setMonitorTheme("all", "Sunrise");
    flush();
    expect(store.isApplied("all")).toBe(false);
    expect(store.isDraftDirty("all")).toBe(true);

    store.discardFixed();
    flush();
    expect(store.fixedStore.monitorThemes).toEqual({});
    expect(store.fixedStore.allUnified).toBe(true);
    expect(store.isDraftDirty("all")).toBe(false);
  });

  test("an empty fixed configuration opens as an empty unified draft, not a dirty selection", async () => {
    const empty = fixedConfig(null);
    mocks.settingsStore.config = empty;
    mocks.settingsStore.saved = empty;
    mocks.resolveMonitorThemes.mockResolvedValue({
      unified: false,
      themes: [],
      configured: [],
      mode: empty.wallpaper_mode,
    });
    const store = await freshFixedStore();

    await store.syncFromConfig(empty);
    flush();

    expect(store.fixedStore.allUnified).toBe(true);
    expect(store.fixedStore.monitorThemes).toEqual({});
    expect(store.isDraftDirty("all")).toBe(false);
    expect(store.isApplied("all")).toBe(false);
  });

  test("a hand-edited empty theme id is treated as an empty mapping", async () => {
    const empty = fixedConfig("");
    mocks.settingsStore.config = empty;
    mocks.settingsStore.saved = empty;
    mocks.resolveMonitorThemes.mockResolvedValue({
      unified: true,
      themes: [
        { monitorId: "all", themeId: "" },
        { monitorId: "MON", themeId: "" },
      ],
      configured: ["all", "MON"],
      mode: empty.wallpaper_mode,
    });
    const store = await freshFixedStore();

    await store.syncFromConfig(empty);
    flush();

    expect(store.fixedStore.allUnified).toBe(true);
    expect(store.fixedStore.monitorThemes).toEqual({});
    expect(store.isConfiguredTheme("all")).toBe(false);
    expect(store.liveThemeForMon("all")).toBeUndefined();
    expect(store.isDraftDirty("all")).toBe(false);
  });

  test("discarding a per-monitor draft keeps the monitor being edited", async () => {
    const catalog = await import("./catalog.store");
    const originalMonitors = [...catalog.catalogStore.monitors];
    catalog.catalogStore.monitors.push({
      device_path: "MON2",
      friendly_name: "Second display",
      position_index: 1,
    } as (typeof catalog.catalogStore.monitors)[number]);
    try {
      const individual = {
        wallpaper_mode: {
          mode: "fixed",
          monitor_specific_wallpapers: { MON: "Sunrise", MON2: "Sunrise" },
        },
      } as unknown as Config;
      mocks.settingsStore.config = individual;
      mocks.settingsStore.saved = individual;
      mocks.resolveMonitorThemes.mockResolvedValue({
        unified: false,
        themes: [
          { monitorId: "all", themeId: "Sunrise" },
          { monitorId: "MON", themeId: "Sunrise" },
          { monitorId: "MON2", themeId: "Sunrise" },
        ],
        configured: ["MON", "MON2"],
        mode: individual.wallpaper_mode,
      });
      const store = await freshFixedStore();
      await store.syncFromConfig(individual);
      flush();

      store.selectMon("MON2");
      store.setMonitorTheme("MON2", "Draft");
      flush();
      expect(store.fixedStore.curMon).toBe("MON2");

      store.discardFixed();
      flush();

      expect(
        store.fixedStore.curMon,
        "discarding must not move the edited scope",
      ).toBe("MON2");
      expect(store.fixedStore.monitorThemes).toEqual({
        MON: "Sunrise",
        MON2: "Sunrise",
      });
    } finally {
      catalog.catalogStore.monitors.splice(
        0,
        catalog.catalogStore.monitors.length,
        ...originalMonitors,
      );
    }
  });

  test("stopping the last valid monitor drops empty theme ids before writing", async () => {
    const mixed = {
      wallpaper_mode: {
        mode: "fixed",
        monitor_specific_wallpapers: { MON: "", GHOST: "Sunrise" },
      },
    } as unknown as Config;
    mocks.settingsStore.config = mixed;
    mocks.settingsStore.saved = mixed;
    mocks.availableThemeIds.mockReturnValue(["Sunrise"]);
    mocks.resolveMonitorThemes.mockResolvedValueOnce({
      unified: false,
      themes: [
        { monitorId: "all", themeId: "Sunrise" },
        { monitorId: "MON", themeId: "" },
        { monitorId: "GHOST", themeId: "Sunrise" },
      ],
      configured: ["MON", "GHOST"],
      mode: mixed.wallpaper_mode,
    });
    const store = await freshFixedStore();
    await store.syncFromConfig(mixed);
    flush();
    expect(store.isConfiguredTheme("GHOST")).toBe(true);

    // Stopping GHOST leaves only the hand-edited empty MON entry behind; that is no
    // mapping at all, and the empty id must not be written back or shown as live.
    mocks.resolveMonitorThemes.mockResolvedValueOnce({
      unified: false,
      themes: [
        { monitorId: "all", themeId: "" },
        { monitorId: "MON", themeId: "" },
      ],
      configured: ["MON"],
      mode: {
        mode: "fixed",
        monitor_specific_wallpapers: { MON: "" } as Record<string, string>,
      },
    });
    await store.stopScope("GHOST");
    flush();

    expect(mocks.applyWallpaperMode).toHaveBeenLastCalledWith({
      mode: "fixed",
      monitor_specific_wallpapers: {},
    });
    expect(store.fixedStore.configThemes).toEqual({});
    expect(store.fixedStore.configUnified).toBe(false);
    expect(store.isConfiguredTheme("GHOST")).toBe(false);
    expect(store.liveThemeForMon("GHOST")).toBeUndefined();
  });

  test("discarding a scope leaves other monitors' pending picks alone", async () => {
    const catalog = await import("./catalog.store");
    const originalMonitors = [...catalog.catalogStore.monitors];
    catalog.catalogStore.monitors.push({
      device_path: "MON2",
      friendly_name: "Second display",
      position_index: 1,
    } as (typeof catalog.catalogStore.monitors)[number]);
    try {
      const individual = {
        wallpaper_mode: {
          mode: "fixed",
          monitor_specific_wallpapers: { MON: "Sunrise", MON2: "Sunrise" },
        },
      } as unknown as Config;
      mocks.settingsStore.config = individual;
      mocks.settingsStore.saved = individual;
      mocks.resolveMonitorThemes.mockResolvedValue({
        unified: false,
        themes: [
          { monitorId: "all", themeId: "Sunrise" },
          { monitorId: "MON", themeId: "Sunrise" },
          { monitorId: "MON2", themeId: "Sunrise" },
        ],
        configured: ["MON", "MON2"],
        mode: individual.wallpaper_mode,
      });
      const store = await freshFixedStore();
      await store.syncFromConfig(individual);
      flush();

      store.selectMon("MON");
      store.setMonitorTheme("MON", "Draft");
      store.setMonitorTheme("MON2", "Draft2");
      flush();

      store.discardScope("MON");
      flush();

      expect(store.fixedStore.monitorThemes).toEqual({
        MON: "Sunrise",
        MON2: "Draft2",
      });
      expect(store.fixedStore.curMon).toBe("MON");
      expect(store.isDraftDirty("MON")).toBe(false);
      expect(store.isDraftDirty("MON2")).toBe(true);
    } finally {
      catalog.catalogStore.monitors.splice(
        0,
        catalog.catalogStore.monitors.length,
        ...originalMonitors,
      );
    }
  });

  test("discarding a unified scope drops stale per-monitor picks from a shape toggle", async () => {
    const unified = fixedConfig("Sunrise");
    mocks.settingsStore.config = unified;
    mocks.settingsStore.saved = unified;
    mocks.resolveMonitorThemes.mockResolvedValue({
      unified: true,
      themes: [
        { monitorId: "all", themeId: "Sunrise" },
        { monitorId: "MON", themeId: "Sunrise" },
      ],
      configured: ["all", "MON"],
      mode: unified.wallpaper_mode,
    });
    const store = await freshFixedStore();
    await store.syncFromConfig(unified);
    flush();

    // Toggle the shape off, pick a per-monitor draft, toggle back and pick a unified
    // draft; the per-monitor pick is stale once the baseline is unified again.
    store.toggleUnified();
    store.setMonitorTheme("MON", "Draft");
    flush();
    store.toggleUnified();
    store.setMonitorTheme("all", "Draft2");
    flush();
    expect(store.fixedStore.monitorThemes).toEqual({
      all: "Draft2",
      MON: "Draft",
    });

    store.discardScope("all");
    flush();

    expect(store.fixedStore.monitorThemes).toEqual({ all: "Sunrise" });
    expect(store.fixedStore.allUnified).toBe(true);
    expect(store.isDraftDirty("all")).toBe(false);
  });

  test("normalizing a partial empty mapping keeps the valid monitors", async () => {
    const mixed = {
      wallpaper_mode: {
        mode: "fixed",
        monitor_specific_wallpapers: {
          MON: "",
          GHOST: "Sunrise",
          KEEP: "Sunrise",
        },
      },
    } as unknown as Config;
    mocks.settingsStore.config = mixed;
    mocks.settingsStore.saved = mixed;
    mocks.resolveMonitorThemes.mockResolvedValueOnce({
      unified: false,
      themes: [
        { monitorId: "all", themeId: "Sunrise" },
        { monitorId: "MON", themeId: "" },
        { monitorId: "GHOST", themeId: "Sunrise" },
        { monitorId: "KEEP", themeId: "Sunrise" },
      ],
      configured: ["MON", "GHOST", "KEEP"],
      mode: mixed.wallpaper_mode,
    });
    const store = await freshFixedStore();
    await store.syncFromConfig(mixed);
    flush();

    // Stopping GHOST leaves the empty MON sibling and the valid KEEP monitor behind:
    // only the empty id is dropped from the mode and the resolved map.
    mocks.resolveMonitorThemes.mockResolvedValueOnce({
      unified: false,
      themes: [
        { monitorId: "all", themeId: "Sunrise" },
        { monitorId: "MON", themeId: "" },
        { monitorId: "KEEP", themeId: "Sunrise" },
      ],
      configured: ["MON", "KEEP"],
      mode: {
        mode: "fixed",
        monitor_specific_wallpapers: {
          MON: "",
          KEEP: "Sunrise",
        } as Record<string, string>,
      },
    });
    await store.stopScope("GHOST");
    flush();

    expect(mocks.applyWallpaperMode).toHaveBeenLastCalledWith({
      mode: "fixed",
      monitor_specific_wallpapers: { KEEP: "Sunrise" },
    });
    expect(store.fixedStore.configThemes).toEqual({
      all: "Sunrise",
      KEEP: "Sunrise",
    });
    expect(store.isConfiguredTheme("MON")).toBe(false);
  });
});
