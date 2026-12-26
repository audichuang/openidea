# Project window tabs (macOS window groups)

## Sub-features

- Projects opened with **New Tab** (Open project dialog button, or "Open project in: New tab") join the current window's group on every platform. On macOS the system "Prefer tabs" preference (`AppleWindowTabbingMode`, upstream's `new_project_tab_target`) also groups a project opened in a new window: `always`, or `fullscreen` (the default when the key is unset) while the active project window is in full screen; `manual` never.
- On macOS a group is a native NSWindow tab group that the app's model drives: `sync_tab_group` in `src-tauri/src/macos.rs` applies the model, and AppKit is not read back into it. `hide_tab_bar` hides AppKit's tab bar after each group change, and the app draws its own tab row **below the main toolbar** (IntelliJ layout) in windowed and fullscreen mode (`src/workbench/WindowGroupTabs.tsx`). The AppKit layer is upstream's; what the fork keeps is listed in `FORK.md`'s window-group decision.
- Switch tab, close on hover, drag to reorder, "Move Tab to New Window".
- Tab context menu: Close Tab, Close Other Tabs, Close Tabs to the Left/Right (`close_tabs` in `src-tauri/src/window_groups.rs`; Left/Right are disabled on the first/last tab). Every window runs its close guard at once; one that must ask takes the prompt turn and comes to the front (`begin_prompt`), and all hide together once every one is ready (`ready_to_close`). In the code, Cancel keeps the remaining tabs open too (`cancel_close`) and leaves the tab that asked in front; when the batch finishes, the clicked tab is selected. Not measured in the app.
- Joining a group while it is fullscreen: the new tab must fill the screen (minus the notch safe area). The window is built hidden and ignores its own saved frame (`JOINING_GROUP` in `windows.rs`), then joins and is shown by `select`.

## How to get to it (user POV)

- With a project open, open another and pick **New Tab** in the "Open project" dialog (`openProjectWithPolicy` from `src/features/app/windows.ts`; the dialog's buttons are webview DOM). Or open two project windows ("New Window"), then **Window → Merge All Project Windows** (native menu bar; osascript `click menu item "Merge All Project Windows" of menu "Window" of menu bar 1`).
- Switch tabs by clicking or ⌥⌘PageDown/PageUp; drag to reorder; tab close button; **Move Tab to New Window**. Tabs cannot be dragged out of the window.
- Fullscreen with the green traffic light, ⌃⌘F, or osascript `click menu item "Enter Full Screen" of menu "View" of menu bar 1` (Tauri MCP `setFullscreen` is not permitted).
- To zoom a group, click `Window › Zoom` in the menu bar with osascript: the webview may not call `maximize()` and the custom title bar exposes no `AXZoomButton`.
- The Window menu also lists every tab; picking a hidden one there is AppKit's own selection and does not go through `switch_tab_group_now`.
- Groups restore on restart when "Reopen projects on startup" (`general.reopenLastProject`) is on (`docs/workspaces-and-window-groups.md`).

## Driving it with native tools (+ Tauri MCP for the tab row DOM)

- Fixture projects: a few `git init` dirs under `$S/tabs/{alpha,beta,gamma}`.
- Start state: with the app stopped, write `window-groups.json` in the worktree's dev data dir (`~/Library/Application Support/<worktreeId>`, `worktreeId` in `scripts/dev-session.ts`), e.g. two projects in one group and a third alone; it is restored on launch. A fresh worktree first asks to trust each fixture: tick the folder checkbox (the button turns into 信任資料夾 / Trust Folder) so later launches restore without asking.
- Tab row DOM and titles: `webview_dom_snapshot type=accessibility selector='[role=tablist][aria-label="Project windows"]'` (tabs show `[selected]`). osascript `windows of process` returns only the selected window of a native tab group, so count tabs here or in the Window menu.
- `windowGroupCurrent()` marks the calling window as `current`, not the shown tab: find the shown tab from `kCGWindowIsOnscreen`.
- Window frames (windowed vs fullscreen): osascript `{position, size} of windows`; compare with the screen size. It comes back empty while the group sits in a fullscreen Space or another app is in front; read `kCGWindowBounds` and `kCGWindowIsOnscreen` from `CGWindowListCopyWindowInfo` (a few lines of Swift, filtered by the app's pid) instead.
- Drag reorder: `scripts/drag.swift` in screen points computed from the window origin + tab rect; then re-read tab order through Tauri MCP **and** the native order (Window menu lists tabs in order).
- Screenshot with `screencapture -x`, fullscreen included: the toolbar must be above the tab row, with no AppKit tab bar anywhere.
- In the group's own fullscreen Space, click a page toolbar button and a tab with cliclick and check they acted: nothing native may cover them. Moving the pointer to the top edge still shows the menu bar.
- With native input blocked (another app's dialog on screen), the Window-menu selection is reproduced by `window.__TAURI__.window.getCurrentWindow().setFocus()` on the hidden tab (needs `pnpm dev:app`).
- The unsaved-changes prompt rarely shows, because auto save writes the file on tab switch and focus loss. To test it, put `[files]` / `autoSave = false` in the fixture's `.openidea/settings.toml` and reopen that project; written while the project is open, it does not take effect.

## Checks: fullscreen

The Mac mini's screen is 1920×1080 points. A tab at 0,30 1920×960 (the visible screen area) after leaving fullscreen is the failing signature. Notched displays are not covered there; note them as untested.

- **AppKit tab bar**: it moves to whichever tab is shown and returns when the group changes. It must stay gone across tab switch, new tab, resize, fullscreen enter/exit. Whether it flashes during those was not measured.
- **New tab in a fullscreen group**: the new window must fill the screen, not stay at 1440x900. Recheck this on every change here.
- **A saved size must not win** (#71): to test a saved size as wide as the screen (a notched MacBook's usual case) on the Mac mini, stop the app, give the next label (e.g. `project-4`) a frame of 3840 × 1800 physical pixels at 0,0 in the dev data dir's `.window-state.json` (a hidden file), relaunch, and open a project as a new tab from the fullscreen group. Read the frame each second with osascript: it must reach 1920×1080 by itself, not only after a tab or Space switch. Not measured on upstream's layer.
- **Menu bar shown in fullscreen** (`defaults write NSGlobalDomain AppleMenuBarVisibleInFullscreen -bool true`, delete the key afterwards): the group is 1920×1050 below the menu bar and must stay so, at 0% CPU (no resize loop), with the page toolbar still clickable by a real cliclick. Not measured on upstream's `titlebar.rs`.
- **Escape must not leave fullscreen**, in two cases (#302): with the page focused (after a real `cliclick` into the editor or onto a tab) it is upstream's `src/workbench/fullscreenEscape.ts`; with the window itself as first responder (just entered fullscreen, no click yet) the fork's `cancelOperation:` in `src-tauri/src/macos/fork.rs` swallows it. Press it with `osascript ... key code 53` (a Tauri MCP key event never reaches AppKit) and read `AXFullScreen` of window 1.
- **Switch tabs in fullscreen, then leave with ⌃⌘F**: the newly shown tab must return to the group's windowed frame. Do it again after adding a tab while the group is fullscreen, after picking the hidden tab from the Window menu (#654), and after a ⌘Q relaunch that restored the group in fullscreen (#821).
  - That relaunch needs `selected: 1` in `window-groups.json` (quit while the second tab is shown) and `main` holding a project: the shown tab must reopen at the screen size.
  - Copied state files alone open `main` on Welcome in a fresh worktree (its remembered project is in the webview's storage), which takes another restore path; do the first quit in the app.
- **Interleaved join**, after any change to `tab_join_blocked` / `wait_until_tabbable` or upstream's `DeferredJoins`: B+C grouped with C shown in fullscreen, C starts leaving, `join(A, C)` then `join(B, A)` at once. The app must not abort (#1189).
- **Add an already-open windowed project, resized smaller, to a fullscreen group** with New Tab (`openProjectWithPolicy(path, [], "tab")`; `openProjectInWindow(path, true)` only focuses a project that is already open): it must be screen-size as the shown tab, and the hidden tabs must keep their windowed size. Include a window that was never in a group (#830). Wait until that window shows its project first, or New Tab opens a second window for it.
- **Merge All while a group is fullscreen** (a windowed project beside it) must not abort the app. Invoke it from the fullscreen group's shown tab, not only from the windowed project, and also twice in a row 0.15 s apart.
  - The abort shows only as `fatal runtime error: Rust cannot catch foreign exceptions` in the dev log: judge whether the app died from that line rather than `kill -0`. The crash report has no Objective-C backtrace, so find the throwing AppKit call with temporary `eprintln!`s.
  - `styleMask` and `is_fullscreen()` turn false as soon as the exit animation starts; only `titlebar.rs`'s full-screen state lasts until `didExitFullScreen`.

## Checks: session restore

A change to window session save/restore (`src-tauri/src/window_groups.rs`) needs ⌘Q (confirm Exit / 結束) and a relaunch covering all six. The bridge port can change after the relaunch: re-read `pnpm dev:status`.

1. The main window inside a tab group.
2. An ungrouped project window.
3. An untrusted folder declined with Don't Open.
4. A group that was fullscreen at quit, which must reopen fullscreen (the fullscreen flag and `main-window-fullscreen.json` are the fork's, upstream saves neither). A rebase that touches `macos.rs` or `window_groups.rs` risks this one first: restoring adds tabs to a `main` that already reopened in fullscreen.
5. `main` alone on its own project next to a group saved in fullscreen: `main` must keep its own entry's state.
6. `general.openProjectIn` = `"tab"` with `main`'s project declined to Welcome: `main` stays alone on Welcome while the other windows merge and take the saved fullscreen.

Picking a tab from the native Window menu switches it in AppKit without going through `select`: after that and a ⌘Q, `selected` in `window-groups.json` must point at the tab that was shown (fork focus hook; upstream PR 7462).

## Checks: closing and opening windows

Recheck the closing cases when a rebase touches `closeGuard.ts`, `window_close_context` or window closing.

- The red traffic light pressed through AX (System Events `click` on the window's `AXCloseButton`) closes only the selected tab, not the group. This was measured before the switch to upstream's AppKit layer, and never with a physical click. A first real click on the button may only focus the window.
- When a whole group closes at once with the group as the only window, its first member in label order returns to the Welcome screen and the app keeps running (#194); with another window open, no Welcome screen appears.
- In that close, a member with unsaved changes that is not the first keeps its prompt and stays in front of the Welcome window (#209); Cancel leaves the Welcome window plus that project's window. This is the case the switch to upstream's layer most likely changed. With other agents' apps on screen, compare z-order with `CGWindowListCopyWindowInfo` instead of trusting a screenshot.
- Opening several project windows at once (e.g. `Promise.all` over `commands.windowOpenProject(path, true, [])`) must give each a different `project-N` label, without a panic in the dev log (the `CREATING` lock in `windows.rs`). New windows wait on "Trust and Open Project?", so the call does not return until each is trusted.

## Known, and what counts as a regression

- Known and open: a zoomed group that gets a new tab unzooms to 0,30 1900×940 instead of its own size (#668, listed in `docs/fork/known-issues.md`).
- Fixed, so seeing one again is a regression: a tab moved out of a fullscreen group cannot leave fullscreen (#352); a join that pulls the last live tab out of a group loses that group's dormant tabs (`windowGroupHibernate(label)` makes one; #1191).
