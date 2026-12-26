# Incoming check (background fetch)

## Sub-features

- Upstream's incoming check (`src/features/vcs/incoming.ts`), taken as it is (`FORK.md` standing decision "background fetch"). It runs 20 s after the project opens (`FIRST_DELAY`), then every `vcs.git.incomingCheckInterval` minutes (default 15), one repository after another.
- `vcs.git.incomingCheck` modes:
  - `check` (default, "Check without fetching"): asks the remotes and marks branches that have changes to fetch; no ref moves.
  - `auto`: fetches. A remote (or repository) that failed is skipped in the next round, then tried again.
  - `always`: fetches everything every round.
  - `never`: off.

## How to get to it (user POV)

Settings → Version Control → Git (`src/features/settings/pages/vcs.tsx`): "Explicitly check for incoming commits on remotes" and "Check for incoming commits every … min". After a fetch the branch widget shows incoming commits as `main ↙N`.

## Driving it with Tauri MCP

1. Fixture: a bare remote plus a clone (with an upstream) opened in the app; push a new commit to the remote from another clone.
2. For a short run: `settingsSet("global", "vcs.git.incomingCheckInterval", "1")`. To test fetching, also set `vcs.git.incomingCheck` to `"auto"` or `"always"`.
3. Proof of a fetch is a side effect, not UI: `git -C <clone> rev-parse origin/main` moves to the new commit without you running fetch, and the branch widget shows `↙N`. Timestamps of the fetches come from `stat -f %m <clone>/.git/FETCH_HEAD`.
4. Proof of `check`: `origin/main` does not move, and the branch's sync badge says "Remote changes available to fetch" (`src/features/vcs/BranchSync.tsx`).

## Gotchas

- The interval is clamped to 1–1440 (`workflowSettings.ts`); a 1-minute run still means waiting ~60 s.
- Changing `incomingCheck` restarts the schedule: the next fetch comes 20 s later. Changing `incomingCheckInterval` waits one full new interval.
- Restore the settings afterwards; the dev data dir persists.
