# ClipCode copy picker and paste Change Destination

## Sub-features

- Copy picker: Project view right-click on a folder (or several paths) → ClipCode: Copy to Clipboard opens a tree with folder sizes, files over 10 MiB in the warning colour, and "N files · size · ≈tokens" for the ticked set. Cache folders (`node_modules`, `target`, `dist`…) and `.gitignore`d paths start unticked; ticking one reads it. One file copies at once, as before. The #603 large-copy confirm still follows.
- Move All To: in Paste and Restore Files, puts every entry under one folder (the Destination line shows it); a second Move All To starts from that folder, Reset Destinations undoes it.
- Change Destination: in Paste and Restore Files, select a folder or file row, then Change Destination… re-plans the preview (create/overwrite badges update, moved rows say "from <payload path>"); Reset Destinations undoes it.

## Driving it (verified 2026-12-01 with `bridge-js.mjs`, no Tauri MCP in that session)

- Fixtures: two git repos with different layouts (e.g. `app/{src,node_modules,dist,gen}` with `gen/` in `.gitignore`, and `packages/web/src/main.ts`), opened in two windows with `openProjectInWindow`; answer the trust dialog by clicking its "Trust Project" button.
- Context menus: `contextmenu` MouseEvent on the `[role=treeitem]`, then click the `[role=menuitem]`.
- Dialog tree: expand by dispatching pointerdown/mousedown/mouseup/click on the row's `[data-tree-toggle]` (ArrowRight on the row does nothing); tick with a `mousedown` on the row's `[role=checkbox]`; select a paste row by clicking its name span. The prompt's input takes `document.execCommand("insertText")`.
- Screenshots without real input: `screencapture -x -o -l <window id>`, the id from `CGWindowListCopyWindowInfo` filtered by the dev pid and the window title.

## Proof

- Clipboard (`pbpaste`) holds exactly the ticked files; the picker's tokens equal the payload's `estimate_tokens` minus header and `clipcode-root` lines, and the copy notification's `~tokens` equals the whole payload's.
- After Restore, the files exist under the chosen folder on disk, the old layout's folder was not created, untouched files remain.
- To check the Git integration switch, open a commit replay preview in a disposable repository, disable Git, then confirm. Compare HEAD and the payload file on disk. With Git still disabled, paste the same commit payload again, then restore a plain file. The first sequence checks confirmation of an existing preview; a fresh paste exercises a separate command.
- To check branch action titles, keep A selected globally while the Git Log tab shows only B. Open the context menu of B’s local branch and read both ClipCode labels. Selecting B globally exercises a different menu path and can hide the issue.
