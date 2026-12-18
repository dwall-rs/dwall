import { describe, expect, test } from "vitest";

import { resourceValue } from "./resource";

describe("resourceValue", () => {
  test("returns the value of a healthy read", () => {
    const resource = (): string | undefined => "value";

    expect(resourceValue(resource)).toBe("value");
  });

  test("returns undefined instead of throwing when the read failed", () => {
    const resource = (): string | undefined => {
      throw new Error("boom");
    };

    expect(resourceValue(resource)).toBeUndefined();
  });
});
