# Release changelogs

Every release published through `publish.yml` from `0.3.0` onward has one
hand-written entry here, named after the exact version from `package.json` (no `v`):
`changelogs/<version>.md`. Earlier releases predate this directory.

The entry is the single source of:

- the GitHub release body, with the `### Downloads` footer appended by
  `.scripts/release-notes.mjs`;
- the release notes in `latest.json`, which the settings window shows as “What's new”.

## Adding a release

1. Before dispatching **Bump new version**, add `changelogs/<version>.md` for the
   version the run will produce. For a `prerelease` bump, that is the next pre-release
   number (for example, from `0.3.1-beta.0`, the next file is
   `0.3.1-beta.1.md`).
2. Write it for users and curate it: explain what changed, what they will notice, and
   anything they must do when upgrading. Do not paste commit or PR lists; a stable
   release can span hundreds of PRs and should still read as a short set of meaningful
   changes.
3. Run `node .scripts/release-notes.mjs --check <version>`. The workflow runs the same
   check after computing the output version and fails before creating a release branch
   if the entry is missing or empty. Only the version being released is required; the
   directory is not generated from git.
4. Commit the entry through a pull request on `main` before dispatching the release.
   The release branch only bumps the version files, so it reads the entry from `main`.

The `### Downloads` footer, asset names and version are generated; do not include
them in the entry.

## Writing style

The notes are rendered twice: by GitHub and by the app's release-notes view. The app's
view deliberately understands only a small Markdown subset, so use only:

- headings (`##`, `###`);
- paragraphs (one line each);
- flat `-` bullet lists;
- inline `code`.

Avoid bold and italic markers, links, tables, numbered lists, nested lists,
blockquotes and raw HTML: the in-app view would show their markers literally. Keep each
bullet on one line. A typical entry starts with a short paragraph, then a
`## Highlights` list and sections for changed behavior and upgrade notes.

Nightly builds are not versioned releases; their rolling change list stays in
`.github/workflows/nightly.yml`. Entries stay here after release as the permanent
record for that version; do not edit a published entry.
