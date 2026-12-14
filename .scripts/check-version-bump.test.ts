import { spawnSync } from "node:child_process";
import path from "node:path";

import { describe, expect, test } from "vitest";

import { compare, parse, refusal } from "./check-version-bump.mjs";

/**
 * Runs the script the way publish.yml does.
 *
 * Importing it only exercises the exported functions. The entry point decides whether
 * they run at all, and it once compared the wrong URL and exited 0 for every input — so
 * the guard has to be tested as a process, not only as a module.
 */
const run = (...args: string[]) => {
  const result = spawnSync(
    process.execPath,
    [
      path.resolve(import.meta.dirname, "check-version-bump.mjs"),
      ...args,
    ],
    { encoding: "utf8" },
  );
  return { code: result.status, output: `${result.stdout}${result.stderr}` };
};

// The channel rule publish.yml enforces before it writes a version. Each case is a
// transition npm actually produced, or one this guard exists to refuse.
describe("compare", () => {
  test("a bare version outranks any pre-release of it", () => {
    expect(compare(parse("0.3.0"), parse("0.3.0-beta.6"))).toBeGreaterThan(0);
    expect(compare(parse("0.3.0-beta.6"), parse("0.3.0"))).toBeLessThan(0);
  });

  test("pre-release identifiers compare numerically where they are numbers", () => {
    expect(
      compare(parse("0.3.0-beta.10"), parse("0.3.0-beta.6")),
    ).toBeGreaterThan(0);
    expect(compare(parse("0.3.0-beta.0"), parse("0.3.0-beta.0"))).toBe(0);
  });

  test("a numeric identifier sorts below an alphanumeric one", () => {
    expect(compare(parse("0.3.0-1"), parse("0.3.0-alpha"))).toBeLessThan(0);
  });
});

const allowed = (current, next, bump, channel) =>
  refusal(current, next, bump, channel) === null;

describe("as a process", () => {
  test("approves a transition and says why", () => {
    const { code, output } = run(
      "0.3.0-beta.6",
      "0.3.0-beta.7",
      "prerelease",
      "beta",
    );
    expect(code).toBe(0);
    expect(output).toContain("is allowed");
  });

  test("refuses the downgrade a --preid switch produces", () => {
    const { code, output } = run(
      "0.3.0-beta.5",
      "0.3.0-alpha.0",
      "prerelease",
      "alpha",
    );
    expect(code).toBe(1);
    expect(output).toContain("backwards");
  });

  test("refuses a pre-release of a base that has not shipped", () => {
    const { code, output } = run(
      "0.3.0-beta.7",
      "0.3.1-beta.0",
      "prepatch",
      "beta",
    );
    expect(code).toBe(1);
    expect(output).toContain("has not been released yet");
  });

  test("approves starting a new line once the base before it has shipped", () => {
    const { code, output } = run("0.3.0", "0.3.1-beta.0", "prepatch", "beta");
    expect(code).toBe(0);
    expect(output).toContain("is allowed");
  });

  test("refuses an incomplete call rather than guessing", () => {
    expect(run("0.3.0").code).toBe(2);
  });
});

describe("refusal", () => {
  test("a pre-release continues its own base", () => {
    expect(allowed("0.3.0-beta.6", "0.3.0-beta.7", "prerelease", "beta")).toBe(
      true,
    );
    expect(allowed("0.3.0-beta.6", "0.3.0-beta.10", "prerelease", "beta")).toBe(
      true,
    );
  });

  test("the release a pre-release was waiting for is allowed", () => {
    expect(allowed("0.3.0-beta.6", "0.3.0", "patch", "stable")).toBe(true);
  });

  test("a pre-release of another base is refused until the base before it ships", () => {
    // The base a pre-release would follow is the one in package.json, and
    // `update-main-version` fast-forwards main to a release's version, so a pre-release
    // `current` means its base never shipped.
    for (const [current, next, bump] of [
      ["0.3.0-beta.6", "0.3.1-beta.0", "prepatch"],
      ["0.3.0-beta.6", "0.3.1-beta.0", "prerelease"],
      ["0.3.0-beta.6", "0.4.0-alpha.0", "preminor"],
    ]) {
      expect(allowed(current, next, bump, "beta")).toBe(false);
    }
  });

  test("a new line may start once the base is released", () => {
    // A pre-release is not an upgrade path from the stable channel; it only has to sit
    // after a build that was actually released.
    for (const [next, bump, channel] of [
      ["0.3.1-beta.0", "prepatch", "beta"],
      ["0.3.1-beta.0", "prerelease", "beta"],
      ["0.4.0-alpha.0", "preminor", "alpha"],
    ]) {
      expect(allowed("0.3.0", next, bump, channel)).toBe(true);
    }
  });

  test("the version may not move backwards, which a --preid switch does", () => {
    // What produced the 0.3.0-alpha.0 release that deleted v0.3.0-beta.5.
    const reason = refusal(
      "0.3.0-beta.5",
      "0.3.0-alpha.0",
      "prerelease",
      "alpha",
    );
    expect(reason).toContain("backwards");
    expect(allowed("0.3.0-beta.6", "0.3.0-beta.6", "prerelease", "beta")).toBe(
      false,
    );
  });

  test("a resolving bump never continues the line it is already on", () => {
    // Only `prerelease` continues a pre-release line. The others resolve or move the
    // base: `patch` and `minor` both produce the stable 0.3.0, and `major` 1.0.0.
    for (const bump of ["patch", "minor", "major"]) {
      expect(allowed("0.3.0-beta.6", "0.3.0-beta.7", bump, "beta")).toBe(false);
    }
    // And with a resolving bump, a pre-release of the next base starts a new line,
    // which is only allowed once the current base has shipped.
    expect(allowed("0.3.0-beta.6", "0.3.1-beta.0", "prepatch", "beta")).toBe(false);
  });

  test("the stable channel cannot produce a pre-release", () => {
    expect(
      allowed("0.3.0-beta.6", "0.3.0-beta.7", "prerelease", "stable"),
    ).toBe(false);
  });

  test("ordinary stable bumps are untouched", () => {
    expect(allowed("0.3.0", "0.3.1", "patch", "stable")).toBe(true);
    expect(allowed("0.3.0", "0.4.0", "minor", "stable")).toBe(true);
    expect(allowed("0.3.0", "1.0.0", "major", "stable")).toBe(true);
  });

  test("a tag that is not a version is refused rather than guessed at", () => {
    expect(allowed("nightly", "0.3.1", "patch", "stable")).toBe(false);
    expect(allowed("0.3.0", "nightly", "patch", "stable")).toBe(false);
  });
});
