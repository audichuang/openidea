# OpenIDEA (personal fork) — agent guide

Rust + Tauri 2 desktop IDE with multi-language code intelligence. This is the user's fork
(`audichuang/openidea`, remote `fork`) of `l0ng-ai/openidea` (remote `origin`). Read `FORK.md` before changing a
fork feature or anything ClipCode touches (platform scope: macOS, Windows and Linux; a ClipCode format change
goes to the user), and before rebasing, merging into `develop`, or releasing.

## Layout

- `crates/ide-*`: one domain each. Shared types come from `ide-core`; never reach into another crate's internals.
- `crates/ide-host`: command implementations (`ops`), plus the `openidea-server` (remote development) and
  `openidea-plugin` binaries.
- `src-tauri/`: glue only, no domain logic; `commands/<domain>.rs` holds desktop-only commands.
- `src/bindings.ts`: generated, never edit (regenerate as Checks says).
- `src/workbench/contributions.ts`: extension points and cross-feature services. A feature is
  `src/features/<name>/`, exporting `activate()` registered in `src/features/index.ts`.

## Rules

- When instructions conflict, follow the user's instruction first, then this file, then a skill, and fix the one that
  is wrong in the same change or report it.
- IPC coordinates: 0-based lines, **UTF-16** columns/offsets everywhere (`ide-core::text`).
- Every command returns `IdeResult<T>`; convert internal errors at the crate edge.
- Declare a command once, on its implementation: `#[command(trust = …)]` in `ide-host::ops`
  plus its module's `domain!` list (Tauri adapter, server handler and bindings are derived);
  desktop-only commands use `#[desktop_command(trust = …)]` and `desktop_domain!`.
- Streaming → `tauri::ipc::Channel<T>`; cancellable → UI-allocated `RequestId` +
  `cancel_request`. Backend → UI notifications → `IdeEvent` via `EventSink`.
- Long work never blocks the UI thread or a Tauri command thread: use
  `spawn_blocking`/rayon, honour `CancellationToken`.
- Frontend features never import each other; communicate via actions, contributions
  and services. All user-invocable behaviour is an action with a stable id; default
  shortcuts live in `src/platform/keymaps/`.
- A feature's `index.ts` registers; views, dialogs, parsers and what actions do load on first use
  (`lazyComponent`, `lazyWhen`, `lazyFunction`, `activateForLanguages`). `pnpm check:bundle` budgets
  what each window loads at start (`docs/en/contribute/architecture/frontend.mdx`).
- Styling: CSS Modules + tokens only (no hex literals in components); `src/styles/tokens.css` is the source of
  truth for colours and metrics, and `gap` uses its `--space-*` scale where a value is on it. The look is dark,
  low-contrast greys with one cool accent.
- Inline SVG icons from `src/ui/icons.tsx`, never emoji. Real `<button>`/`<input>`; `aria-label` on icon buttons.
- User-visible text goes through the text catalog: add every new string to both
  `src/platform/locales/text/en.json` and `zh.json` (`textCatalog.test.ts` enforces it); other locales may lack it.
- Do not use Impeccable or its related skills in this repository, including globally installed copies.
- A new repo skill goes in `.agents/skills/` with a symlink in `.claude/skills/`, so Codex and Claude Code both load it.
  `openidea-fork-auto-rebase` lives only in `.claude/skills/` on purpose: Codex only reviews inside that flow.

## Issues & PRs

- Cut work branches from `fork/develop` (not `origin/main`), one worktree each:
  `git worktree add ../openidea-wt/<name> -b <branch> fork/develop`, then `pnpm install --frozen-lockfile --ignore-scripts`
  in it. Avoid the `rebase/` and `ci-base/` prefixes. `FORK.md` Red lines says how to update a branch after a
  rebase moved `develop`, what to check after a merge, and the hook setup a new clone needs once.
- Pass `-R audichuang/openidea` to every `gh issue` and `gh pr` command. Upstream `l0ng-ai/openidea` is read
  only: `gh issue view <n> -R l0ng-ai/openidea` is fine, opening issues or PRs there is not, except upstream PRs
  and questions in an existing issue under the `openidea-upstream-pr` skill. A new upstream issue needs the user's yes.
- The fork is public, so a linked upstream reference shows up on the upstream page. In fork issues, PRs and
  comments write it inside backticks (`` `l0ng-ai/openidea#<n>` ``), and in commit messages without `#`
  (`upstream PR <n>`). Never a closing keyword: `Closes #<n>` would close the fork's own #<n>.
- Open a fork issue for each change (`gh issue create -R audichuang/openidea`), docs, CI and refactors included,
  and link it from the PR with `Closes #<n>`, so every change leaves a trail.
- PRs go into `develop` and follow `.github/pull_request_template.md`: one problem per PR, reproduce first,
  keep the diff focused, short plain description, and a **How it was verified** section with commands run,
  results and, when the change alters what users see, before/after screenshots (not for UI removed along
  with a feature, copy-only or non-visual changes).
- Merge without asking once the Fork CI jobs for what it changed are green (`FORK.md` Merge gate) and you, the
  main-line agent, have reviewed the change and agree with it (the user's call, 2026-12-02); ask the advisor first
  for anything beyond docs or a small fix.
- Ask the user only when the change adds or alters a feature or behaviour they have to confirm (a product call,
  something they need to try), and leave that PR open until they answer (`FORK.md` Red lines). The fork has no
  `planned` or `needs-decision` labels: ask about an unclear product call instead.

## Where a lesson goes

- How this project works (code, checks, CI, rebase, upstream PRs): here when almost every task needs it, else
  `FORK.md`, `docs/fork/` or the skill that owns the step. Edit the existing sentence before adding one.
- How the Openidea管理員 bot handles events (patrol, dispatch, worker slots, what it reports): its own files in
  `~/.orca/bots/bot-3`, never here. Those point to this repo's rules instead of restating them.
- java-analyzer: the knowledge base on ubuntu (`~/Project/java-analyzer-research`).
- For a bug the user reports from their own machine, ask them for the app log; do not read it from the MacBook Pro.

## Company data on the MacBook Pro

- OpenIDEA conversations on the user's MacBook Pro can contain company data. Company projects, conversations and
  their summaries, identifying details, screenshots, logs and measurements stay on that machine; files worth keeping
  go in `~/.local/share/openidea-private/`, never in a synced folder or a repo.
- Do not hand a session holding such data to Orca, and do not send the data to remote builds, other hosts, a bot, an
  issue or a PR (this repo is public).
- To pass on a finding, reproduce it from scratch with a synthetic or open-source project and send only the general
  method and that case. Scan the text for company, project and person names and local paths before sending. What
  cannot be separated from company data stays local.

## Checks

Run what Fork CI runs for the parts you touched before opening a PR:

- Frontend: `pnpm typecheck`, `pnpm lint`, `pnpm format:check`, `pnpm knip`, `pnpm test`, `pnpm build`,
  `pnpm check:bundle` after a build, and `pnpm e2e` for UI flows. Run a subset with `pnpm vitest run <path>`:
  `pnpm test -- <path>` ignores the filter and runs the whole suite (several minutes). Format with
  `pnpm format <path>` (oxfmt); there is no prettier.
- Local Playwright reuses whatever already answers on its port (1450), which can be another worktree's Vite: set
  `OPENIDEA_E2E_PORT` to a free port per worktree. A log without `[WebServer]` lines tested someone else's server.
- Rust: where the machine's own agent rules say where to run Cargo or how to handle its build output, follow
  them instead of any Cargo advice in a skill. On the Mac mini: `rust-remote fmt --all --check`,
  `rust-remote clippy --workspace --all-targets -- -D warnings`, and
  `rust-remote nextest run --workspace --profile ubuntu-remote` (`FORK.md` Merge gate). `cargo fmt --all`
  rewrites files and `rust-remote` brings back only `Cargo.lock` and `--pull` paths, so run it locally
  (`PATH="$HOME/.cargo/bin:$PATH" cargo fmt --all`). Run clippy once before committing, not while iterating.
- After changing IPC types, or a `///` comment on a command or one of its types (it is copied into the bindings),
  regenerate and commit `src/bindings.ts` and `src-tauri/tests/commands.snap` (command in `FORK.md`); CI fails if either differs.
- macOS-only code (`cfg(target_os = "macos")`) is invisible to a plain remote check. Crates without Objective-C
  build scripts check remotely with `--target aarch64-apple-darwin` (`ide-clip` does); `openidea` does not, so
  `src-tauri`'s macOS code first compiles in Fork CI's macOS job or `pnpm dev:app`.
- Node: 22.x, at least 22.22.2.

## Running and verifying the app

- Launch with `pnpm dev:app` (it enables the global Tauri API) or `pnpm tauri dev`, not `pnpm exec tauri dev`: the
  wrapper gives each worktree its own Vite port, app identity, data and settings, so worktrees and the installed
  release coexist.
- `pnpm dev:app` stays running, so never hold a build slot with it: the only `heavy` lock it takes is
  `--slots 1 --name openidea-ui`, which queues sessions for the one real screen (`fork-verify`, Launch).
- MCP bridge ports are dynamic: read the port from `pnpm dev:status`, check identifier and cwd, and pass
  `appIdentifier: <port>` on every call. The default MCP session may belong to another worktree.
- Prove UI or runtime behaviour with the `fork-verify` skill, also wherever a skill or tool says `verify` or
  `/verify`. A Tauri MCP event is not proof for ⌘V or other native-menu shortcuts, native menus, real clicks,
  hover, drags or AppKit chrome: those need the real OS input that skill describes for each kind of session.
- Stop only processes this session started, never by name (`pkill openidea` also kills the installed app). When a
  worktree is done, stop its app and clean up per the machine rules (`wt-done`).
