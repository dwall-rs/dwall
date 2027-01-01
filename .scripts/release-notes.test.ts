import { spawnSync } from "node:child_process";
import {
  mkdirSync,
  mkdtempSync,
  readdirSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

import { afterEach, describe, expect, test } from "vitest";

import { parse } from "./check-version-bump.mjs";
import {
  readReleaseNotes,
  releaseBody,
  releaseNotesPath,
} from "./release-notes.mjs";

const repositoryRoot = path.resolve(import.meta.dirname, "..");
const temporaryRoots: string[] = [];

const scratch = () => {
  const root = mkdtempSync(path.join(tmpdir(), "dwall-release-notes-"));
  temporaryRoots.push(root);
  mkdirSync(path.join(root, "changelogs"));
  return root;
};

afterEach(() => {
  for (const root of temporaryRoots.splice(0)) {
    rmSync(root, { recursive: true, force: true });
  }
});

const run = (...args: string[]) =>
  spawnSync(
    process.execPath,
    [path.resolve(import.meta.dirname, "release-notes.mjs"), ...args],
    { encoding: "utf8", cwd: repositoryRoot },
  );

const footer = (version: string) =>
  [
    "### Downloads",
    "",
    `- \`Dwall.Settings_${version}_x64-setup.exe\` — settings window, with the daemon bundled in`,
    `- \`Dwall_${version}_x64-daemon.zip\` — the daemon alone: portable, headless, no WebView2 (see \`docs/headless.md\`)`,
    "",
    "The daemon archive is listed with its `.sha256`; the installer is covered by the updater signature, and the updater metadata is `latest.json`.",
  ].join("\n");

describe("release notes", () => {
  test("reads the entry for the version and appends its download list", () => {
    const root = scratch();
    writeFileSync(
      path.join(root, "changelogs", "0.3.0.md"),
      "## Highlights\n\n- A change.\n",
    );

    expect(releaseNotesPath("0.3.0", root)).toBe(
      path.join(root, "changelogs", "0.3.0.md"),
    );
    expect(releaseBody("0.3.0", root)).toBe(
      `## Highlights\n\n- A change.\n\n${footer("0.3.0")}`,
    );
  });

  test("normalizes CRLF and trims outer blank lines", () => {
    const root = scratch();
    writeFileSync(
      path.join(root, "changelogs", "0.3.0.md"),
      "\r\n\r\n## Highlights\r\n\r\n- A change.\r\n\r\n",
    );

    expect(readReleaseNotes("0.3.0", root)).toBe(
      "## Highlights\n\n- A change.",
    );
  });

  test("names the missing file a release operator has to add", () => {
    const root = scratch();

    expect(() => readReleaseNotes("0.3.0", root)).toThrow(
      /No release notes for 0\.3\.0: add changelogs\/0\.3\.0\.md/,
    );
  });

  test("rejects an empty entry and a tag instead of a version", () => {
    const root = scratch();
    writeFileSync(path.join(root, "changelogs", "0.3.0.md"), " \n\n");

    expect(() => readReleaseNotes("0.3.0", root)).toThrow(
      /Release notes for 0\.3\.0 are empty/,
    );
    expect(() => readReleaseNotes("v0.3.0", root)).toThrow(/not a version/);
  });

  test("every entry in changelogs is a version file and is not empty", () => {
    const entries = readdirSync(path.join(repositoryRoot, "changelogs"));
    const versions = entries.filter((name) => name !== "README.md");

    expect(versions.length).toBeGreaterThan(0);
    for (const name of versions) {
      expect(name.endsWith(".md")).toBe(true);
      const version = name.slice(0, -3);
      expect(parse(version)).not.toBeNull();
      expect(readReleaseNotes(version)).not.toBe("");
    }
  });

  test("the command prints the body for the upcoming 0.3.0 release", () => {
    const result = run("0.3.0");

    expect(result.status).toBe(0);
    expect(result.stdout).toBe(`${releaseBody("0.3.0")}\n`);
    expect(result.stdout).toContain("### Downloads");
  });

  test("--check validates the entry and a missing version fails with the file to add", () => {
    const ok = run("--check", "0.3.0");
    expect(ok.status).toBe(0);
    expect(ok.stdout).toContain("release notes OK: changelogs/0.3.0.md");

    const missing = run("--check", "99.99.99");
    expect(missing.status).toBe(1);
    expect(missing.stderr).toContain("No release notes for 99.99.99");
    expect(missing.stderr).toContain("changelogs/99.99.99.md");

    expect(run().status).toBe(2);
  });
});
