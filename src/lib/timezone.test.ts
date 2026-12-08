import { describe, expect, test } from "vitest";

import { usesGitcodeSource } from "./timezone";

describe("the update download host", () => {
  test("a Shanghai machine without a proxy or mirror reads GitCode", () => {
    expect(usesGitcodeSource("Asia/Shanghai", false)).toBe(true);
    expect(usesGitcodeSource(" asia/shanghai ", false)).toBe(true);
  });

  /**
   * A proxy or a mirror template is configured precisely because GitHub is reachable
   * through it, so the download must stay there: sending it to GitCode would ignore
   * the setting that made GitHub usable in the first place.
   */
  test("a configured proxy or mirror keeps the download on GitHub", () => {
    expect(usesGitcodeSource("Asia/Shanghai", true)).toBe(false);
  });

  test("every other zone, and a webview with no zone, keeps GitHub", () => {
    for (const zone of [null, "Europe/Berlin", "UTC", "Asia/Tokyo"]) {
      expect(usesGitcodeSource(zone, false)).toBe(false);
    }
  });
});
