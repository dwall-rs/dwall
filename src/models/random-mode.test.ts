import { describe, expect, test } from "vitest";

import {
  isTodaySelection,
  localDateKey,
  randomInactiveReason,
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

describe("randomInactiveReason", () => {
  const live = {
    applied: true,
    savedCount: 2,
    catalogReady: true,
    engineChecked: true,
    engineRunning: true,
  };

  test("an unsaved or empty pool points at saving a pool", () => {
    expect(randomInactiveReason({ ...live, applied: false })).toBe("inactive");
    expect(randomInactiveReason({ ...live, savedCount: 0 })).toBe("inactive");
  });

  test("an unloaded catalog does not turn its empty filtered pool into an inactive mode", () => {
    expect(
      randomInactiveReason({
        ...live,
        savedCount: 0,
        catalogReady: false,
      }),
    ).toBeNull();
    expect(
      randomInactiveReason({
        ...live,
        savedCount: 0,
        catalogReady: false,
        engineRunning: false,
      }),
    ).toBe("stopped");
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
