---
name: openidea-upstream-pr
description: OpenIDEA-specific know-how for sending a pull request from this fork to upstream l0ng-ai/openidea, loaded alongside the generic `pr` skill. Covers what the maintainer re-tests and re-measures, a branch from origin/main without fork commits, perf measurement in Chromium and WebKit, finding what upstream wants, briefing parallel workers, and cleanup after a merge. Use when preparing, measuring, writing or sending an upstream PR, "提 PR 給上游", "上游 PR", "送上游", or answering the maintainer's review on one. Not for fork PRs into develop.
---

# Upstream PRs to l0ng-ai/openidea

Load the global `pr` skill first: its body rules, evidence rules and `references/perf-and-behaviour.md` apply. This skill adds only what is specific to OpenIDEA's upstream.

Read the matching file in `references/` when you reach that step. From an `up/*` worktree, which has no fork files, use `git show fork/develop:.agents/skills/openidea-upstream-pr/references/<file>`.

| When                                                                                                                                                                   | File             |
| ---------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------- |
| Designing or reproducing a fix, or a review has blocked it twice: read "Any change", then the heading for your kind of change                                          | `fix-lessons.md` |
| Measuring before and after, frontend or Rust; running real Gradle or jdtls                                                                                             | `measuring.md`   |
| An upstream CI job is red and the change doesn't explain it, is cancelled or stays queued; a test is flaky; or you want Fork CI (macOS Rust tests) on an `up/*` branch | `ci-reds.md`     |
| CodeRabbit has reviewed the PR                                                                                                                                         | `coderabbit.md`  |

Before reading the fork's rules from `fork/develop`, fetch it with `git fetch fork +refs/heads/develop:refs/remotes/fork/develop` and check that `git rev-parse fork/develop` equals `git ls-remote fork refs/heads/develop`. A worktree Orca creates from a PR narrows `remote.fork.fetch` to that one branch, so a plain `git fetch fork` leaves `fork/develop` at an old commit.

`.agent-work/` and `.agents/skills/fork-verify/` paths in this skill are in the main checkout, which an `up/*` worktree doesn't have: use absolute paths.

## When an upstream PR is allowed at all

The user's rule (2026-11-28): only upstream's own bugs that still reproduce on `origin/main` go upstream, one problem per PR, meeting the no-regression bar in `pr`'s perf reference. For performance here, a difference inside `main`'s own run-to-run spread is not a regression, and up to about 3% on a small project may ship next to a clear win on large ones when the body gives the number (user, 2026-12-27).

- The fork-only features (ClipCode, Git Graph, window tabs and the like) and `FORK.md` standing decisions are never sent. Fork code that fell behind upstream is fixed in the fork by shrinking its footprint.
- Security problems never go into a public PR or issue: see "Security problems" below.
- No Windows-only fixes: there is no Windows machine to verify on.

From finished change to ready:

1. Before opening: the local gates, an in-app check when behaviour changed, and an independent review (advisor or a second model) of the diff, the body and the evidence.
2. Open it as a draft without asking first, and leave `gh-wait pr <n> -R l0ng-ai/openidea -t 240 --all` in the background; without `--all` it ends at the first red, which is often one `main` already has. Upstream CI takes 1–2 h, sometimes four when its queue is long, and `gh-wait` stops after 120 minutes by default. After a timeout, resume with `gh-wait run <id> -R l0ng-ai/openidea -t 240 --all`.
3. Fix only the reds this PR caused.
4. Once CI is green, report to the admin (the Openidea管理員 bot). The PR moves to ready only after Fable judges it ready (the admin's rule since 2026-12-07).

Reds the PR didn't cause:

- Reds that upstream's own `main` already has don't block. Confirm each on the PR's base commit and name them with the base sha and `main`'s run in the body's "How it was verified", not in a separate comment (the admin keeps upstream comments few, 2026-12-08).
- Reds outside the PR's code that other PRs' runs show too go to the admin with those runs' links, not into a PR comment. Fable can judge the PR ready with them red.
- When an open PR of yours fixes such a red, don't hold other PRs back for its merge: push them so CI runs, and write that the red is fixed by that PR.

## The maintainer

- `l0ng-ai` merges, `arookieofc-ai` pre-reviews. About two thirds of merges are external, external PRs are rarely closed unmerged, and merge latency is usually under 10 h.
- He **re-tests in the app and re-measures**, on inputs as large as 400,000 generated lines. Numbers in the body must reproduce on his machine.
- He often pushes fixes and a `main` merge onto the contributor's branch before merging. Pull before pushing again. He also resolves conflicts with upstream changes that landed meanwhile, so a conflict is no reason to hold a PR back.
- Code that compiles only on Windows waits for `Rust (windows-latest)` green.
- Drafts are never merged. On a draft only the `PR check` job is skipped; `CI` runs on every push, so a SKIPPED check does not mean CI waits for ready. The PR-check bot adds `needs-info` when "How it was verified" is missing.
- `arookieofc-ai` comments on almost every upstream PR (CI verdicts, pre-reviews). Take its real points into the body; no reply is needed, and its comments don't mean the PR is wrong. It approves only once the head is fully green.
- CodeRabbit (`coderabbitai[bot]`) reviewed PRs a few minutes after they turned ready, never drafts. The maintainer says nothing about it but fixes what a contributor leaves open, so a finding is review feedback to handle, whatever severity it carries: see `references/coderabbit.md`. No PR created after 2026-12-13 has a comment from it (checked 2026-12-26). Before waiting for it, look up the time of its newest comment (`gh api "search/issues?q=repo:l0ng-ai/openidea+is:pr+commenter:app/coderabbitai&sort=updated"`, then that PR's reviews) and decide from that.
- When his review states a principle (all requests about one document go to the same jdtls), grep every call site of that kind and fix each or say why it is exempt, not only the ones he named.
- He takes a faster path only when it is provably complete. On upstream issue 8927 he wrote: "We only take a faster path when it either proves its result complete or falls back to the full walk." He turned down a kept folder listing that, without ctime on Windows, could silently miss a subtree. Before a design that skips the walk, write down how it proves the result complete, or where it falls back to the full walk.
- When he asks a question, the reply's first sentence answers it in his terms (yes or no, and the number he asked about); tables and context come after.
- An issue is not required, and about half of external fixes have none. Link one with `Closes #<n>` when it exists in upstream. A product call goes into an upstream issue, and then you stop (`CONTRIBUTING.md`); opening a new one needs the user's yes.

## Finding what to send

`pr`'s "外部貢獻" section applies. The maintainer's merge and close comments name follow-ups worth sending. The accepted label is `planned`; skip `needs-info`, `needs-decision` and `needs-acceptance`. Triage notes: `.agent-work/upstream-prs/issue-triage*.md`.

Pick small, unambiguous fixes yourself and start. Skip:

- Work likely to be blocked: the maintainer's active area, an unclear root cause, product calls.
- Issues opened by contributors who send their own PRs fast (list: `.agent-work/upstream-prs/active-senders.md`).

**The maintainer often fixes a fresh issue himself within hours**, and merges his own PR within a minute of opening it, so no duplicate check sees it coming. Most of his issue-fixing merges land within 7 h of the issue. The signs are strongest when the reporter names the file and line, proposes the fix, and filed several issues within minutes. While such an issue with no maintainer reply is under six hours old, stop at a red test and a sketch. At any age, rerun the `gh pr list` check below before each expensive step too (a Codex round, a dev-app slot), not only before implementing and pushing. Prefer issues he has already answered without fixing.

**An issue that says its core strategy or scope is still open**, where any fix depends on that choice: look for the maintainer's direction in the issue and linked PRs first, and if there is none, ask in the issue before implementing. An acceptance list covering many cases is not by itself such an issue.

Checks before implementing, and the first one again right before pushing:

- `gh pr list -R l0ng-ai/openidea --state all --search <n>` and `git log origin/main -- <files>`.
- Reproduce on current `origin/main`. If it doesn't reproduce, stop and record it; don't send a fix for a bug only the fork showed.
- When an issue names no language, no entry point (Find Usages, Code Vision and the like) and no minimal example, spend at most half an hour locating it and drafting a question for the issue before fixing anything.
- A fix direction that hides or removes existing UI is a lead: find who reads that UI's state first.
- When an open upstream PR edits the same code, trial-merge it (`git fetch origin pull/<n>/head:pr-<n>`, then `git merge-tree --write-tree --name-only HEAD pr-<n>`; exit code 1 means a conflict, and a tree id is printed either way), route shared logic through one helper so it gets a visible conflict instead of a compile error, and repeat the trial on its latest head before ready.

To see which Maven project a Java launch builds without the app, copy the test `java_launch_builds_the_owning_workspace_reactor` (`references/fix-lessons.md`, "Java, Maven and Gradle").

## Is a fork fix worth sending? (decide before implementing)

The rebase inventory's "真 bug／效能可送上游" label is a lead, not a verdict: fewer than a third of the groups claimed from one inventory became PRs. The inventory (`openidea-fork-auto-rebase` step 3d) labels an item 真 bug／效能可送上游 only when all four hold, otherwise 待驗證 naming the missing one. An older label or 待驗證 gets the four checks before you claim it:

1. The reason is a symptom and mechanism on the new base (`NB file:line` does X, the user sees Y) or a red test there; "NB has no <fork function/cache/check>" proves nothing. For a cache key or project identity, grep every other user of that identity.
2. It does not depend on other fork changes: every function and type `git show <commit>` touches exists on NB. A fix to a fork-only feature goes with that feature.
3. A perf item estimates NB's cost at real scale, large enough for the user to feel (0.5 s per call on 92k commits), and NB has nothing already bounding it (poll interval, size cap, debounce). Dev-bundle-only wins do not count.
4. It does not change a default or trade-off the maintainer chose (the jdtls heap ratio, a new notification or option: 取捨要開 issue 問). For behaviour main writes as an explicit branch locked by a test, read IntelliJ's source first.

Note risk signals in the reason so a worker can size the job: three or more later fork fixes on the item; concurrency, count or snapshot semantics; virtualizing or unmounting an always-mounted list; skipping work that fills a shared cache; rewriting one of main's lexical or heuristic rules; remembering a value main recomputes; two tickets that are one shared-state bug; a fix needing facts only the backend has (需 IPC／上游 issue). `references/fix-lessons.md` says how each of these failed.

## Checklist before the draft

### Scope of the change

- Fix only the bug, one problem per PR. If the fix changes a wider rule than the bug needs, narrow it: the wider rule is a product call for an upstream issue.
- Search open PRs and recent merges for duplicates first. Before each push, on opening and before ready, also list every open upstream PR that touches the same file paths: a title search misses them, and `gh pr list --json files` stops at 100 files per PR (page `pulls/<n>/files` for larger ones). A hit that isn't ours stops the step until you have read its diff.
- Before fixing a reported symptom, check with `git log -S` whether upstream chose it. Pasting a Finder-copied file as only its name, for example, is upstream's design outside Markdown.
- Keep upstream's deliberate UI rules even when they limit the fix. Say so in the body and offer the alternative.
- A trade-off the maintainer wrote into his direction on the issue is not a finding to fix: follow his wording, and state the consequence and the alternative in Review focus. Do check his premise against the code and ask in Review focus when it is off.

### Match what already exists

Almost every follow-up commit the maintainer pushed onto our branches fixed a place where we approximated existing code.

- A check that must agree with another place calls that place's helper (`projectFolder`, not a look-alike such as `useVcs().root`).
- A fix on one path mirrors every state update of its sibling path.
- A new kind of data joining a module that keeps state for other kinds gets its own instance of that state: reuse the code, not the maps. Inline watches first put into the state bookmarks and breakpoints share in `markedFiles.ts` (14021) moved breakpoints to other lines than on `main`. Prove it with a randomized run of the same operations with and without the new kind: the old kinds must end up the same.
- A new menu entry goes where IntelliJ's action group puts it: quote the group from JetBrains/intellij-community `*Actions.xml`.
- Async loads keep the file's generation guard. A plain latest-wins generation is not always that: on `main` an explicit Parameter Info reply still shows after a newer automatic request was dropped for an edit.
- Path logic is checked against single-folder, workspace, nested-module, remote and repo-above-project shapes.
- Workers list each new piece and the sibling it matches; the reviewer's brief (`.agent-work/upstream-prs/review-brief.md`) checks this first.
- Follow the UI rules in `AGENTS.md`: tokens, no hex, and every new string in `en.json` and `zh.json`.
- Code the Settings window loads (pages under `src/features/settings/` and whatever they import) takes nothing from `@/editor`, `workbench/Workbench.tsx`, `features/index.ts`, `@codemirror/*`, `@xterm/*`, `mermaid` or `marked`, type-only imports aside: `src/settingsWindowBoot.test.ts` walks that import graph and fails on them. Put a helper both the editor and a settings page need in `src/platform/`.

### Tests

- A red→green regression test, red on `main` for the bug itself: a test of a new function only fails there with `is not a function`. Drive the caller's real path instead. Then remove each guard once and see its test go red.
- A PR that adds routing or binds state to a provider (which server instance answers a document, which provider an open tab holds) tests four cases: concurrent first reads; a restart or replacement in the middle of a multi-step operation; a reload or cache invalidation that changes the provider; and tabs already open when the provider is removed, or disabled and enabled again.
- After adding a file or an import, run `pnpm vitest run scripts/smoke-paths.test.ts` (with cargo on `PATH`). A file the frontend smoke now loads must be in `.github/workflows/language-smoke.yml`, both under `paths` and in the Changes step's `smoke` pattern; the test names what is missing.
- Test fixtures with multi-root commits: put the `repo` field on a variable, not a `Commit` literal, or tsc rejects it.
- For a red upstream CI, rerun the failing tests on the PR's base commit before you call them pre-existing, and name them and the base sha in the PR. The base is the `main` the run merged the PR into (its checkout log: `HEAD is now at … Merge <head> into <base>`), not the commit the branch was cut from.

### Title and body

- Conventional title (`fix(scope): …`, `perf(scope): …`). The scope is the feature the user sees, not the file's module: the maintainer re-scoped a `fix(windows)` taken from `windows.ts` to `agents`. Write "What and why" in 2–4 plain sentences: the user-visible problem and its root cause.
- No links between the fork and upstream. On the fork side (PRs, issues, commit messages, skill files), name an upstream PR as plain text ("上游 PR 7175") or inside a code span, never as `owner/repo#N` or a bare URL: GitHub then posts "mentioned this pull request" on the upstream timeline. Upstream PRs, issues and comments never mention fork issues, fork PRs or fork-only commits; there `#<n>` refers to upstream.
- Each symptom the body claims for `main` needs its own observation there, taken on upstream `main` at the PR's base and never on the fork, screenshots included.
- Review focus is not a list of deferrals. An inconsistency that the PR's own new state or routing causes gets fixed, however unlikely; only a limit shown to behave the same on `main` goes into the body as known. To show that, write a temporary test on the branch that reaches the same state through `main`'s own paths and compares what the user gets; hand the test and its output to the reviewer, and keep it out of the PR.
- CodeRabbit's outside-diff comments and internal review findings of P2 and up are fixed by default. Declining one needs steps that reproduce it on `main`, or, when it doesn't reproduce or misread the code, the fact it missed.

### Screenshots

- Before/after screenshots for visible UI, and a recording for multi-step flows. Take the after shots once the review rounds are done, on the final head, and rerun there every item the body lists as tested in the app; retake them only when a later fix changes what they show.
- A before/after pair shows the line where the compared states differ, and `cmp` the files before uploading: a crop that leaves that line out gives two identical images.
- Crop to the editor island: the Project tree shows the checkout's local path and the title bar the fork branch.
- English UI: `commands.settingsSet("global", "appearance.locale", JSON.stringify("en"))` in the dev app (its settings are in the worktree's own dev data dir, not the user's). Real drags: `.agents/skills/fork-verify/scripts/drag.swift`.
- For a Before shot taken by swapping `main`'s frontend files into a running dev app, the file watcher may miss the swap and keep serving the fixed module: compare `fetch("/src/<path>")` with `fetch("/src/<path>?x=1")` in the app, and restart the dev app when they differ.
- The Gradle tool window shows the guessed `default_tasks` until a sync succeeds: after rebuilding the dev app, press **Reload All Gradle Projects** before the shot.
- Images go to the fork's `pr-assets` branch (fork PRs too), one subdirectory per PR with only the images added, embedded through `raw.githubusercontent.com` URLs. Use this rather than asking the user to sign in to a browser; it departs from the template's drag-in instruction on purpose, so reviewers don't flag it. Fetch `+refs/heads/pr-assets:refs/remotes/fork/pr-assets` before committing on top, because the remote's refspec leaves that branch out and the push would be rejected.
- Push the images before the PR body links them: raw.githubusercontent.com keeps serving a 404 it already answered for several minutes. While a PR is in review, upload changed shots to a new path instead of overwriting the ones its body shows.

## Branch, push, open

```bash
git fetch origin
git worktree add ../openidea-wt/up-<name> -b up/<name> origin/main
# … commits …
git push fork up/<name>
gh pr create -R l0ng-ai/openidea --draft --base main --head audichuang:up/<name> --title <title> --body-file <body>
```

Working in the branch:

- Run `pnpm install --frozen-lockfile --ignore-scripts` in each new `up/*` worktree before committing, and in every throwaway checkout of `main`. Never symlink `node_modules` into one: pnpm follows the link and rewrites the other worktree's dependencies. Say the same in briefs for Codex or subagent reviews that run in a temporary copy. The shared pre-commit hook needs that worktree's `lint-staged`, and a hook refuses `--no-verify`. Commit with `PATH="$HOME/.cargo/bin:$PATH"`: the hook runs `rustfmt` and fails with `EACCES` without it.
- Never carry fork commits. Check with `git log origin/main..HEAD`: every commit must be yours for this PR. If the change depends on a fix that exists only in the fork, bring that fix into the PR as its own commit and measure again.
- Rebase onto the latest `origin/main` before opening. Once the PR is open, merge `origin/main` instead (the maintainer may have pushed onto the branch) and re-run the checks before every push. Run the frontend checks locally.
- Squash with `git reset --soft $(git merge-base HEAD origin/main)`, never `git reset --soft origin/main`. A fetch in any worktree moves the shared `origin/main`; the new commit's tree then still holds the old `main` and silently reverts everything upstream merged in between, while `git rev-list HEAD..origin/main` prints 0.
- Add new catalog keys next to related keys in `en.json` and `zh.json`, not at the end, where `main` appends almost daily. On a conflict, take `main`'s version (`git checkout --ours <file>` during a rebase), put back only this PR's keys where `main`'s order places them, and run `textCatalog.test.ts` and `i18n.test.ts`. Keeping both sides can leave a key twice, which `JSON.parse` accepts silently.
- Backporting an unreleased dependency fix into `patches/`: `pnpm patch <pkg> --edit-dir <dir>` starts from the package with the current patch applied; change `dist/index.js` and `dist/index.cjs` both, then `pnpm patch-commit <dir>`. It rewrites every `index` line of the patch to full hashes and changes only `patch_hash` in `pnpm-lock.yaml`: say so in Review focus, and name the release that lets the hunk be dropped.

Before every push:

- `git log --format='%ae %ce' origin/main..HEAD` must print only GitHub noreply addresses: an author or committer email is published with the commit.
- `git diff --stat origin/main...HEAD` lists only the files you meant to change.

On an open PR:

- Never close and reopen an upstream PR to rerun CI: it leaves events on the maintainer's timeline, and closing fires upstream's "Cancel runs of closed PRs", which cancels the runs the reopen just started. To rerun, merge `origin/main` and push once.
- A push goes out with the text that explains it (the reply or the body edit) within minutes. When that text waits for the admin's approval, hold the push too.
- Before acting on a review or a red, `git fetch fork up/<name>` and read the commits on its head: the maintainer often fixes the findings himself. Findings his commit fixes get no reply from us either.

When the upstream PR carries a fix the fork already has (a fork commit, or a hunk `FORK.md` lists), record it in `FORK.md` in the same session, through a fork PR: next to that fix, the upstream PR number, how upstream's code differs (another function, a narrower scope), and what the fork keeps once it ships. Without it a rebase meets two versions of one fix in the same lines. When it merges upstream, update that entry too. The fork's own issue and PR (`-R audichuang/openidea`, into `develop`) are a separate trail.

## Parallel workers

The user's pace since 2026-11-27: two PRs in flight at a time, and when both are sent, triage and start the next two without being asked.

- An `up/*` worktree is cut from `origin/main`, so it has neither this skill nor the fork's `AGENTS.md`. Give each worker absolute paths into the main checkout, starting from the shared brief `.agent-work/upstream-prs/common-brief.md` (machine rules, no push or GitHub actions, repro on `main` first, report files in `.agent-work/upstream-prs/<name>/`).
- Workers never launch the app; the main line runs the one in-app check per PR, reviews, pushes and opens it.
- Brief each independent reviewer with `.agent-work/upstream-prs/review-brief.md` and the PR's facts only (worktree, commit, issue, body path), never your own hypotheses or a list of things to check: a reviewer stays inside the framing it is handed. Before sending it, commit so the worktree is clean, check that `git diff origin/main...HEAD` holds the whole change, and name that head SHA in the prompt. Don't commit or edit in that worktree until the verdict is in: a reviewer that reads a moving tree reports on code nobody will push.

## After a merge

Before closing out an upstream PR, the contributor responsible for it revisits its fork tracking issues. Close a fully resolved issue on the fork with one line of Chinese evidence once the fix is in `fork/develop`. If it has only landed upstream, leave the fork issue open and record the upstream PR number in plain text for the rebase owner. For a partial fix, name what remains. Keep suspected security issues in the private report.

`pr`'s cleanup applies, without asking, with these differences:

- He squash-merges, so `wt-done` needs `--keep-branch`.
- Before deleting the local and fork branches, bundle the branch into `.agent-work/upstream-prs/branch-backup/`, `git fetch fork up/<name>` and check that the tip equals the PR's `headRefOid` (he often pushes a `main` merge onto it).
- Never delete the fork's `pr-assets` branch: merged PR bodies keep linking its screenshots.
- Read the merge comment for follow-ups he names.

## Security problems

Upstream `SECURITY.md` asks for a private advisory, and the user decides whether to file one. The fork is public, so a fix branch is never pushed there. Open items and drafts: `.agent-work/security-advisories/`.

## Evidence

Keep drafts, A/B logs and screenshots in the main checkout under `.agent-work/<topic>/` (git-excluded, survives reboots), with a `TODO.md` saying where to resume. Every count the body cites (runs per arm, samples per run, failing tests) must match a log saved there. Upstream acceptance research: `.agent-work/upstream-prs/maintainer-acceptance.md`.
