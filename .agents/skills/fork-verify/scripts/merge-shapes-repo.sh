#!/bin/bash
# Builds a small repository with every merge shape, for features that read commits (log, copy, diff of a
# commit): clean, hand-resolved conflict plus a file added in the merge, octopus, main merged back into a
# branch and the branch merged again, unrelated history; also fast-forward, rename, binary, mode change,
# delete, revert, empty commit, CJK and spaced file names. Fixed dates and content, so hashes repeat.
# Usage: merge-shapes-repo.sh <new directory>
set -euo pipefail
R="$1"; rm -rf "$R"; mkdir -p "$R"; cd "$R"; git init -q -b main
export GIT_AUTHOR_NAME=Ann GIT_AUTHOR_EMAIL=ann@example.com GIT_COMMITTER_NAME=Ann GIT_COMMITTER_EMAIL=ann@example.com
t=1700000000; c() { t=$((t+3600)); GIT_AUTHOR_DATE="$t +0800" GIT_COMMITTER_DATE="$t +0800" git "$@"; }
printf 'line1\nline2\nline3\n' > app.txt; printf 'readme\n' > README.md; git add .; c commit -q -m "root: add app and readme"
printf 'line1\nline2 main\nline3\n' > app.txt; c commit -q -am "main: change line2"
git checkout -q -b feat-a HEAD~1
printf 'a1\n' > a.txt; git add .; c commit -q -m "feat-a: add a.txt"
printf 'a1\na2\n' > a.txt; c commit -q -am "feat-a: extend a.txt" -m "Second paragraph.\n\n中文說明：這是多行訊息。"
git checkout -q main; c merge -q --no-ff feat-a -m "Merge branch 'feat-a' (clean)"
git checkout -q -b feat-b HEAD~1
printf 'line1\nline2 from b\nline3\n' > app.txt; c commit -q -am "feat-b: change line2 differently"
printf 'b\n' > b.txt; git add .; c commit -q -m "feat-b: add b.txt"
git checkout -q main; printf 'line1\nline2 main again\nline3\n' > app.txt; c commit -q -am "main: change line2 again"
c merge -q --no-ff feat-b -m "Merge branch 'feat-b' (conflict)" || true
printf 'line1\nline2 resolved by hand\nline3\n' > app.txt; printf 'extra added in merge\n' > evil.txt; git add .; c commit -q --no-edit
git checkout -q -b feat-c; git mv README.md docs.md; printf 'readme\nmore\n' > docs.md; git add .; c commit -q -m "feat-c: rename README to docs and edit"
git checkout -q main; c merge -q --ff-only feat-c
git checkout -q -b feat-d; printf 'd\n' > d.txt; git add .; c commit -q -m "feat-d: add d.txt"
git checkout -q -b feat-e main; printf 'e\n' > e.txt; git add .; c commit -q -m "feat-e: add e.txt"
git checkout -q main; c merge -q --no-ff feat-d feat-e -m "Merge branches 'feat-d' and 'feat-e' (octopus)"
git checkout -q -b feat-f; printf 'f1\n' > f.txt; git add .; c commit -q -m "feat-f: add f.txt"
git checkout -q main; printf 'hot\n' > hot.txt; git add .; c commit -q -m "main: hotfix"
git checkout -q feat-f; c merge -q --no-ff main -m "Merge branch 'main' into feat-f (criss-cross)"
printf 'f1\nf2\n' > f.txt; c commit -q -am "feat-f: more"
git checkout -q main; c merge -q --no-ff feat-f -m "Merge branch 'feat-f'"
git checkout -q --orphan other; git rm -rfq .; printf 'other\n' > other.txt; git add .; c commit -q -m "other: unrelated root"
git checkout -q main; c merge -q --no-ff --allow-unrelated-histories other -m "Merge unrelated history 'other'"
printf 'bin\0\1\2\n' > bin.dat; chmod +x app.txt; git rm -q a.txt; git add .; c commit -q -m "main: binary, mode change, delete a.txt"
c revert --no-edit HEAD >/dev/null
c commit -q --allow-empty -m "main: empty commit after"
git tag v1.0
printf 'x\n' > '中文 檔名.txt'; printf 'y\n' > 'with space.md'; git add .; c commit -q -m "main: 中文檔名與空白檔名"
git log --graph --oneline --all
