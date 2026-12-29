# A red upstream CI job unrelated to the change

Follow `pr`'s `after-open.md`; this file adds what is specific to upstream's CI. Flaky tests here are usually fixed within days, so look up a test's history on `origin/main` before you cite or investigate it.

## Find out what the run tested

- CI tests `refs/pull/<n>/merge`, your head merged into the `main` of that moment. The checkout step's log names the merge commit; check it out before calling a red flaky. A red that comes from a newer `main` passes locally on your head every time.
- It works the other way too: once `main` fixes a red of its own, the next run passes without a rebase. A test `main` added the same day that fails every time is usually fixed upstream within hours: merge `origin/main` once the fix lands instead of explaining the red.
- `gh-wait` may report the skipped "PR check" of an older head as success: check that the run's `headSha` is the PR's current head.
- A Frontend job that stops at `pnpm format:check` on a file the PR doesn't touch never ran its tests. Run the whole `pnpm test` locally, not just the folders you touched (`src/settingsWindowBoot.test.ts` sits at the root of `src/`), and say so.
- A PR that changes no cargo input (only `patches/`, `e2e/`, `pnpm-lock.yaml`) can't cause a Rust red. When `main` has no finished run to cite, say in the body that the Rust code is the base's, the other platforms passed the same tests, and the same commits passed that job on the previous base.

## Prove a red is upstream's own

1. Look for a finished `main` run: `gh run list -R l0ng-ai/openidea --workflow ci.yml --branch main`. Without `--workflow` the Plugin index runs fill the list, and `--commit <sha>` can return nothing for a commit that has a run. `main`'s runs are often all cancelled.
2. Otherwise look for the same failure in other PRs' runs: `gh run list -R l0ng-ai/openidea --workflow CI --status completed`, then the jobs from `gh api repos/l0ng-ai/openidea/actions/runs/<id>/jobs`, then grep each job's log. A finished run on another PR's branch with the identical message is citable.
3. Otherwise reproduce the failure on the PR's base commit and on the current `origin/main` with the same numbers, and name both shas. Match the CI assertion message, not just the test name: a spec can fail locally another way, which proves nothing.

A test that fails locally on the base doesn't by itself make the red upstream's own. When upstream CI passes it on the base and only your machine fails it, call it intermittent in the body and link the passing job. In the other direction, many green local repeats (`rust-remote nextest run -p <crate> -E 'test(=<name>)' --stress-count 30`) support a claim but don't rule out a runner-only hang.

To reproduce an E2E red on the base without a local `heavy` slot, run Playwright's headless `workbench` on ubuntu: with the tracked files synced there, swap only the PR's files to the base version (`git archive <base> <files> | ssh ubuntu 'cd <dir> && tar -x'`), run the one spec with `--retries 0 --workers 1 --repeat-each <n>`, then swap them back. Discard the first run in a fresh directory or after `pnpm install`: a cold start often fails at the `workbench` fixture's wait for the Project tree.

## Read the logs

- While other jobs of a run still go, `gh run view <id> -R l0ng-ai/openidea --log-failed` refuses. A finished job's log reads through `gh api --allow-escape-sequences repos/l0ng-ai/openidea/actions/jobs/<id>/logs`; strip the colour codes before a grep.
- That endpoint can return a truncated log. When the failure line in the job's annotations (`gh api repos/l0ng-ai/openidea/check-runs/<id>/annotations`) is past the last line you got, wait for the whole run to finish, then read `gh run view -R l0ng-ai/openidea --job <id> --log` or download the zip (`gh api repos/l0ng-ai/openidea/actions/runs/<id>/logs > run.zip`).
- Count failures from nextest's `Summary … N failed` line and list every `FAIL [` line. A grep for the test's name also matches its PASS line, so count a job as a failure of that test, and cite its run, only when the log has the test's own `panicked at` or `FAIL` line.
- A time quoted from a timing flake is the phase the assertion measures, taken from its message (`ended after 8.03s`), not nextest's `PASS [ 11.0s]`, which includes setup.

## Write it in the body

- One bullet in How it was verified per such red: the red tests fail at the same lines in a merged PR's run (its URL). Leave out "unrelated", local pass counts and "other open PRs", and don't call a test that fails on every CI run a timing flake because it passes locally.
- After every run, drop body lines about a `main` red that no longer fails, and quote that head's run. The CI line names the run's merge commit and what it adds over the `main` commit whose red it cites, not the PR's base.
- A flake seen only in this fork's CI gets no link in upstream text: cite an upstream run or leave the run out.

## Cancelled jobs and time limits

- **A job cancelled at its time limit is a slow runner, not a red of the PR.** The log says `The job has exceeded the maximum execution time`, or only `The operation was canceled.`: add up the steps' times and compare with `timeout-minutes` in `ci.yml`. Merge `origin/main` and push once to rerun it. When the next run loses a different job to its limit, again with no failure before the cut, don't push again: in How it was verified, name each run's cancelled job, its run id and what had passed before the cancel, and go ready.
- **A cancelled log can still hold a real test failure.** Grep it for vitest's `×` and `| N failed)` lines before writing that nothing failed, and name what did. An outside contributor can't rerun a job (`gh run rerun` needs admin rights): report it to the admin, who decides whether to ask the maintainer in a PR comment.
- **Counting what passed in a cancelled log**, which has no summary line. For Playwright, count the `✓ <number> [project]` lines after `Running N tests` and write "n of N": a bare `✓` also matches pnpm's output. For vitest, add up the file lines `✓ <file> (N tests | M skipped)` from every root (`scripts/` and `perf/` as well as `src/`; logs from before v0.1.64 also have `evals/`) and subtract the skipped ones.
- **Bulk cancellation.** Upstream sometimes cancels running CI on many PRs, `main` and the maintainer's branches in the same minute, for example during a release run. CANCELLED jobs with no failing test are not reds, and a push during the wave is cancelled too. Wait with `gh-wait run <id> -R l0ng-ai/openidea -t 240 --all` for the queued `main` run, then for half an hour without bulk cancellations, then merge `origin/main` and push once. Count only `pull_request` runs as cancellations: `main`'s own push runs cancel each other whenever merges land close together.
- **Upstream's PR CI has no macOS Rust job** (`ci.yml` runs it only outside pull requests), so a green PR says nothing about macOS. For a change to Rust code, run the macOS tests through Fork CI (the section on an upstream branch below) before ready.

## Seen on unrelated branches, no fix found (checked 2026-12-26)

- `ide-lsp::integration mock_server::razor_html_requests_are_answered_on_the_html_they_were_made_for`: 2 of 20 runs on `main` failed on 2026-12-22.
- `ide-host::integration mcp::` timing tests, with timeouts of about 10 s on the Linux runner; the maintainer named it himself. Run one alone with `rust-remote nextest run -p ide-host --test integration -E 'test(=mcp::<name>)'`.
- `ide-host::integration plugin_diagnostics::typing_is_debounced_versioned_and_scoped_to_document_project_and_window_lifetimes` on Windows. Seen once; it passed on the next run. The test relies on fixed 100 ms and 150 ms sleeps.

## Local runs that are red for reasons of their own

- **Many E2E failures at once on ubuntu with `net::ERR_NETWORK_CHANGED` in the console**: the host's network interfaces changed during the run (containers starting is the likely cause, not proven). Rerun before reading the failures.
- A full `pnpm test` needs `~/.cargo/bin` on `PATH` (`scripts/smoke-paths.test.ts` spawns cargo and fails with `EACCES` without it), and must not overlap a dev-app Rust build: `perf/lib/causality.test.ts` then hits its timeouts.
- Playwright on a loaded machine, with the default workers (half the cores), times out in the `workbench` fixture's startup in every spec, before the changed UI. Start with `--workers=2` there. If elements still time out after 10 s, don't edit the config: put a temporary `playwright.slow.config.ts` beside it (`import base from "./playwright.config"; export default { ...base, expect: { timeout: 90_000 } };`) and pass `--config`.
- The synced copy on the ubuntu host has no `.git`, so `scripts/gitignore.test.ts` always fails there.
- On the ubuntu host under load, full vitest passes show different timeout reds each time: rerun the failed files with `--no-file-parallelism` before counting them. `src/features/vcs/__tests__/activeChangelist.test.tsx` fails there on `main` too, because changelist names come out in Chinese. `ide-vcs`'s `commit_message::tests::follows_prepared_messages_in_the_linked_git_directory` fails there too: it looks for `CONFLICT` in git's output, which is Chinese on that host.
- On the ubuntu host, `ide-host`'s `kotlin_bridge::replace_tests::deleting_the_linked_pom_clears_the_diagnostic_when_withdrawal_is_refused` and `linked_reactor_failure_is_visible_until_the_next_success` time out after 30 s on `main` too (checked 2026-12-26 at `6d898d50d7`, cause not looked into). Unless the change touches the Kotlin bridge, don't rerun them on the base.
- A test that makes Git distrust its repository (`GIT_TEST_ASSUME_DIFFERENT_OWNER`) passes locally and fails on every Linux and macOS runner: their images trust all directories (`[safe] directory = *`). Run that git with `GIT_CONFIG_NOSYSTEM=1` and `GIT_CONFIG_GLOBAL=/dev/null`, as `crates/ide-vcs/src/compare.rs` does; reproduce the runner by pointing `GIT_CONFIG_GLOBAL` at a file with that line.

## Fork CI for an upstream branch

A branch cut from `origin/main` has no `fork-ci.yml`, so `gh workflow run fork-ci.yml --ref <branch>` fails with HTTP 422. Run it from a throwaway `ci/<branch>` instead: the PR's commit plus one commit with fork/develop's `.github/workflows/fork-ci.yml`, `.github/actions/` and `.github/scripts/` in full (`precheck` runs those scripts' tests), pushed to fork and dispatched there. The PR branch stays clean.

- Never carry the fork's `.github/workflows/language-smoke.yml` over: `smoke-paths.test.ts` reads it, and the fork's copy lacks paths added upstream since the last rebase, so the job stays red.
- Dispatch only what upstream's own PR CI does not run, usually the macOS Rust tests: `gh workflow run fork-ci.yml -R audichuang/openidea --ref ci/<name> -f linux=false -f windows=false -f frontend=false -f e2e=false`. Before that, check Linux Rust with `rust-remote` (AGENTS.md Checks) and the frontend with `pnpm vitest run <paths>`, not with a full Fork CI run.

## Hunt, reproduce and fix a flaky test

- **Hunting across upstream**: page through `gh api "repos/l0ng-ai/openidea/actions/runs?status=failure&created=>=<time>&per_page=100&page=<n>"`, since `gh run list --limit 200` covers only about three hours. Sort the failures by time before calling one flaky: several branches red in the same hour, `main` among them, means `main` was broken then. Only failures spread over a day or two are flakes. Notes: `.agent-work/upstream-steward/ci-flake-hunt/REPORT.md`.
- **Making it fail every time**: delay one thing it waits on, one at a time. In a component test, make one mocked command answer 100 ms late and go through every command the file mocks. In Rust, sleep before the call that races with the file watcher, or queue the late event by hand right after the watcher starts. Delaying every `setImmediate` in `src/test/setup.ts` shows quickly that a test acts one render early, but not reliably enough for before/after counts.
- **A completion or lookup timing flake**: CodeMirror ignores a key inside the popup's 75 ms `interactionDelay`. A vitest test of a key inside the delay must pin `Date.now`, which CodeMirror compares with the popup's open time; `vi.waitFor`'s 50 ms polling lets the key land after the delay and pass through the accept path. To reproduce it in E2E, add `await page.locator(".cm-tooltip-autocomplete").waitFor()` after typing, locally only, since it times out when no popup opens.
- **An E2E key or focus step that flakes**: don't retry it. Log `keydown`, `focusin`, `focusout`, `input` and the field's value with times until one failing run is caught. Causes found so far, two of them hidden by a retry:
  - A file opened with `openFromTree` takes the focus when it is ready, after its text shows. Wait for its `.cm-content` to be focused.
  - When the last popup closes, the focus returns to the editor through a timer (4–31 ms seen). Wait for the focus before typing.
  - Two keys must land within a time window, such as Escape then Tab in `TextField`. Stop the clock with `page.clock.setFixedTime`.
  - In the `webkit` project, `fill()` or `keyboard.insertText()` within 150 ms of a ⌘ shortcut is lost: `src/platform/webkitCmdInput.ts` drops text that no other key press came before. Type with `pressSequentially`. A listener the test adds sees no `beforeinput` either, because the guard stops the event first, so that is not proof that WebKit lost it.
  - A stub that counts calls also counts other features' calls: the TODO scan uses `search_start` too, and it ended a retry whose own text had been dropped.

  Prove the cause by stretching the window, not by run counts alone: rewrite the source constant with `page.route` in a `beforeEach` that takes only `page`, so it is in place before `workbench` loads the app. The old spec must then fail every time and the new one pass. For counts on the Mac use `CI=1 … --retries=0`: without `CI` there is no warm-up and more workers, and runs time out waiting for the Project tree.

- **An E2E step that runs before a lazily loaded feature module is ready**: delay that feature's `runtime.ts` with `page.route`, in the same kind of `beforeEach`. Try several delays between 200 ms and 3 s, because the old spec can pass again at a longer one: `submitReviewLayout`'s second test fails with 300 to 500 ms and passes from 1 s up.
- **A test that asserts something happens only once, or that nothing more arrives**: wait for an event the code emits synchronously (no `await` between) right before the call under test, not for a marker that the run started or its process ended. Either marker leaves a window in which a broken property still passes. Run the mutation that breaks the property under the injected repro delay too.
- **Checking that Local History kept a text**: search the snapshots by content, as `vcs_delete_added.rs` does, not by label. A snapshot equal to the file's latest one is skipped, so the text may sit under "External change".
- **E2E failures in the first tests of a shard**, waiting for the Project tree in `bootWorkbench`, were the cold Vite compile, not those specs, in runs from before 2026-12-22. CI now loads the workbench once before the tests (`e2e/warmUp.ts`), so investigate such a red in a newer run. For an older run, check the test's position in the shard and its error first: `agentSelectionDrag` also starts shard 1 and can run out of its own 30 s. When `main` adds specs, the tests a shard starts with change (`CI=1 pnpm exec playwright test --list --shard=n/4`).
- **An editor E2E that flakes with no single extension to blame** (removing either half of the extension set still fails it) is often the CodeMirror release itself. Reproduce in plain CodeMirror of the same version, outside the repo and without `patches/`, slowing the edit with 6× CPU throttling or a busy `beforeinput` listener: CodeMirror covers some DOM-read bugs with `Date.now()` windows of about 50 ms, so they show only on slow runners. Then look for a report and an unreleased fix. CodeMirror moved off GitHub in 2026-04 (`github.com/codemirror/*` is archived): issues and commits are on code.haverbeke.berlin, whose Gitea API (`/api/v1/repos/codemirror/dev/issues?q=…`, `/api/v1/repos/codemirror/view/commits`) needs no token. Report it there as an issue only: CodeMirror does not accept code written with AI.
