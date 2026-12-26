# Clipboard paste

## Sub-features

Paste into editor, terminal and inputs from: right-click menu, command palette, ⌘V (native Edit → Paste, a WebKit paste event). Menu and command-palette pastes read text through the `clipboard_text` command instead of WebKit's clipboard API, which would show the "Paste" callout.

## How to get to it (user POV)

Copy text in another app, then paste in OpenIDEA from each entry above.

## Driving it (Tauri MCP + osascript)

- Open the fixture with Tauri MCP, then `manage_window action=focus windowId=project-N` so System Events sees that window.
- Copy a fresh `pbcopy` sentinel from outside the app, then paste with a real ⌘V (`../SKILL.md`, Real input recipes).
- Other entries: native Edit → Paste via `osascript click menu item "Paste" of menu "Edit"`; the webview right-click menu and command palette can be opened with Tauri MCP, but the content must still come from `pbcopy`.
- Proof: the sentinel appears in `webview_find_element selector=.cm-content` text (or the terminal buffer), and `screencapture -x` shows no WebKit "Paste" bubble.

## Gotchas

- A WebKit "Paste" permission bubble is a product bug (users see it too) → FAIL.
- Re-test on the installed release build, not only dev.

## Grid copy format

For changes that remember a copy format, copy two cells (`red` and `blue`) as CSV without headers, then copy one cell containing `red,blue` as TSV. Verify identical plain text. Paste the second copy over a cell with a sentinel immediately to its right. The comma must stay in one cell and the sentinel must survive. Repeat with the second copy from a different grid to catch shared state.
