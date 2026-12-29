---
name: issue-fix
description: Triage and fix a GitHub issue (or a user-reported bug) end to end — reproduce, find the root cause, generalise it to every sibling case, fix the class rather than the instance, verify, and open one PR. Use when given an issue URL/number or asked to fix a reported bug and open a PR ("看看这个 issue", "修一下这个 bug", "提 pr").
---

# Fix an issue: from one case to the whole class

The reported case is one sample of a defect class. A fix that only makes the screenshot go away is
not done: answer "does this break for other languages / platforms / entry points too?" before anyone asks.

## 1. Read and reproduce

- `gh issue view <n> -R audichuang/openidea --comments` (an upstream issue: `-R l0ng-ai/openidea`, read only).
- Confirm the claim in code, with `file:line` evidence. Say plainly whether it is a real bug, a missing
  feature, or user environment.
- Reproduce locally when possible (`fixtures/` projects, `fork-verify` for runtime). If the reporter's
  platform (often Windows/Linux) can't be reproduced here, say so up front.
- A reproduction counts only when its cause explains the output or state the reporter posted. Reread the issue's
  comments before implementing and before each review round.
- Do not ask for a generic environment/log checklist before trying the flow and inspecting the code.
  Record the attempt and result; ask only for a fact that actually blocks the next diagnostic step.
  Missing fields, limited time, or unavailable automation are not by themselves reasons to ask the reporter.
- Treat a maintainer-confirmed bug as an investigation task even if local reproduction fails. Distinguish
  "not reproduced here" from "not a bug", and do not require the reporter to prove its existence again.

## 2. Name the root cause as a class

Write one sentence of the form "<mechanism> is missing/wrong, so any <X> hits it", not "<this button> is
broken". Typical classes in this codebase:

- Per-language config handled for one language only (`languages/*.toml`, `ide-sdk`).
- Platform gaps: paths, executables, shells, `.cmd`/`.exe`, separators — macOS-only code.
- Toolchain/version discovery: one probe location, no version check, no rescan.
- Two features each implementing half a flow and never joined (feature isolation: it should go through an
  action or service).
- State not reset on project switch / window reuse; events not scoped per window.
- Failure surfaced as raw stderr/stack trace or retried until "crashed" instead of a clear status with an action.
- UI: same primitive styled differently in N places.

## 3. Sweep for siblings

Search systematically, not by memory. For a broad sweep spawn one Explore agent with the class description,
not the instance.

- The same pattern elsewhere, every `languages/*.toml` entry and every platform branch.
- The same flow for other languages/runtimes (Java ↔ Kotlin/Gradle, Python ↔ venv/uv, Node ↔ Deno/Bun, Go, Rust …).
- Other entry points of the same flow (menu, context menu, gutter, shortcut, CLI arg).
- Neighbouring failure modes of the same mechanism (not installed / wrong version / installed but crashes /
  slow start / installed mid-session).

## 4. Decide the fix at the right altitude

- Fix the mechanism once (shared helper, action, config hook); don't patch each call site.
- If the right fix breaks an `AGENTS.md` rule, pick the rule-respecting design and say why.
- Where established IDEs already solve it, prefer their answer.
- Present: root cause, sibling table, proposed fix, what's deferred. When the user leaves the choice to you,
  go ahead without asking again.

## 5. Implement and test the class

- Tests cover the class: table-driven over languages/platforms/states, not just the reported input. Include
  the reporter's case verbatim.
- Run the scoped checks (`pnpm vitest run <path>`; nextest with `-p <crate>`, run where `AGENTS.md` Checks
  says), then `fork-verify` in the app for UI or runtime behaviour.

## 6. PR

- One branch `fix/<slug>` from `fork/develop`, one PR into `develop` unless the user asks otherwise.
- Don't stage untracked IDE-state dirs (`.ideal/`, `.openidea/`) or screenshots.
- The body follows `.github/pull_request_template.md`, short and plain: `Closes #<n>`; the root cause at class
  level; under **How it was verified** also the siblings fixed or deferred and what was not verified (e.g.
  "Windows not tested"), with before/after screenshot paths from `fork-verify` for UI changes.

## Report format

Reply in the user's language:

```
Root cause: <one sentence, class level>
Sibling sweep:
| Location / case | Affected? | Action |
Fixed / not covered (why) / not verified (platform)
PR: <url>
```
