# ClipCode round trips (copy, paste, replay, branch restore)

Whether what was copied comes back unchanged. Two test rounds on 2026-12-27 found about 25 bugs here, and many of them showed a success message. The picker and Move All To are in [clipcode-pick-and-destination.md](clipcode-pick-and-destination.md), speed in [clipcode-perf.md](clipcode-perf.md).

## Random round trips (no app needed)

```bash
cargo build -p ide-host --example clip_driver   # through the machine's own build rules
python3 .agents/skills/fork-verify/scripts/clipcode-roundtrip.py branch   # 300 branch copies and restores
python3 .agents/skills/fork-verify/scripts/clipcode-roundtrip.py flow     # 200 flows of 30 steps
```

- `branch` mixes Git settings, file kinds, commit messages and base branches. `WRONG` is a success message with different data and must be 0; `refused` is an error the user sees, so read why. On `fadebd0106`: 115 same, 142 wrong, 43 refused, in about 80 s.
- `flow` mixes copying, staging, pasting, renaming, switching branches, stashing and replaying, and checks both repositories after every step. On `fadebd0106`: 0 failed, in about 5 minutes.
- The seeds are fixed, so a failure repeats. After a fix run the default seed, then another `--seed`: the default one alone only shows that the known cases are fixed.

## Proof

Compare the state, never the message or its counts alone:

- The restored commits: tree, author, email, date with its zone, and the whole message.
- What the user had before: files that Git ignores, untracked files, the index, stashes, the current branch or detached commit, and an unfinished `git am`, merge or rebase. Check them after a failed restore too, which is when they were lost.
- Files outside the paste: same bytes, mode and modification time.

## Cases that found bugs

- **The user's own Git settings**: prefixes, `format.signOff`, `format.coverLetter`, `diff.context`, `apply.whitespace`, a missing `user.name`, signing that fails, sparse checkout.
- **Messages that look like mail**: `[TAG]` titles, a `---` line, a body starting with `From:`, `Date:` or `Subject:`, `base-commit:`.
- **Content**: CRLF, Big5, trailing spaces, a file replaced by a folder of the same name, a BOM before the first header, text wrapped in a Markdown fence.
- **Another program writing during the paste**: a file that was new in the preview, one already allowed to be overwritten, one to be deleted, and one a later commit of a replay writes. Fix the moment with the `apply_observed` callback (`crates/ide-clip/src/transfer.rs`), not a sleep.
- **Interruption**: cancel, a full disk, a killed process, a lost web connection. Then do what the user would do next, usually try again, and look for a repeated commit.
- **Two windows** with a paste preview open at once.

## Gotchas

- Test another tool's ClipCode in the version the user has installed (`ls ~/.vscode/extensions`), not a source folder that happens to be on the machine: an old copy produced two false bugs.
- After copying about 100 MB repeatedly, RSS stays near 2 GiB although the text was freed (`vmmap` lists it as `Malloc Large (empty)`). Judge a leak by `footprint` as in `../SKILL.md` (Measuring jank), next to a run that leaves the app idle.
- Copy Exact Branch: paste into a repository that lacks the commits (`git clone --single-branch --no-tags` over `file://`). A plain local clone already holds them, so a broken restore still looks right.
- Not bugs: a file paste drops the final newline (the shared format), a replay runs no hooks, and pasting the same commits twice creates them twice.
