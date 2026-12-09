# ClipCode copy and paste performance (60k-file fixture)

What the perf work (#783 #786 #793 #795) must keep: copying a large folder (picker, copy, the non-text dialog) and pasting it back (preview, restore). Read SKILL.md "Backend time" first: measure on this Mac, crates optimized, A/B interleaved.

## Fixture

60,000 small `.ts` files plus an ignored 20,000-file `node_modules`, as a git repo, and an empty paste target:

```bash
S=<scratch dir>; mkdir -p "$S/repo60k" "$S/dest"
python3 -I - "$S/repo60k" <<'PY'
import os, sys
src = sys.argv[1]
for i in range(60000):
    d = f"{src}/data/d{i//600:03}/e{(i//30)%20:02}"
    if i % 30 == 0: os.makedirs(d, exist_ok=True)
    open(f"{d}/f{i:05}.ts", "w").write(f"export const v{i} = {i};\n" * 4)
for i in range(20000):
    d = f"{src}/data/node_modules/p{i//100:03}"
    if i % 100 == 0: os.makedirs(d, exist_ok=True)
    open(f"{d}/m{i:05}.js", "w").write("module.exports = 1;\n")
PY
(cd "$S/repo60k" && git init -q && echo node_modules/ > .gitignore && git add -A && git -c user.name=t -c user.email=t@t commit -qm init)
(cd "$S/dest" && git init -q && git -c user.name=t -c user.email=t@t commit -q --allow-empty -m init)
```

Then wait until `ps -Ao pcpu,comm | grep fseventsd` stays under ~10% (5+ minutes), or interleave every A/B round.

## Driving it

- Open the fixture in the app: `openProjectInWindow(path, true, [])` from `/src/features/app/windows.ts` through `scripts/bridge-js.mjs`, then click the trust dialog's "Trust Project" button.
- Copy timing: `scripts/clip-copy-time.sh <folder>...` runs `clipCopy` Exclude then Include and prints seconds, file counts, estimated vs real Include bytes and payload hashes.
- Picker, paste preview and restore: run the real actions (`clip.copyFiles`, `clip.paste`) and time until the dialog appears or closes.
- A non-text file must contain NUL bytes (`bytes(range(256)) * 16`). All-0xFF content is decoded as a legacy-encoding text file and never reaches the non-text path.

## What proves it

- Before/after times from the same sitting, with load logged per round.
- Payload hashes identical before and after, for Exclude and Include, and the dialog's estimated Include bytes equal to the real Include payload's UTF-8 length (a JS string's `length` counts UTF-16 units).
- After a restore, every pasted file equals its source (`cmp` over the tree).

## Reference numbers (Mac mini, 2026-12-04)

Picker 2.4–6.5 s → 1.0–1.5 s; text-only copy 15.3–18.4 s → 9.9–10.5 s; first copy with one non-text file 28–40 s → 10–16 s; restore 286.7 s → 19.7 s. Restore of files that already exist stays slow on purpose (full sync per overwrite).
