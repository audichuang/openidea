# Maintaining this fork

Personal fork of OpenIDEA (`audichuang/openidea`, remote `fork`; upstream `l0ng-ai/openidea`, remote `origin`). Read this before rebasing, before merging fork work into `develop`, and before releasing.

- Fork-only code lives in fork-owned files where possible; upstream files carry the smallest diff that wires it in. Whole fork functions in an upstream Rust file go into a child module (`<file>/fork*.rs` with `use super::*`, re-exported with `pub use`), so the upstream file keeps only the hunks that must sit inside its own functions (examples: `window_groups/fork_fullscreen.rs`, `macos/fork.rs`).
- A new file on a window-chrome path joins "Reserved for the user" and `scripts/fork/regroup-map.toml`.
- Name a fork commit here by its regroup topic (`fork: 視窗群組與視窗分頁`), not by sha: every rebase regroups the fork commits and rewrites their shas.
- `AGENTS.md`, `CLAUDE.md`, `.agents/` and `.claude/` are fork-owned. Upstream has its own `AGENTS.md` and `pr`/`verify` skills: on a conflict keep the fork's files, and do not take upstream's skills (these or any it adds later) unless the user asks for one.

## Terms

- **Fork base**: the newest upstream GitHub Release tag (`vX.Y.Z`) that `develop` sits on. A tag upstream pushed without publishing a Release does not count.
- **A `main` base**: a rebase may also go onto an upstream `main` commit when the user asks for it, each time their call (typically once upstream merged the user's own PRs, so the fork can drop its copies before the next Release). The lock and `ci-base/` are then `vX.Y.Z-main-<first 9 of the sha>`, X.Y.Z being the version in that commit's `Cargo.toml`, and the release is the next `vX.Y.Z-fork.N`. The hourly precheck starts a rebase only for a new Release.
- **develop**: the fork's integration branch: fork base plus the fork's commits. The GitHub default branch.
- **main**: a pointer to the last released commit. It only ever moves by force-push at release time.
- **Rebase lock**: a `rebase/vX.Y.Z` branch on the fork. While it exists an automated rebase is in flight or waits for the user.
- **CLEAN**: a rebase with no conflict and no extra commit.
- **MECHANICAL**: a rebase whose only conflicts are the mechanical kinds in "Rebase conflicts" (resolved by `scripts/fork/resolve-conflicts.py` or by regenerating a file), plus at most these commits: the regenerate commit, one that only updates the `Upstream ci.yml unchanged` pin, a fmt-only commit, one that only rebuilds plugin fixture components upstream left stale, and one that only deletes agent files upstream added and the fork never had (the skill's step 1 checks each).
- **MANUAL**: any other rebase: a conflict resolved by judgement, a fix commit, a dropped commit.

## Red lines

- Push only to `fork`, never to `origin`. Upstream PRs only from `up/*` branches under the `openidea-upstream-pr` skill; security problems go to upstream's private advisory, never a public PR.
- Every change, docs included, goes on a branch with a PR into `develop`, squash-merged once the Fork CI jobs "Merge gate" asks for are green (`gh pr merge <n> --squash`; the repo setting allows no merge commits; who may merge: `AGENTS.md`). Auto-merge is off, so `--auto` fails: wait for those jobs, not for the whole run when "Merge gate" does not need it, then merge. The auto-rebase's own `develop` and release pushes follow its skill.
- A red the agent cannot fix, or a call it cannot make, leaves the PR open for the user.
- Open PRs that edit the same skill or doc section are stacked: cut each from the previous one's branch and read its diff, so they merge in order without restating the same rule. Point the upper PR at `develop` before deleting the lower branch: a PR closed by its base's deletion can't be retargeted, and its content is lost.
- Nobody pushes `develop` directly except a rebase (the auto-rebase's lease push, or the user's own verified rebase) or a regroup whose tree equals `develop`'s (`scripts/fork/regroup.py`, after pushing a `backup/` branch, with `--force-with-lease`). `develop` and `main` have no branch protection on purpose, since rebases force-push them.
- A branch cut from `develop` before a rebase moved it: `git rebase --onto fork/develop <its old merge-base>`. A plain rebase replays the old upstream range along with it.

## Fork bug follow-ups

- When review uncovers a separate bug, put the failing user action and expected result in the follow-up issue. Link it from the PR and name who will pick it up or what event should bring it back into the queue.
- For an issue with several scenarios, record which already passed on the base, which the PR fixes and which still fail. Use `Refs #N` while any original scenario remains open, or link the follow-up that owns it before closing the original issue.
- If the UI reports a different result from what the operation actually did, try the user's next likely action (often a retry) and check the affected data for a repeated edit or lost change before merging.

## Platform scope

- Fork features must work on macOS, Windows and Linux, and a ClipCode payload copied on one OS must paste correctly on another (the user copies on the Mac and pastes on a Windows machine, and back). Paths inside a payload are always `/`-spelled; each OS converts at the edge. `crates/ide-clip/fixtures/clipboard-contract.json` is the shared contract and passes in the macOS, Linux and Windows test jobs.
- The ClipCode format is shared with the IntelliJ, VS Code and Orca implementations. A fix that would change the format is a four-repo change: stop and take it to the user, never change it here alone.
- Copying non-text files (images, archives, Big5) as Base64 follows `docs/clipcode/non-text-files.md` in all four implementations.
- ClipCode must read Git inside the app to copy a log or a pull request, without starting `git` (the user's call, 2026-12-27). Where it still needs `git`, it goes through `crates/ide-clip/src/gitrun.rs`, which opens no console window on Windows and can be cancelled. A branch restore must not apply patches in the user's working folder: a failed one deleted files Git ignores and cancelled the user's own `git am`.
- Releases ship the macOS arm64 app and the Windows x64 installer.
- Windows refuses to rename or move a folder whose repository the Git metadata watch holds open (`os error 5`, Access is denied), so a Rust test that unplugs a drive by renaming a watched repository's folder is `#[cfg(unix)]`; say "Unix only" where the PR body lists it.

These ClipCode features exist in OpenIDEA only, without a format change; IntelliJ, VS Code and Orca copy and paste without them:

- **Copy Log and Diff** in the Git Log commit menu (`copyCommitsLog` in `src/features/vcs/clip.tsx`, one line in `log/commitMenu.ts` after Copy Commits; `copy_commits_log` in `crates/ide-host/src/ops/clip.rs`) copies the selected commits as `git show` prints them, oldest first. Every commit has a `Parents:` line and a merge a `--cc` diff, so a clean merge is its header alone. It is plain text for reading, not a ClipCode payload.
- **Copy picker** (`ClipCopyPicker.tsx`): Copy to Clipboard on a folder or several paths first opens a picker with sizes and an estimated token total.
  - Caches and `.gitignore`d paths start unticked, the path filter's bulk ticks skip them, and the size lists cannot see inside one until it is ticked. A fully ticked folder is still copied as the folder.
  - A copy confirmed there skips the large-copy confirm, which still guards a single file copied without the picker. The per-file size limit is unchanged.
  - The Git Log's Copy Commits and Copy Full Source open the same picker over the files the commits touch: everything ticked, a file's size summed over the commits for Copy Commits. One file copies at once, a commit left without files is not copied, and a path that was both a file and a folder is one row.
- **Move All To** in the paste preview (`ClipDestinationDialog.tsx`, `ClipPasteRemap` → `map_entry`) puts the whole paste under one folder, each entry keeping its path below it; the user wanted no per-row move. Deletions never move. A folder that does not exist yet is named before it is created. The field lists the existing folders one level at a time (`pathCompletions` with `./`, which keeps web and package folders out); it is not an `EditableCombo`, whose open list takes the focus, so typing could not filter.
- **Paste on a folder** (the user's request): invoked on a Project view folder, or on a file for the folder it is in, the preview opens as if Move All To had put the paste there (`folderRemaps`), unless the whole payload is inside that folder already; Reset Destinations goes back to the root. The destination stays the project root, so the backend and the format are unchanged. The shortcut, the editor menu and commit payloads start at the root as before, and so does a folder outside the project root.
- **Paste Branch Commits** (`crates/ide-clip/src/branch_series.rs`) applies the patches in a scratch Git folder in the system temp folder and switches to the new branch once all of them applied. `sweep_scratch`, one line in `Host::new`, deletes what a killed application left there. The copied text stays what plain `git am --3way` (ClipCode for VS Code) reads.
- **Copy Branch Commits** (`crates/ide-clip/src/branch_mail.rs`) signs its mails `OpenIDEA ClipCode`. Only text with that signature is read back exactly (messages `git am` would cut, authors it misreads); all other `format-patch` text is read as Git reads it, so a change of the mail layout needs a new signature. `check` in `branch_series.rs` is the one place that decides whether a pasted text is whole: numbers or signatures that do not add up are an error, and what a text does not say is restored with a notice.
- **Paste preview**: a file unticked by hand stays off when the destination changes. The backend keeps one preview per window (`PENDING` in `ops/clip.rs`) until it is applied, its dialog closes (`clip_paste_discard`) or the window does (`close_window_preview`, one line in `begin_close` in `crates/ide-host/src/lib.rs`).
- **Folder match** in the paste preview (`suggest_folder_match`, the user's request): offered unticked, it swaps payload folders sitting elsewhere here (`aaa/ccc/repo-1/…` into a project holding `bbb/ddd/repo-1`) for the one folder named like the deepest shared one. Deletions move with it, and Move All To starts from it. Ticking it replaces a folder chosen by the two features above, never adds to it.

## Merge gate

What to read:

- Fork CI (`.github/workflows/fork-ci.yml`) is the gate; its `Fork CI passed` job is the one result to read. What each job does and why is in the workflow's and its actions' comments.
- It runs on PRs into `develop` (the only run anyone waits for), again on the merge's `develop` push (caches, and two PRs that pass alone but not together) and on `rebase/**` pushes. A newer push replaces a `develop` run still queued, so after merging a batch judge the last `develop` run.
- A `develop` push skips E2E when a PR run already passed every E2E shard on the same tree against the `develop` commit the push moved from (`.github/scripts/fork-ci-same-tree.sh`; the Scope job notes `E2E skipped`).
- `gh workflow run fork-ci.yml` takes `-f macos=false`, `linux`, `windows`, `frontend` and `e2e` to leave job groups out (all on by default). Such a run skips `Fork CI release gate`, so it is never release evidence. On `develop` and `rebase/**` these inputs are ignored and everything runs; `hosted` (below) still applies.

What a merge waits for:

- A PR merges once the jobs that test what it changed are green, even while `Fork CI passed` still waits on the macOS Rust tests or E2E: one that touches no Rust or UI code (docs, skills, CI config, `deny.toml`, frontend tests) does not wait for them (the user's call, 2026-12-13).
- One that touches macOS-only Rust (`cfg(target_os = "macos")`) waits for the macOS job, the only one that compiles it.
- Do not call the `Rust tests (macos-latest)` job stuck before about 90 min on a hosted runner, or 180 when its log says `target cache: no key; cold build` (the first develop run on a new base or of an ISO week).

Handling a red job:

- **A Rust test or E2E job** already retried its failing test once inside the job (nextest `--retries 1`, Playwright `retries: 1`), so red means one test failed twice in a row: compare with upstream and fix, without rerunning the job. The exception is a macOS job that ran on `openidea-mbp`: rerun it on hosted runners first ("The self-hosted macOS runner" below).
- **A test that passed on the retry** does not fail the job. Nextest's show up as `Flaky test (passed on retry)` annotations and in the job summary (`gh api repos/audichuang/openidea/check-runs/<job id>/annotations`). Each is recorded like any flake ("Flaky tests" below).
- **Any other red job** (Frontend tests, which do not retry; cancelled after it started; API 5xx; the job's own timeout; a build or setup step) gets one `gh run rerun <id> --failed`; red again is real.
- **A timeout on a cold build** is the exception to that rerun. A rerun keeps the run's commit and workflow, so a job that hit its own `timeout-minutes` with `target cache: no key; cold build` would hit the same limit cold again: raise the limit and judge a newer commit's run.
- **No runner**: a job GitHub cancelled before it got a runner (zero steps, annotation "The job was not acquired by Runner") is capacity, not a red. Rerun it until it gets a runner, for up to 3 hours; that does not count as the one rerun. Hosted macOS arm64 runners are scarce, so a macOS job queued for long is capacity too: cancel superseded runs (`gh run cancel`) to free runners.
- **A red after a green**: once a commit has a complete green run, a later run of the same commit that goes red is a flake on code that already passed. `fork-ci-evidence.sh` does not count it against a release, and a red `develop` push still opens the `Alert on red develop` issue.
- **Red only on a test another PR fixes**: a rerun reruns the same commit, so it turns green once that fix is merged and the PR is rebased and pushed.
- **GitHub API down**: a `Fork CI passed` or `Alert on red develop` job red with `gh: Server Error (HTTP 5xx)` in its log is not the change. Read the other jobs through `gh api repos/audichuang/openidea/check-suites/<id>/check-runs`, since the jobs API may be what is down, and rerun the failed jobs once the API answers.
- **Cache budget**: the repo's cache limit is 30 GB, and storage above the free 10 GB is billed to the account's Actions budget. Once that is spent, every save fails with `Cache reservation failed: You have reached your configured budget` whatever the usage, the target cache annotates `target cache not saved`, and develop and release builds go cold until the user raises the budget. Deleting caches does not help.

The self-hosted macOS runner:

- macOS jobs run on the MacBook Pro's self-hosted runner `openidea-mbp` whenever it is at home, and on hosted runners when it is away (the user's call, 2026-12-14: no hosted queue and no Actions spend at home).
- The Mac mini switches this by itself. `.github/scripts/fork-mbp-route.sh`, installed as `~/.local/bin/openidea-mbp-route` and run every 3 min by the LaunchAgent `com.audichuang.openidea-mbp-route` (log in `~/Library/Logs/openidea-mbp-route.log`), sets `FORK_MACOS_RUNNER` and `FORK_MACOS_RELEASE_RUNNER` while `ios-remote --check` accepts the MacBook Pro (at home, on AC power, enough free disk; its iOS-only reasons are ignored) and the runner is online, and deletes them otherwise (the log line gives the reason). Do not set or delete the two variables by hand; after changing the script, reinstall it.
- After 15 min away in a row it cancels the newest Fork CI run of a branch whose job is still queued for `openidea-mbp` and reruns it on hosted runners. A release run waiting there is only logged. Handle it by hand as the auto-rebase skill's step 6 point 4 says (「排隊等離線的 runner」): cancel it once the runner is confirmed offline and the router has removed the variable, then rerun only a tag run, whole. A candidate is not rerun, since a tag reuses first attempts only.
- The runner takes one job at a time, so a Fork CI job (about 15 min) and a candidate build (about 19 min) queue behind each other there.
- A runner that shows offline while the MacBook Pro is at home was stopped: `ssh macbookpro 'launchctl kickstart gui/$(id -u)/actions.runner.audichuang-openidea.openidea-mbp'` (its LaunchAgent starts at login but does not restart a stopped runner).
- Runs there save no hosted target cache, so the first hosted run after a stretch at home builds cold (about 2 h for the tests, 165 min for a release, within their limits).
- A job there that fails because the runner lost communication (lid closed, left home) is not a red: run it on hosted runners (next point), outside the one rerun.
- While the MacBook Pro is at home, `gh run rerun` lands on it again. For a hosted run, dispatch with `-f hosted=true`: `gh workflow run fork-ci.yml -R audichuang/openidea --ref <branch> -f hosted=true -f linux=false -f windows=false -f frontend=false -f e2e=false`. On `rebase/**` leave the other flags out (everything runs there) and dispatch only after the branch's run has finished, since a new run cancels it. For a commit on `develop`, or one whose `rebase/*` branch is already deleted, push it to a throwaway branch (`git push fork <sha>:refs/heads/ci/hosted-<short sha>`), dispatch there with all the flags above, and delete the branch once the run has finished. While it is away, a plain rerun is hosted.
- A test red twice there first runs on hosted runners, also outside the one rerun, before any comparison with upstream. Green there means that machine: it gets an issue and joins the self-hosted exclusion in `fork-ci.yml` through an ordinary PR, not a commit on `rebase/*`.
- A green there covers less than hosted macOS: the Maven, yappi and memray setups are hosted-only, so those tests return early.
- The runner runs as the MacBook Pro's user, with that user's rights (ssh keys, gh login, keychain); its own `HOME`, `CARGO_HOME` and `RUSTUP_HOME` under `~/actions-runner-openidea/home` (its `.env`) only keep tests off the real settings and toolchain. So the variable never routes a PR from another repo (the `runs-on` guard), outside contributors' PRs need approval before any workflow runs (`all_external_contributors`), and an outside PR that edits `runs-on` is not approved.

A check that fails the same way in upstream's own CI on the new base:

- Prefer a fix merged into `origin/main` after the base. An open PR qualifies only if its own CI passed that check. Port the fix verbatim, omitting unrelated hunks and broader exclusions. The independent reviewer must match each ported hunk to that failure.
- With no qualifying fix, use the tracked exclusion in the auto-rebase skill's step 3b, point 1 (`self-review.md`, 「上游也紅的檢查」), or hand back if it cannot isolate that failure. Do not invent a fix.
- Upstream's E2E fix commits are written against a newer `main` than the fork base: run every spec the pick touches, not only the ones that were red, and leave out a hunk that targets UI the base lacks, saying so in the commit message.

Flaky tests:

- Record every flake of an upstream test the fork did not change in `docs/fork/ci-flakes.md` (one row per test, update its count). The third time, or when it blocks a merge, it gets an issue and a fix; any other test gets them when it flakes again. Not more reruns: prove the cause by injecting a delay that makes it fail every time, then wait for an explicit condition with a deadline, not a longer sleep or a retry.
- Check that the condition is still false before the answer arrives. A placeholder or default text already shows on the first render, so a `waitFor` on it passes at once and the next read races the answer; CPU load and repeats may never show it, a delayed mock does.
- An E2E that fails only in Fork CI reproduces in the workflow's Playwright `container:` image on the ubuntu host with `--cpus 2`. The Mac's fallback font is nearly as wide as JetBrains Mono, so layout races around the web font load show only on Linux.
- A Frontend job that is red with every test passing and one unhandled error attributed to a test file (`this.win.requestAnimationFrame is not a function`) means a CodeMirror `EditorView` was left alive: focusing it arms a 10 ms timer that fires after jsdom is torn down. Destroy every view the file creates in `afterEach`. To reproduce, a temporary `afterAll` that clears `window.requestAnimationFrame` and waits 30 ms fails every time.

Workflows and local checks:

- Upstream's `ci.yml` stays unedited. The `upstream-ci` job pins its SHA-256 and fails when a rebase brings a changed `ci.yml`: port the change into `fork-ci.yml`, then update the pin.
- Only `Fork CI`, `Fork Release` and upstream's `Closed PR` and `Cancel runs of closed PRs` stay enabled. When a PR merges or closes, that pair cancels the PR's own `pull_request` runs that are still queued or running, mostly macOS tests waiting for the MacBook Pro; after a merge the `develop` push's Fork CI runs those tests instead. It leaves `push` and dispatched runs alone (`develop`, `rebase/**`, tags). Upstream's other workflows are disabled with `gh workflow disable`, including one a rebase brings, right after `develop` moves (`pull_request_target` runs the workflow from the PR's base branch, so it fires on the next PR into `develop`); a fork experiment's workflow is disabled when the experiment ends. Check with `gh workflow list -R audichuang/openidea`, which lists the enabled ones.
- Locally before pushing: the checks in `AGENTS.md`. The `ubuntu-remote` nextest profile leaves out the tests `.config/nextest.toml` lists for host reasons, but other tests fail on that host on upstream too (for example `ide-host`'s `remote_daemon` tests while the host is loaded): check a failure on the fork base on the same host before calling it the change's.
- If an older `rust-remote` lacks its `git ls-files` second pass, the plugin tests fail with `dist/plugin.wasm is missing` and `ide-ssh` with `E0583: file not found for module remote_url`. Send those files by hand: `git ls-files -co --exclude-standard | rsync -az --files-from=- ./ ubuntu:build/$(basename "$PWD")/`.

## Rebase conflicts

Rebase with `git rebase --onto <vNEW> $(git merge-base fork/develop origin/main)`: `develop` may sit on upstream commits past its release tag. Keep `git config rerere.enabled true`. During a rebase "ours" is the new upstream side and "theirs" the fork commit.

Before replaying, `scripts/fork/regroup.py <old base> <old develop>` regroups the fork range by path into one commit per topic (`scripts/fork/regroup-map.toml`): each path lands in one commit and the tree stays the same, so an upstream file conflicts at most once. Fix commits are plain commits, never `--fixup` (details: auto-rebase skill step 1).

A local `cargo check -p openidea` at every macOS stop of a rebase needs the user's OK; `src-tauri`'s macOS code otherwise first compiles in Fork CI's macOS job or `pnpm dev:app`.

### Mechanical kinds

`scripts/fork/resolve-conflicts.py` is the fork's own file, absent until its commit replays: run it from `fork/develop` (`git show fork/develop:scripts/fork/resolve-conflicts.py > /tmp/resolve-conflicts.py`).

- **Locale JSON** (`src/platform/locales/**`): `python3 scripts/fork/resolve-conflicts.py locale <file>` keeps upstream's side and adds the keys the fork adds, dropping keys upstream removed. A key upstream also added with the identical string, anywhere in the file, keeps only upstream's copy. It refuses when the fork changes or removes an upstream key, upstream has a key the fork adds with a different string, or the merge adds a duplicate key (a key upstream's own file already repeats is left alone). A merge without a conflict can still duplicate a locale key, because the resolver never runs: the i18n and `textCatalog` tests catch it.
- **Appended tests**: both sides added tests at the end of the same file. `python3 scripts/fork/resolve-conflicts.py append <file>` keeps both, upstream first; it refuses when any hunk edits existing lines.
- **Imports**: both sides edited the same block of one-line `import`/`use` statements. `python3 scripts/fork/resolve-conflicts.py imports <file>` applies both sides' line edits to the base, upstream's insertions first. It refuses a line in a conflict hunk that is not a whole one-line import (multi-line lists, comments, code), a base line both sides edit differently, and a name the merge imports twice.
- **Generated files** (`Cargo.lock`, `pnpm-lock.yaml`, `src/bindings.ts`, `src-tauri/tests/commands.snap`): take upstream's side, then regenerate all of them in one commit once the rebase ends: `pnpm install --lockfile-only`; `rust-remote --pull Cargo.lock metadata --format-version 1`; `rust-remote --pull src/bindings.ts --pull src-tauri/tests/commands.snap test -p openidea --test export_bindings`. Taking upstream's side drops every fork command the conflicting commit had until then. A fork crate's version follows the workspace version, so `Cargo.lock` changes on every upstream version bump.
- **Plugin fixture components** (`crates/ide-plugin/tests/fixtures/*/dist/plugin.wasm` and `plugin.wasm.sources`): take upstream's side. Upstream sometimes changes the SDK, `wit/` or a fixture's sources without rebuilding, so `plugins/build.sh --check` reports `STALE` on the untouched base. When `git diff --quiet <new base> HEAD -- sdk/rust/openidea-plugin wit plugins crates/ide-plugin/tests/fixtures` finds no difference, everything the check reads is upstream's: rebuild with `plugins/build.sh` in one commit holding only those `dist/` files, and leave the check alone. Any difference means the fork caused it: a fix commit.

Anything else is MANUAL: keep the fork's behaviour, adopt upstream's new structure.

### Standing decision: follow upstream

The user's call, 2026-11-29 and 2026-12-15: follow upstream unless the user asked for a customization (marked "the user's call" below).

- **Upstream problems.** Hand back those that affect a reserved item or break a fork feature, even outside the listed paths (window chrome follows the auto-rebase skill's step 3c). If attribution is uncertain, treat the problem as fork-caused only when data loss reproduces on the rebased fork. For other upstream findings, both those reproduced on the unmodified new base (even data loss) and those that cannot be reproduced there, add a row to `docs/fork/known-issues.md` and list it in the rebase notification, without a fix, new flag or handback.
- **Dropping a fork fix in favour of upstream's code.** First reproduce on the new base the bug that fix guarded. When it still reproduces, keep the fix as an upstream PR candidate (its code and tests ported onto upstream's structure, changing only the wiring, not redone another way), and do not count it as a "fork variation" to drop.
- **"Drop once the base contains upstream PR N".** Such a line was written before that base existed and records what the PR set out to fix. At that rebase rerun the guard's own reproduction (its fork test, or the steps in its issue) on the new base, every case it covers and not only the one the PR fixed. Do the same before a fork-slim PR drops a guard ahead of a rebase. Guards dropped on the PR's word alone have brought back the data loss they stopped.
- **Everything else** takes upstream's behaviour as it ships: no fork flag that keeps the old behaviour as the default.

When upstream splits or moves a file the fork changed, take upstream's files and move each fork hunk to the file that now holds that code, imports and dynamic `import()` paths included. `pnpm typecheck` and `scripts/fork/rebase-audit.py`'s residual list confirm nothing was left behind.

### Standing decision: .gitignore

Upstream's `.gitignore` has its own "Local AI agent files" block. The fork replaces that block with its own, which keeps the agent files tracked (`.claude/*` with `!` exceptions for the fork's skills, `settings.json` and `hooks/`). On a conflict keep the fork's block and take upstream's other `.gitignore` changes.

Then check that `git check-ignore --no-index AGENTS.md CLAUDE.md .agents/skills/fork-verify/SKILL.md .claude/skills/fork-verify .claude/settings.json .claude/hooks/rebase-lock-merge-guard.sh` prints nothing (`git ls-files` would pass anyway: it lists tracked files whatever `.gitignore` says). A new fork skill needs its own `!.claude/skills/<name>` line there.

### Standing decision: the updater

The updater runs upstream's code (the macOS PAC, the resumable download in `updates.rs`) with five fork leaves, each one call in an upstream file (the user's call, 2026-12-13). When upstream changes the updater, keep the five calls:

1. `fork_updater::endpoints` replaces upstream's endpoint list in `update_endpoints`, so a fork release checks only its configured fork endpoint (or `OPENIDEA_UPDATE_ENDPOINT`). Upstream's channel picker, source picker, CNB mirror and the update notice's "Retry with CNB" stay visible with no effect.
2. `fork_updater::with_auto_proxy` gives the Windows updater the WinHTTP PAC / WPAD decision (`ide_http::system_proxy`, Windows only): upstream reads a PAC on macOS only, and the user's company machine is Windows. It applies only when exactly one endpoint is configured, since the updater shares that decision across all endpoints.
3. `one_route` (in `download_settings`) drops the GitHub mirror when Windows uses the system's automatic proxy, because a download tries every candidate URL on the one route its check decided.
4. `fork_updater::download_client` (in `updates.rs`) makes upstream's resumable download take the route that check took (`Update::proxy` / `no_proxy`), since the shared HTTP client reads no PAC on Windows.
5. `fork_update_install::install` stages a Windows download until the quit flow ends (`install_staged` in `RunEvent::Exit`); elsewhere it is upstream's `update.install`. A restart, ours or the WebView2 recovery's, reopens the app after installing; any other exit the app accepted installs without reopening; a Windows shutdown or sign-out, which sends no `ExitRequested`, installs nothing.

A PAC for Windows in `ide_http::client` itself is an upstream PR candidate; it would retire `one_route`, `download_client` and `with_auto_proxy`.

### Standing decision: macOS window groups

Project window groups run on upstream's AppKit layer as it ships (the user's call, 2026-12-02): `src-tauri/src/{macos,titlebar,window_groups}.rs`, the group model in `crates/ide-workspace/src/window_groups.rs` and the closing flow (`CloseState` in `windows.rs`, `closeGuard.ts`). Window behaviour upstream already handles (groups, tabs, fullscreen, closing) takes upstream's way, and a fork fix that only differs in detail is dropped; only what upstream has no answer for stays (the user's call, 2026-12-03).

- On a conflict in these files take upstream's side and re-apply only what the fork still adds, below. `titlebar.rs` and `closeGuard.ts` carry no fork hunk: take upstream's whole file.
- Do not revert upstream's window-group commits, and do not bring back the fork's old mirror of AppKit's tab group, its frame catch-up after a resize or join, or its sequential close. A bug that seems to need one of them gets reproduced on upstream's layer first.
- The three fixes on upstream's layer below (frame restore, no join during a transition, saved frame for a tab moved to its own window) are upstream PR candidates. Once one is sent, its entry names the upstream PR, how upstream's code differs, and what the fork keeps beyond it. When a new base contains that PR, take upstream's side, drop the fork hunk, and keep only the named remainder, after reproducing it on the new base. Dropping such a hunk is a dropped fork commit on the window-chrome paths, so "Reserved for the user" still applies.

What the fork keeps:

- **Fullscreen in the saved session.** A quit in fullscreen reopens in fullscreen; upstream saves neither the groups' nor the main window's state.
  - Each entry of upstream's `window-groups.json` (`SavedWindows`) carries a `fullscreen` flag (`#[serde(default)]`), and `main-window-fullscreen.json` holds the main window's (`src-tauri/src/window_frames.rs`): `main_was_fullscreen` reads it in `create_main_window`; `save_main_fullscreen` writes it in `save_before_quit` and, when `main` closes without a quit, in `lib.rs`'s `CloseRequested` handler.
  - `src-tauri/src/window_groups/fork_fullscreen.rs` holds the rest: `members` and `mark` in `persist` (read before the save lock: on macOS it asks the main thread, which `save_before_quit` blocks); `before_grouping` and `after_grouping` around `restore`'s merge loop (`main` leaves fullscreen before tabs move in, then the shown tab of each group saved in fullscreen enters it); `save_before_quit` (`app_quit`, and the Dock quit in `lib.rs`).
  - `window_frames.rs` makes a window that quit in fullscreen leave fullscreen at its windowed size, not screen-sized.
- **Restore while `main` shows Welcome** (the user's call, 2026-12-13, not sent upstream). `restore` takes `main`'s root as an `Option` instead of returning without one: each group then opens its selected tab and the first restored window anchors the plan. `src/platform/forkStartupProject.ts`, awaited in `windowGroups.ts` and settled by `reopenLastProject` in `welcome/session.ts`, makes the frontend call it once `main` knows its startup project, so `project.ts` carries no fork hunk. On Windows, `reveal_deferred_window` in `windows.rs` also returns early for a tab that is no longer its group's selected one (`hidden_tab`), or the delayed reveal brings back a tab the restore already hid behind another; no macOS check sees this hunk.
- **The merge of both with upstream's dormant tabs** in `restore()` (`src-tauri/src/window_groups.rs`): a woken dormant selected tab's new label takes its fullscreen entry, `closed_meanwhile` skips dormant labels (a dormant tab has no window, and counting it as closed aborted the whole restore), and `wait_until_tabbable` runs in front of the dormant-aware `merge`. Dormant tabs and Hibernate Tab themselves are upstream's.
- **AppKit helpers** in `src-tauri/src/macos/fork.rs`, re-exported so `macos.rs` keeps only the `sync_tab_group` check and the frame restore: fullscreen-transition tracking (`observe_fullscreen_transitions`, `fullscreen_transition`, `group_in_fullscreen_transition`), `in_fullscreen*` and `tab_mates`.
  - tao marks every tab a fullscreen group ever showed as fullscreen, so `is_fullscreen()` goes stale: `in_fullscreen_space` looks at the shown tab only.
  - Moving a tab while AppKit is still settling a transition raises NSInternalInconsistencyException.
- **Escape in fullscreen.** The page's Escape is upstream's `fullscreenEscape.ts`. The fork adds `keep_full_screen_on_escape`, a `cancelOperation:` that does nothing, for an Escape that reaches the window itself before the page has focus. Once an upstream release guards that Escape, take upstream's and drop the function and its call in `windows.rs`.
- **Frame restore after joining a fullscreen group** (#654). `switch_tab_group_now` in `macos.rs` restores each non-fullscreen member's frame after `addTabbedWindow` into a fullscreen anchor (the `windowed` frames and the `setFrame_display` loop).
  - Upstream PR 10458 (in the base) fixes the original sequences without it, but not AppKit selecting a hidden tab on its own (the Window menu) after a New Tab joined the fullscreen group: without the restore that tab leaves fullscreen at 0,30 screen-sized. Reproduced through `setFocus` on the hidden tab; a real Window-menu click is untested.
  - Upstream closed the fork's own fix, l0ng-ai/openidea#7472, unmerged: restoring the frame may draw the hidden tab's first frame at window size inside the fullscreen Space.
  - The restore stays until the user decides that case (handed back 2026-12-19, #1189). `flush_deferred_joins` goes through `switch_tab_group_now` too, so the restore covers a deferred join.
- **No join during a fullscreen transition.** The check in `sync_tab_group` (`tab_join_blocked`, from `tab_join_blocker` in `ide-workspace`, with its `IdeResult` return) refuses while the group or a joining member is entering or leaving fullscreen; a plain tab switch is never blocked. The wait (`wait_until_tabbable`) runs in `join` (at the start, and again after `show_replacement` wakes a dormant tab of a fullscreen source group, or the join is refused and both groups come apart; `show_replacement` then runs once more, since the tab it showed may have closed during that wait and would leave the dormant tabs without a window), before Merge All's model merge and in the group restore. Merge All's warning notification (`src/features/app/windows.ts`) stays as long as a refusal does.
  - Upstream PR 9854 (in the base) joins the model at once and defers the native join (`DeferredJoins` / `flush_deferred_joins`), but misses two races, both seen without the fork's half (next two points).
  - A second join racing a deferred one aborts the app. B and C are in one group with C shown in fullscreen; C starts leaving, `join(A, C)` is deferred, then `join(B, A)` at once. DeferredJoins checks the model's B and A, not B's native group still showing C mid-exit, and `setSelectedWindow:` raises (`windowToTakeFrom should be in FS`, "Rust cannot catch foreign exceptions").
  - A deferred join whose anchor then moves to another group leaves the old group's native tabs unsynced.
  - Upstream PR candidate. Drop the fork's half only once upstream handles both and both sequences pass.
- **Saved frame for a tab moved to its own window** (a fork fix, not sent upstream). The window-state plugin skips a window built as a new tab, so it has no entry when that tab later becomes its own window. `patch` in `window_frames.rs` adds the entry.

**Hibernation and unsent agent text.** Upstream's dormant tabs and Hibernate Tab free memory; the fork no longer unloads idle windows itself (the user's call, 2026-12-18). Upstream keeps a tab awake while it holds unsent Agent images (`unsentAgentImages`). The fork's guard keeps the rest: `fork.agentDraftUnsaved` (`src/features/agents/forkDraftGuard.ts`, one call in `src/features/agents/index.ts`, read by `installHibernationGuard` in `src/features/app/windows.ts`) holds a tab awake while any composer draft has text or files or a queued message is being edited. Narrowing it loses text on reload: composer storage is one key every desktop window rewrites whole, skips inline message edits (`edit:` keys), keeps 50 drafts, drops text over `MAX_SAVED_DRAFT_CHARS` and swallows a failed write, and a queued message being edited lives only in memory. Upstream PR candidate.

### Standing decisions: Git

- **Push dialog defaults** (the user's call, #224): the multi-repository Push dialog (⌘⇧K, Commit and Push) starts with no repository checked and offers Select All / Select None (`defaultPushChecked`, `forkInitialPushChecked` and `ForkPushSelect` in `src/features/vcs/forkPushSelect.tsx`, called from one line each in `remoteUi.tsx`). Keep this when upstream changes its own default (it checks every repository with outgoing commits, and those Commit and Push just committed); upstream's preselection stays behind `forkPushChecked.upstream` (`src/features/vcs/forkPushChecked.ts`), off by default. Push… from one repository's branch menu still checks only that one, and a branch picked in several repositories checks those. The dialog's layout and repository colours are upstream's.
- **Repository picker**: a view with its own repository picker (Git Graph, the GitHub pull request's connected repository) acts on that repository, and every action it fires on one repository (Fetch, Pull, Push, Continue / Abort, Stash, Rollback) names it, as `{ repo }` or through the Git Graph bridge's `focusRepo` first. Without it a `vcs.*` action silently falls back to the editor file's or the VCS-selected repository.
  - Scoping must not rewrite the main Log's filters (Show Git Log opens a `Log: <repo>` tab instead).
  - Entry points without a picker (the branch popup's top level, the Git menu, Update Project) stay on every repository, as in IDEA (the user's call, 2026-11-19).
  - Test such a fix with at least two repositories and the VCS selection on the other one.
- **Background fetch** is upstream's incoming check alone (`vcs.git.incomingCheck` + `incomingCheckInterval`; the user's call, 2026-11-18): take upstream's `src/features/vcs/incoming.ts` as it is, with no fork auto-fetch setting.
- **Annotate** Colors are upstream's (the user's call, 2026-11-28): take upstream's `src/features/vcs/blame.ts` as it is. The fork keeps only its four-digit year in the date column, one line in `formatDay`'s short form (`src/platform/dateFormat.ts`, also the Code Vision author date) with upstream's two `dateFormat.test.ts` expectations matching it.
- **Git Graph drawing** uses the Git Log's default presentation (IDEA's long-edge arrows: `hideLongEdges → compactLanes → straightenLaneChanges`), reached through the Git Graph bridge, never a lane per branch: that drew about 500 segments a row on a merge-heavy 20k-commit history and scrolled at about 30 fps.
  - `src/features/vcs/gitGraphPresent.ts`, a fork-owned file in an upstream directory, ports upstream's `hideLongEdges` (and its two constants) to continue from the previous page, and drops the stubs of lanes still open at the last loaded row.
  - When upstream changes `hideLongEdges`, `LONG_EDGE` or `LONG_EDGE_STUB` in `src/features/vcs/graph.ts`, the test `ports upstream hideLongEdges exactly` in `gitGraphPresent.test.ts` fails: port the change, do not loosen the test.
  - Two drawing problems upstream's Git Log shares are left as upstream draws them (#409).
- **Git staging mode** is upstream's (`stagingChecks` / `inclusionChecks` in `src/features/vcs/staging.ts`) plus IDEA's choice of repositories (the user's call, 2026-11-29). When upstream changes its staging files, keep its code and re-apply only the exclusion parameter.
  - With several repositories, a checkbox on each repository row (under Staged Changes, or Unstaged Changes for Commit All) records the unticked ones in `stagingExcludedRoots`, and `inclusionChecks` leaves their files out. The commit, the plugin `commit.pending-commit` API, before-commit checks and the Commit button all see the same set (`currentPlan()`, `src/features/vcs/commitSelection.ts`). The staging area therefore always groups by repository.
  - A commit in staging mode takes the whole index, so every commit entry point upstream adds that commits picked files (such as Commit File… and Commit Changelist…) is hidden or refuses while staging mode is on (`stagingAreaOn()`, the `vcsStagingArea` context key from `trackStagingContext` in `changelistsUi.tsx`).
  - Upstream's own staged-repository selection (`excludedStagedRepos`) stays behind `forkStagingRepos.upstream` (`src/features/vcs/forkStagingRepos.ts`, checked in `stagedRepositoryScope`), off by default.
- **Sparse checkout**: status asks git (`sparse_checkout` in `crates/ide-vcs/src/status.rs`, in both `status` and `status_paths`). gitoxide skips skip-worktree entries, so a tracked file outside the cone that is written back with other content never shows in Changes on upstream's code (test `sparse_checkout_lists_a_tracked_file_written_back_outside_the_cone`). An upstream PR candidate: drop it at the rebase onto a release that fixes it.
- **Blocked lazy fetch on Git 2.34.1**: `run_status` also retries with `--no-renames` on `fatal: transport '…' not allowed`, which that Git prints instead of the promisor message when Restricted Mode blocks a lazy fetch. Also an upstream PR candidate: drop it at the rebase onto a release that fixes it.
- **Plugin status and trust**: the fork keeps the `status` half of `plugin_vcs_reads_respect_workspace_trust` in `crates/ide-host/src/plugins/api/tests.rs`. Upstream tests the plugin API's status only for the clean filter in Restricted Mode, not that a trusted project's status runs the project's Git rather than the global one.
- **Branches pane** follows upstream. `logBranches.test.tsx` keeps the fork tests "runs %s in the single repository of a writable log" and the ClipCode and repository colour tests, which upstream does not cover.
- **Included blame config** (upstream PR candidate, not a slim item): `revision_blame` in `ide-vcs` `write.rs` also stamps every config file it read (global, system, includes). The cached `gix` handle reopens only for the local config, so without it, setting `blame.ignoreRevsFile` in an included or global config file leaves Annotate on the old blame (test `a_list_named_in_an_included_config_file_refreshes_the_cached_blame` in `blame_ignore.rs`). Drop it once upstream refreshes on those files.

### Standing decisions: editor, diff and clipboard

- **Open in New Window** follows upstream (the user's call, 2026-12-15): a project text tab opens upstream's lightweight editor window, without ClipCode or language features. Upstream bugs in that window go upstream as PRs, not fork patches. Known and not guarded: a dirty tab opened through a symlink that is retargeted before the handover loses its edits (upstream PR candidate).
  - The fork keeps one dirty check in `detachTab` (`controller.ts`), after upstream's `keepDiskChanges` save: input that arrives while saving leaves the tab dirty although the save succeeded, and the new window would open the older disk text ("keeps the tab and opens no window when typing during the save leaves it dirty", `detachTab.test.ts`). An upstream PR candidate. The fork test "keeps the tab and opens no window when the file changed on disk" passes on upstream's save and stays.
- **New windows** are placed as upstream does, also from a fullscreen group or with Prefer tabs = Always, and join the group when `general.openProjectIn` is `tab` (the user's call, 2026-12-10).
- **Finder-copied file paste** (2026-12-13; not a customization the user asked for): on macOS, text pasted while Finder has files on the clipboard is their paths, not their names. It has three parts with separate drop conditions.
  - _Paste guard_: `text()` in `crates/ide-clipboard/src/lib.rs` returns "" when the pasteboard holds a file list (the guard at the top of its macOS body), so a paste reads the files. The name match below does not replace it: Finder's text is `\r`-separated display names. Drop it only once an upstream release fixes Finder-copied file paste on macOS for every paste that goes through `readClipboardText`; upstream PR 9890 (in the base) fixes only Markdown's context-menu Paste.
  - _Plugins_: because of that guard, `text_with_files` / `clipboard_text_with_files` give plugins both the text and the files, in `crates/ide-clipboard/src/fork.rs` (beside ClipCode's `compression_sizes`) and `src/features/plugins/forkClipboard.ts`. The upstream files keep only the `pub use`, the command in `src-tauri/src/commands/clipboard.rs` and one call in `runtimeUi.tsx`. Take upstream's side and drop this chain once an upstream release gives plugins the paths.
  - _Name match_: `readClipboardText` in `src/platform/clipboard.ts` treats text equal to the copied files' names as the file list and gives the paths to the caller's formatter (upstream compares only the Windows path list). A terminal Paste gets the quoted paths, a Markdown editor `[](relative path)`, the plugin fallback the names; an ordinary editor's formatter writes the file names, and a caller without a formatter keeps the clipboard's text. Drop it only when upstream's terminal Paste gives the full paths after a Windows project-tree copy, which puts the file names on the clipboard as text beside the file list (upstream's `set_files`; fork test "formats the file list when the text is the copied files' names" in `clipboard.test.ts`). An upstream PR candidate.
- **Closing a document's last tab** waits for typing still on its way to the backend before deciding whether there is anything to save: `await model.sync.whenIdle()` in `release` (`src/editor/core/model/document.ts`), after upstream's first `canRelease()` check and followed by another, so an undo back to the saved text that is still in flight saves (fork test "saves typing made while an undo back to the saved text was in flight when the last tab closes"). Upstream PR 9817 covers only the split-tab handoff.
- **Copying selected text**: `copyText` in `src/ui/selectableText.ts` rejects when the clipboard write is refused instead of copying the live selection with `execCommand("copy")`. It takes upstream PR 9837's second argument unused, so upstream's call sites type-check, and upstream's test "falls back to copying in the pane's own document when the clipboard API refuses" is left out. The fork also keeps its `CommitDetails.tsx` reads of the detached window's own document (`PopupDocument`, `ownerDocument.getSelection()`) and their test.
- **Disk conflicts** show upstream's "changed on disk" notification with its Load Changes from Disk button, as upstream ships it: without the button a conflicted buffer with unsaved changes could only be saved over the file or closed without saving. On upstream the button outlives the conflict: pressed from the Notifications tool window after a save and more typing, it replaces that typing with the disk text (#574).
- **All-in-one diff** virtualization is upstream's. On top, a block with unsaved edits or focus stays mounted when scrolled away (`CombinedDiff.tsx`, `combinedDiffVirtual.test.tsx`).
- **Diff and deployment comparison windows** save and hand a read-only file's changes to the project window as upstream does (`saveAndHandOff`). The user accepted upstream's behaviour for a change the backend makes after the last save (a plugin's or an MCP edit of a file only the comparison holds is dropped with the last reference; the user's call, 2026-12-13). Git operations and Synchronize go ahead on what is on disk when a comparison holds unsaved changes to a read-only file (`docs/fork/known-issues.md`).

### Standing decisions: phone, agents and Maven

- **Phone reconnect** (the user's call, 2026-12-14): a phone that reconnects in place follows upstream, even though upstream resends an edit whose fate a disconnect hid and can wipe another window's later change. The user does not use the phone client: a rebase review that reproduces this again adds no fork switch, and it is not an upstream PR candidate.
- **Agent task groups and pins** sync across devices through the host as upstream ships it (the user's call, 2026-12-15). Two losses reproduced there are accepted and go upstream, not fixed in the fork: a desktop that opened a project twice with no list publishes an empty one that replaces another desktop's groups at its first sync, and switching projects drops edits still queued behind an unanswered write.
- **Add as Maven Project** (the user's call, 2026-12-15, #993): the context menu of a `pom.xml` or a folder and the banner's Load Maven Project import the linked project at once. Upstream only links it, so the model waits for Reload or stays unsynced. The fork's hunks:
  - `setLinked` in `src/features/build-tools/store.ts` arms `linkImport` after a successful write, with the POM as the backend stored it (the `settingsSet` reply: a symlink's target, the model's `pom`).
  - `importLinkedPom` takes it once after the reload that the settings change schedules (`scheduleLoad` in `index.ts`; a sync started before that reload would lose its result to the generation bump) and requests one Maven sync when that reload shows that POM. One still excluded under an unlinked parent does not.
  - A full Maven sync started meanwhile, Stop or a project switch clears it. When that reload overlaps another model read, the link stays link-only as upstream, never a later surprise sync.
  - `linkage.test.tsx` says "imports it once" where upstream's test says "without importing it", plus tests of its own. A discovered subproject that is already in the model still gets no folder entry, as upstream.

### Check after a rebase

Upstream's tests can't see the fork's behaviour in three places:

- **Real fullscreen Space.** When a rebase touches `titlebar.rs`, `macos.rs` or window chrome, put a group into its own fullscreen Space and click the page toolbar and the tab row for real, away from the top edge, and once more with the menu bar shown in fullscreen (`AppleMenuBarVisibleInFullscreen`). A strip that covers the clicks, or a resize loop at high CPU, is the failure.
- **Git staging mode** with several repositories: the repository checkboxes and the hidden commit entry points above.
- **Diff layout and editor themes.** When a rebase touches `src/features/vcs/DiffEditor.module.css`, keep the panes, scroller and gutters filling through flex with a `0%` basis, never a `height: 100%` chain (the comment there says why), and keep every `EditorView.theme` / `baseTheme` at module level (`src/editor/core/cm/themeOnce.test.ts` mounts the ones it lists twice and fails when one is built per editor). Either regression brings back about 90 ms of frozen frames on every diff switch.

### Standing decision: small hunks to drop on conflict

Fork slim, 2026-12-13: these hunks are neither customizations the user asked for nor guards against a reproduced upstream loss, so they stay until they get in the way. At a rebase where one of them conflicts, take upstream's side and drop the fork hunk. For a dropped or loosened test the review only checks that the file now matches upstream there and that the hunk is on this list; both true is not weakening a gate. A test not on the list goes through the merge gate's review like any other ("Reserved for the user").

- **Tests that pin upstream behaviour:**
  - `homeEditorLiteral.test.tsx`, `executePopupLiteral.test.tsx` and `gitMenuDialogsLiteralBranch.test.tsx` (`Select`'s `verbatim`); the `multiRepoRollback.test.ts` and `branchFilterPopup.test.tsx` additions (check they pass on upstream's code first); `backendLiterals` in `textCatalog.test.ts`.
  - `ide-vcs` `tests/integration/repo.rs`: the tests from the old fork blame cache, restricted mode and partial clones (`contents_blame_commits` and the other blame tests, `restricted_*_promisor_transport`, `pending_changes_stages_same_size_edits…`, `status_reports_git_error_when_fallback_fails`).
  - `ide-vcs` `blame_ignore.rs`: the tests at its end (a custom `blame.ignoreRevsFile` refreshing the same `Repo`'s cached blame, a padded value trimmed), which upstream does not test and which run on Windows, unlike upstream's Unix-only `blame_cache`.
  - `publishes_without_running_a_pre_push_hook` in `settings_repo.rs`; `a_build_reload_makes_java_analyzer_import_again` in `ide-lsp` `mock_server.rs` (or send it upstream as a test-only PR).
- **Test speed:** the `// @vitest-environment node` headers and fake timers spread over several topic commits (`scripts/fork/regroup-map.toml` says which holds a given file), among them `projectColor.test.ts`, `graph.test.ts`, `perf/lib/report.test.ts`, `visibleColumn.test.ts`, `diffBlame.test.ts`, and fake timers in dialogs, findPopup, completion, store, agentRegistry and `logUiFeatures.test.tsx` (its Repository button line follows the FilterBar change); `start_polling`'s `interval` parameter in `ide-vfs` `watch.rs`.
- **Tests the fork tightened:** `previewNavigation.test.tsx` (`saveAll` returning void), `refactorThis.test.ts` and `runKind.test.ts` (checking the document changed), the tempdir path of `manifest_lines_are_at_most_72_bytes` in `java_cmdline.rs`, the fail-instead-of-skip without a JDK and the 5 s query timeout in `ide-run` `process.rs` and `ide-sdk` `tests.rs` (upstream CI installs Java), the `isTauri` mock in `src/editor/lsp/lsp.test.ts`.
- **Small code changes:**
  - the find module scope that skips trimming and `resolveDirectory` in `search/find/store.ts` (with the blank-scope `it.each` in `findScopes.test.ts`); `.catch(() => {})` on `writeClipboardText` in `services/dashboard.tsx` and `docker.tsx`; the `window_is_fullscreen` handler removed from `e2e/pluginMarkerIcons.spec.ts`; `verbatim: true` in `github/create/DirectionSelector.tsx`.
  - the `diffKey` and `stoppedActions` exports (their fork tests move to public behaviour); the two `StashesPanel.tsx` hunks and `stashListRefresh.test.tsx` (drop them once that test passes on upstream's panel).
  - the pre-commit line in `package.json` (the cargo `PATH`, the install when `node_modules` is missing, the skip on branches without a `package.json` such as `pr-assets`, and the worktree-local `lint-staged`, still called by name so knip counts the dependency). When it is dropped, also drop the sentences about the fork hook in `AGENTS.md` and `.agents/skills/openidea-upstream-pr/SKILL.md`.

These two are not slim items:

- The three fork tests in `crates/ide-http/tests/pre_request_scripts.rs` (microtask boundaries of the `rquickjs` upgrade) stay.
- `build_dock_tile` in `src-tauri/build.rs` watches the framework it builds and gives the binary its source's modification time. The framework is outside `target/`, so without this a restored target cache leaves it out and the macOS bundle step fails after the whole compile. An upstream PR candidate; drop it once upstream rebuilds a missing framework.

## Reserved for the user

The unattended rebase reviews MANUAL resolutions itself (below), except when a hand-resolved conflict or a fix commit touches these paths. They need the real app on the user's screens or a decision outside this repo, so the run hands the lock back (needs-human) and never approves it itself; the coordinator approves it once a Fable pre-review agrees, without waiting for the user (the user's call, 2026-12-21).

Technical calls outside these paths (whether a resolution is right, whether a finding holds or blocks a release) are settled by the run with a Fable reviewer, who rules on evidence and cannot waive the skill's conditions, not handed to the user.

Window chrome (the first item) is the exception: the run builds the dev app on the Mac mini and checks it there itself (the skill's step 3c, following `fork-verify`'s `features/window-tabs.md`), and hands back only when a check fails or cannot run, or when another path below is hit too (it still checks chrome first).

- macOS window chrome and project window groups: `src-tauri/src/{macos,window_groups,titlebar,window_frames}.rs`, `src-tauri/src/window_groups/frames.rs` (Windows and Linux presentation of a group), `src-tauri/src/window_groups/fork_fullscreen.rs`, `src-tauri/src/macos/fork.rs`, `src/workbench/WindowGroupTabs.*`, `src/workbench/TitleBar.*` (AppKit chrome is invisible to every automated test). Most of it is upstream's own code, so an upstream change here is the usual trigger, not a conflict. Step 3c does not cover the menu bar shown in fullscreen (a global `defaults` change), notched displays or tab drags.
- The ClipCode format: `crates/ide-clip/**`, `docs/clipcode/**` (a four-repo contract, "Platform scope").
- The update chain: `src-tauri/src/{fork_updater,fork_update_install}.rs`, `crates/ide-http/src/system_proxy.rs`, `.github/workflows/fork-release.yml`, `.github/actions/fork-release-setup/**` (a broken updater cannot fix itself on the user's three machines).
- Anything that weakens the gate: a fix commit that changes `.config/nextest.toml`, adds a test filter or skip to `fork-ci.yml`, deletes, ignores or skips a test, adds an inline suppression, a baseline or allowlist entry, or loosens an existing assertion (a green CI the fix itself produced proves nothing). Exceptions: the auto-rebase skill's step 3b.

Upstream's own changes to the window-chrome paths count too, in every mode (CLEAN and MECHANICAL included), conflict or not, renames by their old and new paths; so does a dropped fork commit that touched any of these paths.

## Unattended rebase

- The Orca automation "OpenIDEA fork 自動 rebase" fires hourly at :37. Its precheck (`.claude/skills/openidea-fork-auto-rebase/scripts/precheck.sh`, read from `fork/develop`) lets the agent run only when upstream published a newer Release than the fork base, a rebase lock went stale or obsolete, a fork base is still unreleased, or the user approved a needs-human PR or a held release (below).
- The agent follows the `openidea-fork-auto-rebase` skill in a fresh worktree on `fork/develop`. CLEAN, MECHANICAL, and MANUAL that passes its own review outside the paths "Reserved for the user", move `develop` and release; anything else leaves the `rebase/vX` lock and a PR marked needs-human, with a Bark notice either way. How it classifies, reviews and hands back is in the skill.
- To hand a needs-human PR back after review, comment with `<!-- auto-rebase:approved <full sha of the rebase/vX tip> -->` as the first line; the next hourly run moves `develop` and releases without redoing the rebase or the gates. The approval settles only what needed the user, never a red Fork CI or a Release upstream withdrew since. Pushing to `rebase/vX` afterwards voids it, and so does a later needs-human comment: to withdraw an approval, post the needs-human marker yourself.
- When asked to wait for release approval, post `<!-- auto-rebase:hold-release <full sha of the rebase/vX tip> -->` before pushing `develop`. While the lock exists, the hold survives PR closure and never expires. Only a later `approved` from `audichuang` for that same current tip resumes it, even if the run died before recording `develop-moved`. The automation must never approve itself. To decline, leave the lock in place without approving and ask the coordinator to arrange a rollback. Deleting the lock can trigger an automatic release.
- While a rebase lock exists, hold merges into `develop`; a merge meanwhile makes the lease fail, and the run carries the new commits onto the lock when it can prove nothing is lost (otherwise the next run starts over). The `.claude/settings.json` hook (`.claude/hooks/rebase-lock-merge-guard.sh`) refuses `gh pr merge` while a `rebase/*` branch is ahead of `develop`; if the user still wants the merge, carry `old-develop..develop --no-merges` onto the lock afterwards, before approving it.
- The skill and its scripts live in `.claude/skills/openidea-fork-auto-rebase/` and change through a PR. Only the automation definition, `BARK_URL` (Doppler `shioaji`/`dev`) and `~/.config/fork-automation/precheck-alert.sh` live on the machine.

## Release

Version and tag:

- Version `vX.Y.Z-fork.N`: X.Y.Z is the fork base, N counts up per base from 1.
- Every fork base gets released. Whoever moves `develop` onto a new base (the automation, or a rebase done by hand in a session) tags `vX.Y.Z-fork.1` once the commit has Fork CI evidence (below), in the same session; the hourly precheck's RELEASE mode is only the backstop.
- Move `main` and push an annotated tag in one atomic push. The tag message is the release notes, in Traditional Chinese: the fork base, upstream's user-visible changes since the last release, the fork's user-visible changes.

  ```sh
  old=$(git ls-remote fork refs/heads/main | cut -f1)
  git tag -a vX.Y.Z-fork.N <sha> -F notes.md && git push --atomic --force-with-lease=main:$old fork <sha>:refs/heads/main vX.Y.Z-fork.N
  ```

- Wait with an explicit target and `-R audichuang/openidea`: `gh-wait run <run id> -R audichuang/openidea` for a specific Fork CI run (`gh-wait commit` also returns on another branch's run of the same commit), `gh-wait tag vX.Y.Z-fork.N -R audichuang/openidea --workflow fork-release.yml` after the tag push. A bare `gh-wait` in the main checkout waits on its own stale `develop`.
- A tag's release run uses the workflow at the tag's commit, so a release that failed on the workflow itself is not rerun: once the fix is on `develop` with green Fork CI, release it as the next `fork.N` and leave the failed tag.
- After rewriting fork history in a way that moves the `vX.Y.Z-fork.N` tags, move `main` to the rewritten commit of the newest tag as well. Tag rulesets refuse moving or deleting a `v*-fork.*` tag and let only an admin create one: before such a rewrite set the ruleset `fork release tags: no move or delete` to `disabled` (`gh api -X PUT repos/audichuang/openidea/rulesets/<id> -f enforcement=disabled`), and back to `active` afterwards.
- Pushed tags and `backup/*` branches keep released commits reachable after a rebase rewrites `develop`.

Fork CI evidence for a tag:

- A tag needs a Fork CI run of the same commit with every required job green, finished or not. The conditions are in `.github/scripts/fork-ci-evidence.sh` (a develop or `rebase/**` run, push, dispatch or schedule, that skipped nothing required but `Text catalog` and left no job group out, no failed required job in any run of that commit that started before the required jobs finished); the release workflow runs it itself and stops without a pass.
- Required is every job except `Rust tests (macos-latest)` and the `E2E` shards, plus the macOS job's `Clippy (macOS)` step. Those two run long or flake, so they report after the release: a red one is judged by "Merge gate" (a test red twice in its job is real and not rerun, except that one red on `openidea-mbp` is first rerun on hosted runners) and gets an issue and the fix in the next `fork.N`, and a bug that only the macOS tests catch reaches the user's Macs first. The owner accepted that on 2026-12-09. Which jobs a PR merge waits for is in "Merge gate".
- The develop push's own run can still be going at tag time; if it turns red afterwards, treat it like any red run (issue, fix) and do not withdraw the release. A red develop push run comments on the Fork CI failures issue as a record, without @-mentioning the owner.
- A develop push that only touched docs or the workflow itself skips jobs and is no evidence: run `gh workflow run fork-ci.yml --ref develop` for a full run.

Builds and candidates:

- The tag push runs `.github/workflows/fork-release.yml` (what it checks, builds and publishes: its comments). Both platforms must succeed before it publishes: a Windows failure blocks the release like a macOS one, since both are in daily use. Re-running it on the same tag replaces the assets and notes.
- Every `develop` push builds a release candidate that a matching tag publishes without rebuilding, and a newer develop push queues its candidate behind the one in flight instead of cancelling it (GitHub keeps only the newest one queued). Tag a commit whose candidate finished or is running: a commit whose queued candidate was replaced has none.
- A push that touches only docs (the `paths-ignore` list in `fork-release.yml`) builds nothing and cancels nothing; to release after one, tag the last develop commit that built a candidate, since those docs do not ship in the app.
- `gh workflow run fork-release.yml --ref <branch>` builds a candidate for another branch's final commit while its CI runs.
- A tag reuses the oldest successful first-attempt candidate from `develop` or `rebase/**` with the same commit, version and both platform artifacts, and waits while any such candidate is still running, not only the newest, until 330 minutes after it was created and for at most 330 minutes in all (`.github/scripts/fork-release-reuse.sh`). With no match, the tag builds both platforms. A locally built or signed app, or its `target/`, cannot stand in for a hosted build.
- Candidate and tag builds share `.github/actions/fork-release-setup`, so a `CARGO_*` variable added to only one side breaks the cache. Only a `develop` candidate saves the release target cache.
- At home the macOS build runs on `openidea-mbp` through `FORK_MACOS_RELEASE_RUNNER` ("Merge gate"). It skips the hosted target and pnpm caches (their absolute paths do not match), builds cold every time (about 19 min) and removes `target/` in its last step, so it saves no cache for hosted runs. Windows stays hosted and is then the long pole (about 63 min).
- To try a workflow change without releasing, push a `fork-release-dryrun-<anything>` tag, and delete it afterwards.

Signing and installing:

- The updater signing key and its password are in 1Password (Agent vault). Windows ships NSIS only (MSI rejects a pre-release version) without an Authenticode signature, so a browser-downloaded installer meets SmartScreen once; the app's own updates do not.
- macOS: `brew install --cask audichuang/tap/openidea-fork` once; the cask says `auto_updates true`, so later updates come from the app and `brew upgrade` leaves it alone.
- Windows: run `openidea-fork-windows-x64-setup.exe` from the release once; it replaces an official OpenIDEA install and shares its settings, like the Mac build.

CI measurement notes, for when the same question comes up again: `docs/fork/ci-notes.md`.
