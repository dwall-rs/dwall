import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { describe, expect, test } from "vitest";

const workflow = readFileSync(
  fileURLToPath(new URL("../.github/workflows/publish.yml", import.meta.url)),
  "utf8",
);

describe("publish workflow", () => {
  test("tags a release on the version-bump commit, not the pre-bump default branch", () => {
    const pushReleaseBranch = workflow.indexOf(
      "git push origin release --force",
    );
    const createRelease = workflow.indexOf(
      "const { data } = await github.rest.repos.createRelease",
    );

    expect(pushReleaseBranch).toBeGreaterThan(-1);
    expect(createRelease).toBeGreaterThan(pushReleaseBranch);

    // The workflow records the exact bump commit...
    expect(workflow).toMatch(
      /id:\s*release_branch[\s\S]*?git push origin release --force[\s\S]*?echo "sha=\$\(git rev-parse HEAD\)" >> \$GITHUB_OUTPUT/,
    );
    // ...and hands that commit to the API as the tag target. Previous releases omitted
    // it, so GitHub placed the tag on main before the bump: v0.2.5 tagged 0.2.4 source.
    expect(workflow).toMatch(
      /RELEASE_COMMIT:\s*\$\{\{\s*steps\.release_branch\.outputs\.sha\s*\}\}/,
    );
    expect(workflow).toContain("target_commitish: process.env.RELEASE_COMMIT,");
  });

  test("takes the release notes from the version's changelog, with no generated fallback", () => {
    const validate = workflow.indexOf(
      'node .scripts/release-notes.mjs --check "$VERSION"',
    );
    const pushReleaseBranch = workflow.indexOf(
      "git push origin release --force",
    );
    const render = workflow.indexOf(
      'node .scripts/release-notes.mjs "$VERSION"',
    );

    // A missing entry must fail before a version commit or release branch exists.
    expect(validate).toBeGreaterThan(-1);
    expect(workflow.indexOf('npm version "$VERSION"')).toBeGreaterThan(
      validate,
    );
    expect(workflow.indexOf("git checkout -b release")).toBeGreaterThan(
      validate,
    );
    expect(pushReleaseBranch).toBeGreaterThan(validate);
    expect(render).toBeGreaterThan(pushReleaseBranch);

    expect(workflow).toMatch(
      /release_notes: \$\{\{ steps\.release_notes\.outputs\.body \}\}/,
    );
    expect(workflow).toMatch(
      /RELEASE_NOTES: \$\{\{ steps\.release_notes\.outputs\.body \}\}/,
    );
    expect(workflow).toContain("body: process.env.RELEASE_NOTES,");
    expect(workflow).toMatch(
      /releaseBody: \$\{\{ needs\.create-release\.outputs\.release_notes \}\}/,
    );

    // The auto-generated changelog path is gone, not a fallback behind the file.
    expect(workflow).not.toContain("release-changelog-builder-action");
    expect(workflow).not.toContain("changelog-configuration.json");
    expect(workflow).not.toContain("Determine changelog range");
    expect(workflow).not.toContain("Fallback changelog from commits");
  });
});
