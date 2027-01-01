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
});
