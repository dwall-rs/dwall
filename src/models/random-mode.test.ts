import { describe, expect, test } from "vitest";

import {
  isConfiguredPoolEmpty,
  isRandomCandidate,
  isTodaySelection,
  localDateKey,
  randomInactiveReason,
  todayDrawThemeId,
} from "./random-mode";

describe("localDateKey", () => {
  test("formats a local date as zero-padded YYYY-MM-DD", () => {
    expect(localDateKey(new Date(2026, 0, 5, 23, 59, 59))).toBe("2026-01-05");
    expect(localDateKey(new Date(2026, 11, 29, 0, 0, 0))).toBe("2026-12-29");
  });
});

describe("isTodaySelection", () => {
  test("accepts a draw made today with a theme id", () => {
    expect(
      isTodaySelection(
        { date: "2026-12-29", theme_id: "Big Sur" },
        "2026-12-29",
      ),
    ).toBe(true);
    expect(
      isTodaySelection({ date: localDateKey(), theme_id: "Big Sur" }),
    ).toBe(true);
  });

  test("rejects yesterday's draw and a draw with no theme id", () => {
    expect(
      isTodaySelection(
        { date: "2026-12-28", theme_id: "Big Sur" },
        "2026-12-29",
      ),
    ).toBe(false);
    expect(
      isTodaySelection({ date: "2026-12-29", theme_id: "" }, "2026-12-29"),
    ).toBe(false);
    expect(isTodaySelection(null, "2026-12-29")).toBe(false);
    expect(isTodaySelection(undefined, "2026-12-29")).toBe(false);
  });
});

describe("todayDrawThemeId", () => {
  test("returns the theme id only for a draw made today", () => {
    expect(
      todayDrawThemeId(
        { date: "2026-12-29", theme_id: "Big Sur" },
        "2026-12-29",
      ),
    ).toBe("Big Sur");
    expect(
      todayDrawThemeId(
        { date: "2026-12-28", theme_id: "Big Sur" },
        "2026-12-29",
      ),
    ).toBeNull();
    expect(
      todayDrawThemeId({ date: "2026-12-29", theme_id: "" }, "2026-12-29"),
    ).toBeNull();
    expect(todayDrawThemeId(null, "2026-12-29")).toBeNull();
    expect(
      todayDrawThemeId({ date: localDateKey(), theme_id: "Big Sur" }),
    ).toBe("Big Sur");
  });
});

describe("isConfiguredPoolEmpty", () => {
  test("only an explicitly empty random pool is empty", () => {
    expect(isConfiguredPoolEmpty({ mode: "random", pool: [] })).toBe(true);
    expect(isConfiguredPoolEmpty({ mode: "random", pool: ["Big Sur"] })).toBe(
      false,
    );
    expect(isConfiguredPoolEmpty({ mode: "random", pool: null })).toBe(false);
    expect(
      isConfiguredPoolEmpty({ mode: "fixed", monitor_specific_wallpapers: {} }),
    ).toBe(false);
    expect(isConfiguredPoolEmpty(null)).toBe(false);
    expect(isConfiguredPoolEmpty(undefined)).toBe(false);
  });
});

describe("isRandomCandidate", () => {
  const catalog = {
    catalogReady: true,
    knownIds: new Set(["Big Sur", "Catalina", "Missing"]),
    availableIds: new Set(["Big Sur", "Catalina"]),
  };

  test("a null pool accepts available themes and catalog-unknown themes", () => {
    expect(
      isRandomCandidate({ ...catalog, themeId: "Big Sur", pool: null }),
    ).toBe(true);
    expect(
      isRandomCandidate({ ...catalog, themeId: "Curated Legacy", pool: null }),
    ).toBe(true);
  });

  test("a ready catalog rejects a listed theme that is not installed", () => {
    expect(
      isRandomCandidate({ ...catalog, themeId: "Missing", pool: null }),
    ).toBe(false);
  });

  test("an explicit pool restricts the draw and still allows catalog-unknown themes", () => {
    expect(
      isRandomCandidate({
        ...catalog,
        themeId: "Catalina",
        pool: ["Catalina"],
      }),
    ).toBe(true);
    expect(
      isRandomCandidate({ ...catalog, themeId: "Big Sur", pool: ["Catalina"] }),
    ).toBe(false);
    expect(
      isRandomCandidate({
        ...catalog,
        themeId: "Curated Legacy",
        pool: ["Curated Legacy"],
      }),
    ).toBe(true);
    expect(
      isRandomCandidate({ ...catalog, themeId: "Big Sur", pool: [] }),
    ).toBe(false);
  });

  test("an unloaded catalog only enforces the raw pool", () => {
    const loading = {
      catalogReady: false,
      knownIds: new Set<string>(),
      availableIds: new Set<string>(),
    };
    expect(
      isRandomCandidate({ ...loading, themeId: "Big Sur", pool: null }),
    ).toBe(true);
    expect(
      isRandomCandidate({ ...loading, themeId: "Big Sur", pool: ["Catalina"] }),
    ).toBe(false);
    expect(
      isRandomCandidate({
        ...loading,
        themeId: "Catalina",
        pool: ["Catalina"],
      }),
    ).toBe(true);
  });
});

describe("randomInactiveReason", () => {
  const live = {
    applied: true,
    poolIsEmpty: false,
    engineChecked: true,
    engineRunning: true,
  };

  test("an unsaved mode or explicitly empty pool points at saving a pool", () => {
    expect(randomInactiveReason({ ...live, applied: false })).toBe("inactive");
    expect(randomInactiveReason({ ...live, poolIsEmpty: true })).toBe(
      "inactive",
    );
  });

  test("an unchecked engine status is still unknown, not stopped", () => {
    expect(randomInactiveReason({ ...live, engineChecked: false })).toBeNull();
    expect(
      randomInactiveReason({
        ...live,
        engineChecked: false,
        engineRunning: false,
      }),
    ).toBeNull();
  });

  test("a stopped engine points at starting it; a running one is live", () => {
    expect(randomInactiveReason({ ...live, engineRunning: false })).toBe(
      "stopped",
    );
    expect(randomInactiveReason(live)).toBeNull();
  });
});
