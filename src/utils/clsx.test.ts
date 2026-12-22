import { describe, expect, test } from "vitest";

import { clsx } from "./clsx";

describe("clsx", () => {
  /// `cn` used to read the custom `text-*` sizes as text colours, so a size next to a
  /// colour was dropped and the element fell back to 16px.
  test("keeps a type-scale size next to a text colour", () => {
    expect(clsx("text-body-sm", "text-muted-foreground")).toBe(
      "text-body-sm text-muted-foreground",
    );
    expect(clsx("text-caption", "text-warning")).toBe(
      "text-caption text-warning",
    );
  });

  test("merges conflicting type sizes and leaves colours alone", () => {
    expect(clsx("text-body", "text-body-sm")).toBe("text-body-sm");
    expect(clsx("text-red-500", "text-blue-500")).toBe("text-blue-500");
    expect(clsx("text-red-500", "text-body")).toBe("text-red-500 text-body");
  });
});
