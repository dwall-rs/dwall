/// <reference types="node" />
import { readFileSync } from "node:fs";

import { describe, expect, test } from "vitest";

import { TYPE_SCALE_TOKENS, clsx } from "./clsx";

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

  /// The wrapper's list and the stylesheet's tokens must move together: a size added
  /// to the CSS but not here is merged like a colour and silently falls back to 16px.
  test("the registered sizes are exactly the stylesheet's tokens", () => {
    const css = readFileSync(
      new URL("../styles/index.css", import.meta.url),
      "utf8",
    );
    const declared = [...css.matchAll(/--text-([a-z0-9-]+):/g)].map(
      (match) => match[1],
    );

    expect([...TYPE_SCALE_TOKENS].sort()).toEqual(declared.sort());
  });
});
