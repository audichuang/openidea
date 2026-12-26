# CodeRabbit after ready

Only when it is reviewing again: SKILL.md, "The maintainer", has the check. This handling comes from one day of data (2026-12-11), so first see how the maintainer treats its findings now.

The main line reads CodeRabbit 20 minutes after a PR turns ready and again 15 minutes after every push, and hands what it finds to the PR's worker: a worker that has reported done is idle and won't look. Each push is reviewed again and can bring new findings (9675 and 9639 each got one per later round; on 2026-12-11 eight items on five PRs sat 4–9 hours with no reply and no draft). It is not asked to review earlier: no `@coderabbitai full review` on a draft and no local CodeRabbit CLI (the user's call, 2026-12-12).

Read four places, not only the threads: the inline threads; the review body ("Outside the diff" findings and "Failed pre-merge checks" have no thread: 9638 had one of each); the "Pre-merge checks" table in its first comment; and its replies inside threads (on 9675 it asked for the running-app check and run-smoke output of the evidence table; it reads `AGENTS.md`).

Sort each finding as you would a reviewer's, ignoring its severity label (the ones the maintainer fixed himself were all Minor):

- Reproduces and belongs to this PR, or is worse than `main` (your own fix commits included: 9639's fix added a Unix-only test without `#[cfg(unix)]`): fix it with a test that fails before.
- Holds, but `main` behaves the same or the fix belongs to shared code outside this PR: decline. Show `main`'s behaviour with a repro run in a clean `origin/main` worktree, or log the swapped file's `git hash-object`: on 9820 Fable dropped a "passes on `main`" claim whose log came from the PR worktree, where nothing showed which code ran. The reply first agrees with what it observed, then names the `main` path that does the same.
- Doesn't reproduce, or it misread the code: decline with the fact it missed.
- A pre-merge warning: fix the body (a `Closes` that covers only part of the issue becomes a plain reference plus a scope sentence). An evidence request: add it to "How it was verified" when the evidence table asks for it for this kind of change, else decline.

Then push once for the whole round, with the replies ready (SKILL.md, "Branch, push, open": a push goes out with its text): it reviews per push, 10 an hour per repository on our one account.

One line in every thread you acted on (the user's call, 2026-12-12: a fixed thread gets its line too, though CodeRabbit would resolve it without one):

- Fixed: `Fixed in <sha>: <what changed, and what stays as on main>.` It then marks the thread addressed and resolves it.
- Declined: `Leaving this as is in this PR. <what triggers it and what happens>. <the code on main that does the same>, so <where the change belongs>.` (9639's index-lock thread). State facts of this PR only: it stores a decline as a repository Learning under the replier's name and applies it to later reviews, so no general rules.
- One or two sentences, the verdict first. No thanks, no questions, no `@coderabbitai`, and no second reply when it answers back and you have no new fact: the thread stays for the maintainer.
- Every reply in its threads is a chat message, 25 an hour on our one account; replies over the limit are dropped, not queued (a contributor who answered every thread hit it on 2026-12-11). The main line, which approves every reply, puts a round of more than about 20 into one PR comment that lists the threads.

Don't resolve threads (it resolves fixed ones; a declined one is the maintainer's to judge, and open threads don't block his merge), don't use its commands (`resolve`, `pause`, `ignore`, `review`, `resume`) and don't tick the checkboxes in its comments (Autofix, unit tests and CI fixes act on the branch). It pauses after five reviewed commits: report that instead of resuming it.

Stop when a round brings nothing that breaks real use: decline what is left in one sentence each. Replies go through the same approval as any upstream text.
