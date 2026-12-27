# Copy Log and Diff (commits as text)

Git Log and Git Graph right-click → Copy Log and Diff (`clip.copyCommitsLog`) puts the selected commits on the clipboard as `git show` text (read in the app, `crates/ide-vcs/src/fork_show.rs`), oldest first, each with a `Parents:` line; a merge shows its `--cc` diff. It is plain text for a reader (a person or a model), not a ClipCode payload.

## Driving it (works with `bridge-js.mjs` alone)

- Fixture: `scripts/merge-shapes-repo.sh "$S/repo"` (24 commits, 6 merges, fixed hashes), opened with `openProjectInWindow`.
- Git Log rows are virtualised: pick rows by their text, not by index, and scroll the list for rows outside the viewport. Shift-click selects a range, ⌘-click adds one.
- A right-click on a row outside the selection replaces the selection with that row, in both views.
- The Git Log command refuses a repository that is not an open project ("external Git log is not open"): for a repository opened only for scale, take the hashes with `git rev-list` in the shell and call `commands.clipCopyCommitsLog(nextRequestId(), repo, revs)`.
- `git show --stdin` prints a repeated hash once, so a scale run needs that many real commits.

## Proof

- Put a sentinel on the clipboard with `pbcopy`, copy, read back with `pbpaste` and save it.
- Per block: the `Parents:` line equals `git log -1 --format=%p <sha>`, and the rest equals `git -c core.quotePath=false show --decorate=short --cc <sha>` without its `Merge:` line (a tab in a message stays a tab here).
- Every commit comes after its parents.
- The clean, octopus, back-merge and unrelated-history merges have a header and no diff; the conflict merge lists only the hand-resolved hunk and the file added in the merge, not the branch's own files.
- The binary file is one `Binary files … differ` line, the rename a `rename from`/`rename to` pair, CJK and spaced names unescaped, dates in the author's zone.
- Read the text as someone without the app would: can you tell which commit follows which, and what each merge itself changed?
