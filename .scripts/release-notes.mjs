#!/usr/bin/env node
// Resolves the hand-written changelog for a version and renders the release body.
//
// Every version published by publish.yml has an entry at changelogs/<version>.md.
// That file is the single source of the GitHub release body and, through
// latest.json, the release notes the settings window shows. Missing or empty notes
// fail the release before a branch is pushed; there is no commit-generated fallback.
//
// Usage:
//   node .scripts/release-notes.mjs <version>          Print the release body
//   node .scripts/release-notes.mjs --check <version>  Validate the entry and print OK

import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

import { parse } from "./check-version-bump.mjs";

const CHANGELOG_DIRECTORY = "changelogs";
const REPOSITORY_ROOT = path.resolve(
  fileURLToPath(new URL("..", import.meta.url)),
);
const USAGE = "usage: release-notes.mjs <version> | --check <version>";

/** Path of the changelog entry for `version`; a version is required, not a tag. */
export const releaseNotesPath = (version, root = REPOSITORY_ROOT) =>
  path.join(root, CHANGELOG_DIRECTORY, `${version}.md`);

/**
 * Reads the entry for `version`.
 *
 * The version is validated before it becomes a path, and the file must exist and hold
 * more than whitespace: an empty file would otherwise publish a release with no notes.
 * Errors name the file to add so a release operator can act on the failure.
 */
export const readReleaseNotes = (version, root = REPOSITORY_ROOT) => {
  if (parse(version) === null) {
    throw new Error(
      `"${version}" is not a version; use the version from package.json`,
    );
  }

  const file = releaseNotesPath(version, root);
  let content;
  try {
    content = readFileSync(file, "utf8");
  } catch (error) {
    if (
      error &&
      typeof error === "object" &&
      "code" in error &&
      error.code === "ENOENT"
    ) {
      throw new Error(
        `No release notes for ${version}: add changelogs/${version}.md before dispatching the release`,
      );
    }
    throw error;
  }

  const notes = content.replace(/\r\n?/g, "\n").trim();
  if (notes === "") {
    throw new Error(
      `Release notes for ${version} are empty: write changelogs/${version}.md before dispatching the release`,
    );
  }
  return notes;
};

/**
 * Renders the body for a release: the entry followed by the asset list every release
 * carries. The footer is generated here so an entry never has to repeat asset names by
 * hand (and cannot drift from the names the workflow actually uploads).
 */
export const renderReleaseBody = (version, notes) => {
  if (parse(version) === null) {
    throw new Error(
      `"${version}" is not a version; use the version from package.json`,
    );
  }
  const written = notes.replace(/\r\n?/g, "\n").trim();
  if (written === "") {
    throw new Error(`Release notes for ${version} are empty`);
  }

  return [
    written,
    "",
    "### Downloads",
    "",
    `- \`Dwall.Settings_${version}_x64-setup.exe\` — settings window, with the daemon bundled in`,
    `- \`Dwall_${version}_x64-daemon.zip\` — the daemon alone: portable, headless, no WebView2 (see \`docs/headless.md\`)`,
    "",
    "The daemon archive is listed with its `.sha256`; the installer is covered by the updater signature, and the updater metadata is `latest.json`.",
  ].join("\n");
};

/** The complete release body for `version` from its committed changelog entry. */
export const releaseBody = (version, root = REPOSITORY_ROOT) =>
  renderReleaseBody(version, readReleaseNotes(version, root));

const main = (args) => {
  const check = args[0] === "--check";
  const version = check ? args[1] : args[0];
  if (!version || args.length !== (check ? 2 : 1)) {
    console.error(USAGE);
    return 2;
  }

  try {
    if (check) {
      readReleaseNotes(version);
      console.log(`release notes OK: ${CHANGELOG_DIRECTORY}/${version}.md`);
    } else {
      process.stdout.write(`${releaseBody(version)}\n`);
    }
    return 0;
  } catch (error) {
    console.error(
      `::error::${error instanceof Error ? error.message : String(error)}`,
    );
    return 1;
  }
};

if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(process.argv[1]).href
) {
  process.exit(main(process.argv.slice(2)));
}
