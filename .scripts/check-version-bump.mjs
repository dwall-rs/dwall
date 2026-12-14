#!/usr/bin/env node
// Guards publish.yml's version bump against a transition the release channels forbid.
//
//   node .scripts/check-version-bump.mjs <current> <next> <bump_type> <release_channel>
//
// Exit 0 when the transition is allowed, 1 with a reason otherwise.
//
// The channel rule the client implements (see crates/dwall-settings/src/update.rs):
// a pre-release is only ever followed by another pre-release of *its own* base, or by
// the stable release of that base. A pre-release of a different base is a different
// line of development, and offering it drags people onto a build they never opted into.
//
// A pre-release is not an upgrade path from the stable channel; it exists for people who
// go looking for it. So the rule for *starting* a line is not "a newer base is
// reachable", it is that the base before it has shipped: 0.3.1 may not be pre-released
// until 0.3.0 is out, and once it is, both 0.3.1-beta.0 and 0.4.0-alpha.0 are fine.
//
// Two incidents made this necessary:
//
//   * 0.3.0-beta.5 + `prerelease --preid alpha` produced 0.3.0-alpha.0. npm drops the
//     existing identifier and restarts the new one at .0 when --preid changes, so the
//     version went *backwards*, and the release job then deleted v0.3.0-beta.5 as the
//     older pre-release it had become.
//   * `prepatch` on a pre-release produces 0.3.1-beta.0 while 0.3.0 is still
//     unreleased, opening a second line of development before the first one shipped.

import { pathToFileURL } from "node:url";

const USAGE =
  "usage: check-version-bump.mjs <current> <next> <bump_type> <release_channel>";

const parse = (text) => {
  const match = /^(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?$/.exec(text ?? "");
  if (!match) return null;
  return {
    major: Number(match[1]),
    minor: Number(match[2]),
    patch: Number(match[3]),
    pre: match[4] ?? null,
  };
};

/** semver 11: numeric identifiers compare numerically, and sort below alphanumerics. */
const comparePre = (a, b) => {
  if (a === null && b === null) return 0;
  // A bare version outranks any pre-release of it: 0.3.0 > 0.3.0-beta.6.
  if (a === null) return 1;
  if (b === null) return -1;

  const left = a.split(".");
  const right = b.split(".");
  for (let i = 0; i < Math.max(left.length, right.length); i++) {
    if (i >= left.length) return -1;
    if (i >= right.length) return 1;

    const numericLeft = /^\d+$/.test(left[i]) ? Number(left[i]) : null;
    const numericRight = /^\d+$/.test(right[i]) ? Number(right[i]) : null;
    if (numericLeft !== null && numericRight !== null) {
      if (numericLeft !== numericRight) return numericLeft - numericRight;
    } else if (numericLeft === null && numericRight !== null) {
      return 1;
    } else if (numericLeft !== null && numericRight === null) {
      return -1;
    } else {
      const order = left[i].localeCompare(right[i]);
      if (order !== 0) return order;
    }
  }
  return 0;
};

const compare = (a, b) => {
  for (const part of ["major", "minor", "patch"]) {
    if (a[part] !== b[part]) return a[part] - b[part];
  }
  return comparePre(a.pre, b.pre);
};

const sameBase = (a, b) =>
  a.major === b.major && a.minor === b.minor && a.patch === b.patch;

/**
 * Why `next` may not follow `current`, or null when it may.
 *
 * `bump` and `channel` are the inputs the run was dispatched with: they say what kind
 * of release was asked for, which is what decides whether a pre-release is legitimate
 * rather than an accident of the arithmetic.
 */
const refusal = (currentText, nextText, bump, channel) => {
  const current = parse(currentText);
  const next = parse(nextText);
  if (current === null) return `"${currentText}" is not a version`;
  if (next === null) return `"${nextText}" is not a version`;

  // An update has to move forward. This is the check that catches the --preid switch:
  // 0.3.0-beta.6 -> 0.3.0-alpha.0 is arithmetic that runs backwards.
  if (compare(next, current) <= 0) {
    return `${nextText} does not sort above ${currentText}; the bump would move the version backwards`;
  }

  if (next.pre === null) {
    // A stable release is always a legitimate successor; that is what pre-releases
    // are waiting for.
    return null;
  }

  if (channel === "stable") {
    return `the stable channel cannot produce the pre-release ${nextText}`;
  }

  if (sameBase(current, next)) {
    // Continuing the line the release branch is already on. `prerelease` is the bump
    // that does this; any other type would have to move the base to produce a
    // pre-release of the same one, which no npm bump does.
    if (bump !== "prerelease") {
      return `bump_type "${bump}" resolves a version; it must not continue the pre-release ${nextText}`;
    }

    return null;
  }

  // A pre-release of a different base starts a new line, which npm does with
  // `pre<minor|patch|major>` (0.3.0 -> 0.3.1-beta.0). That is legitimate only when the
  // base before it has shipped: a pre-release is published for people who go looking
  // for it, not as an upgrade from the stable channel, but it still has to be a build
  // that sits after a released one.
  //
  // `current` answers that question. The release branch is cut from the version
  // `package.json` carries, which `update-main-version` fast-forwards `main` to after
  // every release, so a stable `current` *is* the published stable release, while a
  // pre-release `current` means that base has not shipped yet.
  if (current.pre === null) {
    return null;
  }

  return (
    `${nextText} is a pre-release of a different base than ${currentText}, and ` +
    `${current.major}.${current.minor}.${current.patch} has not been released yet; ` +
    "publish that stable release first"
  );
};

export { compare, parse, refusal, sameBase };

const main = () => {
  const [current, next, bump, channel] = process.argv.slice(2);
  if (!current || !next || !bump || !channel) {
    console.error(USAGE);
    return 2;
  }

  const reason = refusal(current, next, bump, channel);
  if (reason !== null) {
    console.error(`::error::${reason}`);
    return 1;
  }

  console.log(`${current} -> ${next} (${bump}, ${channel}) is allowed`);
  return 0;
};

// Compared through `pathToFileURL`: building the URL by hand misses the extra slash
// Windows needs (`file:///E:/...`), and the mismatch made this file exit 0 on every
// input — a guard that silently approved everything it was given.
if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(process.argv[1]).href
) {
  process.exit(main());
}
