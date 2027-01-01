# AGENTS.md

Guidance for AI coding agents working in this repository.

## Project

**Dwall** — a Windows dynamic-wallpaper app driven by solar position. It ships
two binaries:

- **`dwall`** — the daemon. Always-on, synchronous, single-threaded, and
  deliberately tiny (a few MB of private memory). This low memory footprint is
  a headline feature of the product.
- **`dwall-settings`** — the Tauri 2 GUI backend, paired with a SolidJS
  frontend. Only runs while the settings window is open.

Windows-only (`x86_64-pc-windows-msvc`). The two binaries communicate only
through the config file and process lifecycle; the daemon must never depend on
the GUI.

## Layout

```
crates/dwall/            daemon (bin) + shared library
crates/dwall-settings/   Tauri GUI backend
crates/logging/          custom logger + log macros
crates/time/             hand-rolled time types (no chrono/time dependency)
src/                     SolidJS frontend (Vite + Tailwind v4 + TypeScript)
```

Both Rust crates are organized **by feature, not by layer**. There are no
`domain/`, `infrastructure/`, `services/`, or `app/` directories — do not
reintroduce them.

## Commands

### Rust (run from repo root)

```sh
cargo fmt --all -- --check
cargo clippy -- -D warnings
cargo clippy -r -- -D warnings
cargo test
```

- Lint in **both** profiles. `cfg(debug_assertions)` hides whole blocks from the
  debug pass, and the shipped feature set
  (`cargo clippy -r -p dwall --features build-script,log-max-level-info --all-targets`)
  compiles `debug!`/`trace!` away, which can leave their arguments' bindings
  unused. CI runs all three.
- `cargo test -p dwall --all-features` runs the daemon tests (unit + mockall
  integration + insta snapshots). `--all-features` includes the `ts` feature, so
  it also **regenerates `src/ipc/bindings/**`**: commit the regenerated bindings
  (or run `bun run typegen`) instead of leaving them modified.
- `cargo test` at the root also runs the settings crate; the crate has only a
  binary target, so the per-crate form is `cargo test -p dwall-settings --bins`.
- Building `dwall-settings` requires `target/release/dwall.exe` to exist,
  because it is referenced as a bundle resource in
  `crates/dwall-settings/tauri.conf.json`. CI creates an empty dummy file;
  locally run `bun run build:daemon` (or `cargo build -p dwall --release
--features build-script`) first.
- Set `DWALL_SKIP_BUILD=1` to skip `tauri_build` when you only need to
  type-check the settings crate.

### Frontend (run from repo root)

```sh
bun i
bun run check        # tsgo --noEmit && biome check src   (read-only)
bun run fix          # biome check --write src            (rewrites files)
bun run test         # vitest --run
bun run build:vite   # production frontend build
```

### Full dev / release

```sh
bun run dev     # build daemon (debug) + tauri dev
bun run build   # release: vite build + daemon release + tauri bundle
```

## Rust conventions

- **Feature-module layout.** A file/module is named after the capability it
  provides (`config.rs`, `solar.rs`, `color_scheme.rs`, `theme.rs`,
  `daemon.rs`). SRP is enforced by module cohesion and visibility
  (`pub(crate)`), not by physical layers.
- **Abstractions are earned.** Add a trait only when there is a real second
  implementation or a cross-crate boundary. The provider traits
  (`PositionProvider`, `MonitorProvider`, `WallpaperProvider`,
  `ColorSchemeProvider`) are part of the public API consumed by
  `dwall-settings`, so keep their signatures stable unless you update both
  crates and `crates/dwall/tests/trait_mocks.rs`.
- **Memory is a feature.** In the daemon, avoid:
  - unbounded global caches (bound them with an LRU / capacity),
  - background threads and synchronization that single-threaded code doesn't
    need,
  - per-cycle heap clones (share via `Rc`/references instead).
    Any new resident allocation or dependency needs justification.
- **Windows bindings.** `dwall` depends on the `windows` crate, declared once in
  `[workspace.dependencies]` and pinned to the line Tauri itself resolves
  (currently `0.62`), with an explicit feature list — only enable features that
  are used. WinRT async operations are waited on through
  `platform/windows/async_operation.rs`: never `windows-future`'s `get()`/`join()`
  (infinite wait) and never `IntoFuture` (it needs an executor that this
  synchronous, single-threaded daemon deliberately does not have).
- **Errors.** `thiserror`. Use `DwallResult` / `DwallError` in `dwall` and
  `DwallSettingsResult` / `DwallSettingsError` in `dwall-settings`. Preserve
  `#[from]` conversions rather than adding ad-hoc error types.
- **Logging.** Use the `logging` crate macros with tracing-style key/value
  args: `info!(theme_id = %id, "message")`, `warn!`, `error!`, `debug!`,
  `trace!`. `debug!`/`trace!` are compiled out when the `max-level-info`
  feature is enabled (release builds). Do not use `println!` for diagnostics.
- **`time` is intentional.** `crates/time` is a hand-rolled replacement for
  `chrono`/`time` — it has no calendar/timezone dependency (only `thiserror`,
  plus `windows`/`libc` for the local UTC offset). Don't swap it out.
- **Snapshots.** `insta` snapshots live in a `snapshots/` directory next to the
  source file and are named after the module path (e.g.
  `src/snapshots/dwall__solar__tests__....snap`). Update them with
  `cargo insta review` / `cargo insta accept`.
- **Formatting.** `rustfmt` defaults, edition 2024, 4-space indent.

## Frontend conventions

- **Rust is the single source of truth.** All backend access goes through
  `src/ipc/` — the only place that imports `@tauri-apps/api`. Types are
  generated from Rust with `ts-rs` into `src/ipc/bindings/`; never edit those
  files by hand. Regenerate with `bun run typegen` (requires the `ts` /
  `typegen` cargo features). Business logic (solar position, wallpaper
  matching, config migration, mirror URLs) lives in Rust, not the frontend.
- **SolidJS**, not React. Fine-grained reactivity (`createSignal`,
  `createStore`, `<Show>`, `<For>`) — no virtual DOM, no hooks.
- **Tailwind v4** for styling; keep class names with the component.
- **One type scale.** The steps live as `--text-*` tokens in `src/styles/index.css`
  (caption 10, label 11, body-sm 12, body 13, subtitle 14, subhead 15, card-title 16, heading 17,
  title 22, page-title 30, display 34, hero 38 px). Use `text-caption`, `text-label`,
  `text-body-sm`, `text-body`, `text-subtitle`, `text-subhead`, `text-card-title`, `text-heading`,
  `text-title`, `text-page-title`, `text-display` or `text-hero`; never add an arbitrary
  `text-[Npx]`. Nothing renders below 10 px: the window runs at 125%/150% Windows
  scaling, where smaller text is unreadable.
- **TypeScript** is checked with `tsgo --noEmit`; **Biome** formats and lints
  (2-space indent, double quotes). Run `bun run check`.
- **Path aliases**: `@/` and `~/` both resolve to `src/`.
- **i18n** uses `@solid-primitives/i18n`. When adding UI strings, update every
  locale file under `src/i18n/` (`en-US`, `zh-CN`, `zh-HK`, `zh-TW`, `ja-JP`,
  `ko-KR`).
- **UI primitives come from `@neut/ui`.** Button, Dialog, Select, Tabs, Toast, Tooltip,
  Field, Input, Switch and the rest are the published package, not a local fork; import
  them from `@neut/ui/components/<name>` and do not reintroduce a copy under
  `src/components`. The package ships precompiled Solid 2 code and one full stylesheet:
  import `@neut/ui/ui.css` **before** `./index.css` in the entry point, so the app's
  design tokens win over the library defaults.
- **Feature-first structure.** Organize UI by capability (`stage/`, `scope/`,
  `library/`, `scene/`, `views/`, `layout/`, `components/settings/`); shared
  infrastructure lives in `store/`, `hooks/`, `lib/`, `utils/`, `types/`.
  `models/` holds only pure UI types and pure mapping helpers — no store, IPC,
  or i18n access. Adapters that read stores belong in `store/` (e.g.
  `store/catalog.selectors.ts`).

## Accessibility

The GUI is deliberately not held to screen-reader-level conformance: the product is a
wallpaper, the visual result is the point, and a headless text path already exists
(`docs/headless.md`: `--check-config`, `--once`, `--config`) for anyone who cannot see it.
That is a decision, not an oversight. What the GUI does owe its users is the part that has
nothing to do with vision:

- **Keyboard operability.** Anything clickable is reachable and operable from the keyboard,
  a click target is a `<button>` or carries the equivalent roles, and focus follows the
  surface it belongs to — hidden controls are out of the tab order, and a drawer or dialog
  that opens takes focus and gives it back when it closes.
- **Motion.** An animation that loops forever is suppressed under
  `prefers-reduced-motion: reduce` (see `src/styles/index.css`).
- **Text selection.** Fields and the read-only text the app shows for copying stay
  selectable, and the context menu stays available over them (`src/index.tsx`).

Control names, an `aria-label` on every control, `role="img"` on decorative SVG, hover-only
readouts and live-region wording are **not** requirements. Needing one of those is a new
decision, not a review finding to re-litigate.

## Commits

### One commit per change

**Split the work by feature.** A commit carries one functional change — a feature, a bug
fix, a test batch, a cleanup. Never fold unrelated changes into it, even when they were made
in the same pass: a reviewer has to be able to accept or reject each one on its own.

- **A change that spans several areas is several commits.** When a feature or a fix needs
  work in more than one place — a shared type and the callers that use it, a component and
  the store it reads — commit each part separately, and say in every one of them why that
  part exists. "Part of <feature>" is not a reason; name the job the part does.
- **Ask after every commit.** Never push on your own initiative: after each commit, ask the
  maintainer whether to push it or leave it local, and wait for the answer. Pushing,
  force-pushing and updating a PR all need that instruction.
- **Re-check before every amend or rebase**: run `git log --oneline '@{u}..HEAD`
  immediately beforehand, because the maintainer can push while you work. If the target
  commit reached the remote in the meantime, add a new commit instead of rewriting it and
  say what happened.
- Never rewrite a commit that is already pushed without an explicit instruction.

### Message format

```text
<type>(<scope>): <subject>
```

Use Conventional Commits in English, imperative mood, lowercase, no trailing
period. Keep these prefixes consistent for readable history and release work,
even though version release notes are now written by hand in
`changelogs/<version>.md`:

`feat:`, `fix:`, `perf:`, `refactor:`, `chore:`, `style:`, `test:`, `ci:`.

- **Scope** names the area that changed — a crate (`dwall`, `settings`,
  `logging`, `time`, `deps`) or a frontend feature (`layout`, `stage`, `library`,
  `scene`, `style`, `settings`, `lib`) — matching the existing history.
- **One-line subject, short body.** Add a body (at most a few lines, no trailers) whenever
  the commit is one part of a larger change, or when the *why* is not inferable from the
  subject. Never add tool or `Co-authored-by` attribution lines.

Examples:

```text
perf(dwall): bound solar cache and share angle lists
fix(stage): mark today's theme on its own collage tile
fix(settings): identify the daemon by mutex and executable name
```

### Branching and pull requests

`main` takes no direct change. **Nothing is committed or pushed to it** — every change
starts on its own branch and reaches `main` through a pull request whose `pr-check` is
green.

Protection is not on yet: `gh api repos/dwall-rs/dwall/branches/main/protection` answers
404. The repository is public, so protection is available on the free plan; until it is
switched on, this rule is held by the people and agents working in the repository rather
than by the platform — which is all the more reason to follow it, and to switch protection
on, requiring `pr-check`, as soon as someone gets to it.

```bash
git fetch origin
git switch -c fix/nsis-space-in-name origin/main
# ... work, commit ...
git push -u origin fix/nsis-space-in-name
gh pr create --base main --fill
```

- **Branch names describe the change, not the person**: `<type>/<slug>`, using the commit
  types (`feat/sun-path`, `fix/nsis-space-in-name`, `docs/english-docs`,
  `ci/upx-optional`). One branch per functional change — a branch that accumulates three
  unrelated fixes cannot be reviewed, and cannot be reverted without dragging the others
  along.
- **Branch from `main`.** A change based on `dev` cannot be reviewed or reverted on its
  own, and it drags whatever else `dev` carries into the pull request.
- **The pull request is the unit of review.** Its description says what changes and why, in
  the same terms as the commit body, so that the merged history stays readable on its own.
- **Title and description are English only**, for the same reason the commit messages are:
  the change record is read by people, tools and agents that did not take part in the
  conversation that produced it. Discuss in any language in the comments — that is
  conversation, not record.
- **Keep the branch current by rebasing on `main`**, not by merging `main` into it, so the
  history stays linear and the diff stays reviewable.
- **No direct pushes, no force-pushes to `main`, no `--no-verify`.** An urgent one-line fix
  is still a pull request; it is merged as soon as the checks that cover it are green and a
  clean round is recorded.
- **Add the `automerge` label when the pull request is ready.** Ready means the latest
  isolated review round is clean and recorded on the pull request (see below). Adding the
  label merges the pull request with a merge commit. `automerge-on-label.yml` does so only
  when the `pr-check` run for the head it read is green — a skipped check is fine, a failed
  one is not — and pins that head with `--match-head-commit`. `pr-check`'s own `auto-merge`
  job reads the label live while its run is going, but the action merges the pull request's
  live head, which can have moved past the head its checks ran on; that is why the label is
  removed before any push. Any root-level file and the `images/` docs assets are in the
  path filter, so a docs-only change still has a run for either job to consult. Without the
  label the pull request waits for a human.
- **Label the pull request by its type.** There is no `test`, `ci` or `chore` label, so map
  the commit type onto the labels that exist: `fix` → `fix`, `feat` → `feature`, `perf` →
  `performance`, `refactor` → `refactor`, `style` → `style`, `ci` → `github_actions`,
  `chore(deps)` → `dependencies`, `chore(docs)` → `documentation`. A `test` pull request
  that also changes behaviour takes the type of the behaviour. Add the area label when it is
  clear (`rust`, `typescript`, `javascript`); a type with no label of its own gets none
  rather than an approximate one.
- **The branch is deleted for you.** `delete-merged-branch.yml` removes the ref of a
  merged pull request, keeping the long-lived branches (`main`, `old`) and any
  branch another open pull request still uses. It hears about the merge because
  `auto-merge` merges with `AUTOMERGE_TOKEN`: a merge made with `GITHUB_TOKEN` starts no
  workflow at all.
- **Agents follow this too.** Create the branch *before* the first commit rather than
  committing on `main` and moving the commits afterwards: a rebased-away commit still shows
  up in the reflog and in whoever is watching the terminal, and it means part of the work
  was written under different assumptions than the part that is reviewed.

### Isolated review before merge

Every pull request is reviewed by a **fresh subagent** before it is merged, and reviewed
again after **every push** to its branch. The repository's automation knows only the
`automerge` label, so this rule binds the people and agents who control it: the label is
added only after a round is recorded, removed before any push, and no merge may carry a
head other than the one the round recorded. The tooling can only check the head it sees —
the label job pins the head of the run it read, `pr-check`'s job merges the live head — so
the pusher removes the label before any push, and a hand merge checks the SHA against the
recorded round.

- **Isolation is the point.** Start the reviewer as a fresh agent with no conversation
  history — in this harness, `subagent`, never `subagent_fork`, which inherits the author's
  turns. A human maintainer convenes the same round by asking an agent for one. Do not
  summarize your own reasoning, findings or fixes for the reviewer, and do not tell it what
  to conclude — give it the repository, the pull-request number or branch, and `AGENTS.md`,
  and let it read the code.
- **Review the whole pull request, not the last commit.** The newest commits get the
  closest reading, because a fix is where the next defect usually enters, but the diff is
  judged as a whole against the base branch.
- **Ask for defects, not approval.** The reviewer looks for bugs, regressions, logic
  errors, data loss, security issues, broken builds or tests, behaviour that changed
  without a test, and conventions the change breaks. It verifies each finding against the
  code, quotes it with `path:line`, rates it (`blocking` when it must change before merge,
  `nit` when it need not), and says what it checked and found correct — a report that only
  lists praise is not a review. It ends with one line: `verdict: clean` or
  `verdict: not clean`. The recorded verdict is that line, copied verbatim; the author may
  add disposition notes but must not rewrite it.
- **Every push re-arms the gate.** Any push to the branch — a fix round, a review-driven
  follow-up, or a rebase, even one that leaves the diff unchanged — means another isolated
  review by a **new** subagent. Reusing the previous reviewer's context is not an isolated
  review.
- **Answer, do not ignore.** Every `blocking` finding is fixed, or rebutted on the pull
  request with the code and reason that show why it should not be made, confirmed by the
  reviewer in a later round. Every `nit` is fixed or answered. A round is clean only when
  the reviewer's verdict is clean, and the record lists each finding's disposition.
- **Findings are input, not orders.** Assess each finding against the code before acting:
  does it describe a real defect or a real risk, and is the change worth its cost and
  risk? Fix it when the answer is yes. If you disagree, or judge the change unnecessary,
  do not change code just to satisfy the comment: reply with the reason: what the code
  does, the actual impact (likelihood, severity, who is affected), and why that does not
  justify the change now. For a `nit` that reply is a complete disposition; for a
  `blocking` finding it is a rebuttal, which still needs the reviewer's confirmation in a
  later round before the finding is closed.
- **Existing review comments are part of the gate.** A pull request that already carries
  comments — a maintainer's, a bot's (CodeRabbit, a security scanner) or an earlier round's —
  is assessed comment by comment against the code and on its merits, not waved through
  because it has been reviewed, and not changed merely because someone else raised it. A
  correct comment whose change is worth making is fixed; a `nit` is fixed or answered with
  the reason; a comment you judge unnecessary or incorrect is declined on the pull request
  with the reason and the code that shows why — for a `blocking` finding that is a rebuttal
  and still needs the reviewer's confirmation in a later round. "The bot is noisy" is not a
  disposition.
- **Reply in the comment's own thread before resolving it.** A disposition belongs where the
  comment is: reply to that review comment (GitHub's reply on its thread) with the reason,
  the code, or the commit it rests on. A general PR comment does not answer an inline
  comment, and marking a thread resolved is not an answer. Do not resolve someone else's
  review comment until the reply is posted; for a decline that reply must carry the full
  reasoning described under "Findings are input, not orders" above. When a finding is
  fixed, reply with the commit or the evidence, then resolve. This applies to comments that
  have a thread — a bot's or a maintainer's inline comment, an earlier round's inline
  comment. The isolated reviewer's report is posted as the round record comment and has no
  thread by construction: its dispositions go in the author's notes in that same comment,
  and a `blocking` rebuttal there still needs the reviewer's confirmation in a later round.
- **Record the round on the pull request.** Post the reviewer's report verbatim — its
  `verdict:` line, findings and what it verified — as a comment in English, then add your
  own notes in a separate paragraph: the reviewed head SHA, the reviewer agent, and each
  finding's disposition. The `automerge` label goes on only after that comment exists for
  the current head.
- **The label is discipline, not enforcement.** No workflow removes the label when the
  branch is pushed, and the `auto-merge` job will merge whatever head it finds when checks
  pass. The label-triggered job merges by pull-request number once the run for the head it
  saw is green, and it refuses the merge if the head moved (it passes that SHA to
  `--match-head-commit`); removing the label does not cancel a job that is already queued.
  So **the pusher removes the label, waits for any label-triggered run to finish, and only
  then pushes**; a human merge checks that the head matches the reviewed SHA, and a pull
  request whose head can move without a human — a Dependabot bump — is not given the label
  at all: review the current head and merge it by hand.
- **No exception for size.** A one-line fix and a docs-only change get the same treatment.
  The reviewer may be told what is out of scope; it may not be told the change is too small
  to need one.
- **Pull requests without an agent author get the same gate.** A maintainer's own change is
  reviewed like any other: ask for a round before labelling or merging it. A bot's pull
  request has no one to remove the label when it rebases itself, so it is not labelled and
  is merged by hand after a round on the head being merged (see above).

The one commit that reaches `main` without a pull request is the release bump that
`publish.yml` fast-forwards in (`update-main-version` merges `release` with `--ff-only`) —
after the release is public, and only when `main` has not moved. It changes nothing but the
version and the lock file, and it is tolerated because no protection exists to bypass it;
the day protection exists, either list `github-actions[bot]` as an exception or make
`publish.yml` open a pull request and tag after that merges. A rule the repository's own
automation ignores is not a rule.

## Gotchas

- Windows-only. There is no cross-platform fallback; platform code lives under
  `crates/dwall/src/platform/windows/`.
- The release profile is tuned for size and low memory: `panic = "abort"`,
  `lto = true`, `codegen-units = 1`, `opt-level = "z"`, `strip = true`,
  `incremental = false`. Change it deliberately, not incidentally.
- The version source of truth is `package.json`; the release workflow syncs it
  into `Cargo.toml`.
- Release notes for `publish.yml` are hand-written files in
  `changelogs/<version>.md` (exact version, no `v`), not generated from tags or
  PR titles. The workflow fails in the bump step — before it writes a version
  commit or pushes a release branch — when the target version has no non-empty
  entry, then uses that entry (plus an automatically appended `### Downloads`
  section) for the GitHub release body and `latest.json` notes. See
  `changelogs/README.md`; the app's notes view supports only headings, flat lists,
  paragraphs and inline code. Nightly builds keep their rolling summary.
- The update check always asks `api.github.com` which release exists
  (`update::release_source`), and the channel is decided by the version, never by
  GitHub's pre-release checkbox. A stable build is only ever offered stable releases. A
  pre-release build is offered the newest pre-release of **its own** base
  (`0.3.0-beta.6` → `0.3.0-beta.7`) and any newer stable release, with the stable
  release winning: once `0.3.0` lands it replaces the pre-release it supersedes, and a
  `0.3.1` outranks both. A pre-release of a different base (`0.4.0-alpha.1` seen from
  `0.3.0-beta.6`) is another line of development and is never offered. Only the download
  host is regional (`update::update_source`): a `Asia/Shanghai` webview with no
  SOCKS5 proxy and no usable https release-asset mirror template reads the manifest
  and the installer from the GitCode mirror at `dwall-rs/dwall-release`, and every
  other machine — and a machine that configured a proxy or a usable template —
  downloads from GitHub. Templates must be https (a plain-http one is ignored) and
  carry `<owner>`, `<repo>` and `<asset>` to serve an update. Every release,
  pre-release included, has to carry a `latest.json` asset, and the GitHub API
  rejects requests without a `User-Agent`, which `HttpClient` always sends.
- `tauri-action` writes one of two shapes into an updater manifest, and which one is
  not a property of the action: the newest *stable* release gets
  `releases/latest/download/<asset>`, which stops resolving as soon as a newer stable
  release exists, while every other release — each pre-release, every nightly — gets
  `https://api.github.com/repos/<owner>/<repo>/releases/assets/<id>`, an id that names
  no file and changes on re-upload. Neither can be trusted to address a download:
  `publish.yml` and `nightly.yml` re-point the manifest at its own tag, and the client
  rebuilds the installer URL from the selected tag plus the asset name the release list
  reported (`update::installer_endpoint`).
- The GitCode mirror is a separate repository (`dwall-rs/dwall-release`), published by
  `mirror-gitcode.yml`. Its release API answers 429 under a shared anonymous quota, so
  the client never lists releases through it: it addresses each release by tag and
  verifies the installer against the same signing key as GitHub. Its manifest is
  rewritten to mirror URLs before upload, which is cosmetic for the client and correct
  for a hand download. The job runs after `publish-release`: a draft release is
  invisible to its read-only token, and the first run failed with "release not found"
  for that reason.
- Each mirror run republishes `releases.json` on the default branch of that repository,
  served from `raw.gitcode.com/dwall-rs/dwall-release/raw/main/releases.json`. It is a
  **list** of the versions the mirror carries — `{generated, releases: [{tag, version,
  installer}]}`, newest first — not a pair of channel pointers: which version an
  install may move to depends on what it is running, and that rule must stay in
  `update::select_release` alone. A "newest stable / newest pre-release" pair cannot
  express the case that matters, because a `0.3.0-beta.6` install has to take `0.3.0`
  rather than whichever pre-release happens to be newest anywhere. Entries come from the
  mirror's own release list and are dropped unless the release carries `latest.json`,
  so the index cannot advertise a download that would 404. Its release notes are **not**
  in the index: they travel in each release's `latest.json` `notes` field, which is
  what `tauri-plugin-updater` surfaces as `Update.body`.
- `generated` in that index is diagnostic only. The "nothing changed, do not commit"
  check compares the `releases` array alone; including the timestamp made every run
  differ, so the guard never fired and every mirror run added a commit.
- Replacing an asset means giving the file the asset's **name**. `gh release upload`
  takes `file#label`, where the label is only a display name: uploading
  `latest.json.retagged#latest.json` adds a second asset and leaves the real manifest
  in place, reporting success either way. Write the rewritten file into a directory of
  its own, named `latest.json`, and upload that.
- Only the newest pre-release is kept: `publish.yml` drops the older ones as soon as a new
  pre-release is published (the tags stay, so the source is still reproducible), because
  the updater never offers an older one and a stale installer left on the releases page is
  what people install by mistake. Stable releases are all kept — the download counts show
  older ones are still in use. The winget and Scoop manifests are rendered for the stable
  channel only, so a submitted manifest can never point at a dropped pre-release.
- Rust caches are keyed by `dtolnay/rust-toolchain`'s `cachekey`, which is a hash of the
  resolved compiler, and the `restore-keys` prefixes keep it: cargo's fingerprints include
  the compiler, so artifacts from another rustc are unusable — restoring them only costs a
  ~600 MB download and a full rebuild. A stable update changes that key without touching
  any file the path filters watch, which is why `warm-cache.yml` also runs weekly: it is
  the only job that saves a *debug* cache, and publish/nightly only ever save the release
  one. Every Rust cache also lists `target/<profile>/.fingerprint` next to `deps` and
  `build`; without it cargo cannot tell a restored artifact is fresh and rebuilds anyway.
- `utils::get_cache` is a **thread-local**, which is right for the daemon — it is
  single-threaded, so the slot is a plain field with no lock — and wrong for any caller on
  a pool. `dwall-settings` runs the solar commands through `spawn_blocking`, and tokio
  keeps a worker alive between tasks, so each worker would hold its own reading: one
  position could be reported as several different ones at the same moment, and a worker
  that read a bad location would keep serving it for its whole TTL while the next request
  looked correct. Those commands therefore build the provider with
  `GeographicPositionProvider::with_shared_cache`, a process-wide `SharedCache`, instead
  of taking the default. Keep the daemon on the thread-local: giving it a lock to fix a
  problem it does not have is the wrong trade.
- The config file is `%APPDATA%\dwall\config.toml` and is shared by both
  binaries through `dwall::config` / `dwall::config::ConfigReader`. The daemon
  writes a commented default file when it is missing. Unknown top-level keys are
  captured by `RawConfig` and logged as a warning, never rejected: a typo keeps its
  default, because the settings window is where a broken file gets fixed. Keys inside
  the tagged/untagged tables (`network`, `position_source`, `wallpaper_mode`) are not
  reported: serde buffers those before field dispatch.
- `dwall.exe` is also the headless control surface (`--check-config`, `--once`,
  `--install-autostart`, `--config`); see `docs/headless.md`. Its exit codes are
  part of that interface.
- The daemon claims a per-session named mutex
  (`Local\com.thep0y.dwall.daemon`) for its whole lifetime, so only one runs per
  session. Never identify a daemon by its install path: the settings app checks
  the mutex (`dwall::daemon_is_running`) and stops it by executable name, because
  a portable or headless copy lives wherever the user put it.
- `crates/dwall/src/lazy.rs` must not panic: it runs from a GUI-subsystem process
  built with `panic = "abort"`, where a failure is invisible. Log and fall back.
- The standalone daemon archive is produced by `.scripts/package-daemon.ps1`
  (`Dwall_<version>_x64-daemon.zip` plus a `.sha256`), attached to releases by
  `publish.yml` and to the nightly release by `nightly.yml`. It ships `dwall.exe`
  together with `LICENSE`, a generated `README.txt`, `docs/headless.md`,
  `docs/custom-themes.md` and a `SHA256SUM.txt`, so keep those documents accurate:
  they are the only documentation a headless install gets.
- The winget and Scoop manifests are templates in `.packaging/`, filled from a
  release's checksum by `.scripts/render-package-manifests.ps1` (rendered in
  `publish.yml` too, so a stale template fails the release). They are submitted to
  those package repositories by hand; run the script with `-Validate` before
  submitting.
- The daemon must stay windowless when it is auto-started: release builds are
  GUI-subsystem executables (`windows_subsystem` is set for
  `not(debug_assertions)`), while a debug build is a console application that the
  `Run` key would give a console window at sign-in. `--install-autostart` warns for
  a console build, `package-daemon.ps1` refuses to package one, and
  `DaemonLauncher` always passes `CREATE_NO_WINDOW`.
- Comparison documents follow the writing rules in `docs/README.md`: cite the other
  project's own repository, documentation or listing, measure DWALL's numbers from a
  release build and say how, prefer no verdict over a favourable one. Never restate an
  unsourced figure or a superlative.
- `crates/dwall-settings/build.rs` reads `DWALL_SKIP_BUILD`; CI's Rust job
  builds only the daemon and mocks `target/release/dwall.exe` before running
  clippy/tests.
- `windows` and `windows-future` follow the Windows API line the current Tauri release
  resolves (see Windows bindings); `dependabot.yml` ignores them so they are not offered
  alone. When a Tauri release moves to a newer line, bump the Tauri crates and
  these two together — a second `windows` version breaks the WinRT types the crates
  exchange with Tauri.
- Dependabot-triggered runs never receive the repository secrets, so the merge job in
  `pr-check` skips instead of failing when they are absent. A Dependabot pull request is
  not given the `automerge` label either: the bot can rebase without removing it, and a
  label a person adds would then merge the rebased head. Ask for a round on the current head
  and merge the bump by hand; storing `AUTOMERGE_TOKEN` for Dependabot is unnecessary then.

## Don't

- Don't add `domain`/`infrastructure`/`services`/`app` layer directories.
- Don't add unbounded caches or background threads to the daemon.
- Don't introduce new runtime dependencies casually — small binary and low
  memory are the point.
- Don't break the `dwall` public API without updating `dwall-settings` and
  `crates/dwall/tests/trait_mocks.rs`.
- Don't give the daemon theme management. It reads `themes_directory` and
  `customized_themes_directory` and nothing else; downloading, mirrors, unpacking
  and thumbnails stay in `dwall-settings`, and a headless install deploys its
  themes by hand.
