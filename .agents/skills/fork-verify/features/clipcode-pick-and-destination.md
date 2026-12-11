# ClipCode copy picker and paste Move All To

## Sub-features

- Copy picker: Project view right-click on a folder (or several paths) → ClipCode: Copy to Clipboard opens a tree with folder sizes, files over 10 MiB in the warning colour, and "N files · size · ≈tokens" for the ticked set. Cache folders (`node_modules`, `target`, `dist`…) and `.gitignore`d paths start unticked; ticking one reads it. A single file bypasses the picker and still uses the large-copy check.
- Move All To: in Paste and Restore Files, puts every entry under one folder (the Destination line shows it); a second Move All To starts from that folder, Reset Destinations undoes it.

## Driving it (verified 2026-12-01 with `bridge-js.mjs`, no Tauri MCP in that session)

- Fixtures: two git repos with different layouts (e.g. `app/{src,node_modules,dist,gen}` with `gen/` in `.gitignore`, and `packages/web/src/main.ts`), opened in two windows with `openProjectInWindow`; answer the trust dialog by clicking its "Trust Project" button.
- Context menus: `contextmenu` MouseEvent on the `[role=treeitem]`, then click the `[role=menuitem]`.
- Dialog tree: expand by dispatching pointerdown/mousedown/mouseup/click on the row's `[data-tree-toggle]` (ArrowRight on the row does nothing); tick with a `mousedown` on the row's `[role=checkbox]`; select a paste row by clicking its name span. The prompt's input takes `document.execCommand("insertText")`.
- Screenshots without real input: `screencapture -x -o -l <window id>`, the id from `CGWindowListCopyWindowInfo` filtered by the dev pid and the window title.

## Proof

- Expand an ignored folder and a cache, then filter for a child. Bulk select and reset must leave excluded descendants unticked. Manually select a matching child and verify bulk deselect clears it.
- Confirm a large folder in the picker. Expect no second prompt if the file count and largest file stay within the preview. Repeat after adding files to the fully selected folder before pressing Copy. If the result exceeds the preview and meets the large-copy threshold, cancel the new prompt and check the clipboard is unchanged.
- Clipboard (`pbpaste`) holds exactly the ticked files; the picker's tokens equal the payload's `estimate_tokens` minus header and `clipcode-root` lines, and the copy notification's `~tokens` equals the whole payload's.
- After Restore, the files exist under the chosen folder on disk, the old layout's folder was not created, untouched files remain.
- To check the Git integration switch, open a commit replay preview in a disposable repository, disable Git, then confirm. Compare HEAD and the payload file on disk. With Git still disabled, paste the same commit payload again, then restore a plain file. The first sequence checks confirmation of an existing preview; a fresh paste exercises a separate command.
- To check branch action titles, keep A selected globally while the Git Log tab shows only B. Open the context menu of B’s local branch and read both ClipCode labels. Selecting B globally exercises a different menu path and can hide the issue.
