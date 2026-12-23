---
name: fork-verify
description: >-
  Proves any OpenIDEA change in the running app in this fork (macOS); use it wherever a skill or tool says `verify` or `/verify`. Tauri MCP (`mcp__tauri__*`) drives and asserts everything inside the webview; real OS input that synthetic events cannot reach (⌘V and other native-menu shortcuts, real clicks, hover, drags, native menus and dialogs) goes through Computer Use (lcu in Claude Code, Computer Use in the Codex app) on the dev app started inside an .app runner, or through osascript and cliclick in a session without Computer Use, with screencapture for pixels and AppKit chrome (project window tabs, fullscreen). Lists Tauri MCP pitfalls on this app and the fork feature map (`features/`: Annotate, window tabs, incoming check, clipboard paste, themes, Git Graph, Git performance on a large repo, all-in-one diff scrolling).
---

# Verify OpenIDEA in the real app (fork, macOS)

Covers launching and driving the dev app through Tauri MCP, when synthetic Tauri MCP input is not enough and how to send real OS input instead, what broke on this app, and the fork's feature map (`features/`). A Settings window is `settings-<parent label>`, e.g. `settings-project-2`.

## Verify a change, in order

1. **Pick a path for every case before launching.** List what the change touches and look each item up in the split table below. Webview-only cases use Tauri MCP; anything that starts in AppKit (native-menu shortcuts, native menus, real mouse, window chrome) uses real OS input. A case with no path is unverified, not passed. A change to a shared component (its CSS, or a component several views embed) is one case per host: list the hosts with `rg` and open each, hosts whose height is not fixed (dialogs) included. A diff layout fix measured only in the Git Graph PR view collapsed the diff dialog to 0 px (2026-11-12).
2. **Launch and connect** (Launch, Doctor): `pnpm dev:app` with `~/.cargo/bin` on `PATH`, wait for `pnpm dev:status`, then `driver_session start` on the reported port. Take window labels from `pnpm dev:status`, not `manage_window list`, and pass `appIdentifier` and `windowId` on every call. Reuse a running app only if it was built after your last Rust change.
3. **Set up through Tauri MCP.** The app reopens the last projects on launch; open your own fixture with the `openProjectInWindow` recipe, trust it, and note any setting you change so you can restore it.
4. **Act like a user.** Before the first real OS input or new window, check for another worktree's dev app (Launch). For AppKit cases, `manage_window focus` the window, then act through Computer Use on this worktree's app, or send osascript or cliclick to its pid when the session has no Computer Use ("Computer Use on the dev app"). Clipboard cases start with a fresh `pbcopy` sentinel from outside the app.
5. **Assert on the result, not the action.** "Pressed key" or "Clicked" from a Tauri MCP tool proves nothing: read the document text, DOM or files through Tauri MCP. For system-level results (permission bubbles, dialogs, AppKit chrome) take `screencapture -x` and look at it.
6. **Record and clean up** (Evidence, Cleanup).

Before reporting PASS, check:

- Every AppKit-path case was driven with real OS input (Computer Use, osascript or cliclick). A Tauri MCP ⌘V reports success and pastes nothing.
- Clipboard proof used a sentinel copied from outside OpenIDEA.
- A `screencapture` was checked for a WebKit permission bubble or an unexpected dialog; Tauri MCP screenshots never show them.
- The running binary was built after the last Rust change.
- Light and dark themes were covered for anything colored.
- Settings are restored, the app you started is stopped, build output is handled per Cleanup. Dialogs from other apps were left for the user.

The pitfalls behind these rules are listed in "Tauri MCP on this app"; read them before the first call.

## The split: Tauri MCP for the webview, real OS input for AppKit

```text
            ┌───────── one `pnpm dev:app` process ─────────┐
 Tauri MCP ─┤ webview: DOM, CSS, app state, webview menus, │
 (synthetic)│ dialogs, editor text, window screenshots     │
            ├──────────────────────────────────────────────┤
 Computer  ─┤ macOS: real keystrokes, native menu bar and  │
 Use, or    │ dialogs, window focus, real clicks and drags │
 osascript/ │ (Computer Use needs the .app runner)         │
 cliclick   │                                              │
            ├──────────────────────────────────────────────┤
 screencap. │ pixels: AppKit chrome, permission bubbles    │
            └──────────────────────────────────────────────┘
```

Tauri MCP events are synthetic (`isTrusted === false`, `event.detail === 0`) and never pass through AppKit. That is enough when a webview handler is the code under test, and not enough when the path starts in AppKit. Measured 2026-11-04 on the same editor:

| Test                                                                                          | Result                                                                                                              |
| --------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------- |
| Tauri MCP `webview_keyboard press v modifiers=[Meta]` with a sentinel on the clipboard        | Nothing pasted. ⌘V is the native Edit → Paste menu item (`src-tauri/src/menu.rs`), which a DOM event never reaches. |
| `osascript` `keystroke "v" using command down` to the `pnpm dev:app` process                  | Sentinel pasted, no WebKit "Paste" bubble (`screencapture`).                                                        |
| `cliclick c:x,y` on a project tab, coordinates from Tauri MCP                                 | Real click switched the focused window (`pnpm dev:status`).                                                         |
| Tauri MCP click vs `cliclick c:x,y` on the same Project tree row                              | MCP: `isTrusted` false, `detail` 0, no `pointerdown`. cliclick: `isTrusted` true, `detail` 1, `pointerdown` fired.  |
| Tauri MCP `webview_screenshot` vs `screencapture -x`                                          | MCP shows the webview only; system dialogs, notifications and the menu bar appear only in `screencapture`.          |
| lcu `getApp` with the dev bundle id or the binary path                                        | `Invalid app`: lcu cannot attach to the plain `pnpm dev:app` process.                                               |
| lcu `getApp(<identifier>)` on `pnpm dev:app` started with `app-bundle-runner.sh` (2026-12-13) | Attached; a real click switched the Welcome tab and the native Edit menu's items were readable from the AX tree.    |

| Situation                                                                             | Use                                                                                                 |
| ------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------- |
| Webview menus, dialogs, settings pages, colors, layout, editor content                | Tauri MCP only. A synthetic click runs the same handler as a user click.                            |
| Native-menu shortcuts (⌘V, ⌘C, ⌘Z, ⌃⌘F), native menu items, clipboard reads, OS focus | Tauri MCP sets up → `osascript` sends the key or clicks the menu item → Tauri MCP reads the result. |
| Real mouse: hover-only controls, drag and drop, anything that checks `isTrusted`      | `cliclick` at screen coordinates computed from Tauri MCP rects (below).                             |
| Window tab group, fullscreen frames, traffic lights                                   | `osascript` frames + `screencapture`; Tauri MCP reads the tab row DOM the app draws.                |

Do not accept a Tauri MCP event as proof for rows 2–3.

### Computer Use on the dev app

lcu (Claude Code) and Computer Use (Codex app) attach only to a bundled app, so start `pnpm dev:app` with the runner, which copies the binary into `target/debug/openidea.app` (bundle id = the worktree identifier) and runs it there; Vite, the bridge and `pgrep -f "^<worktree>/target/debug/openidea"` work as before:

```bash
export PATH="$HOME/.cargo/bin:$PATH"
env CARGO_PROFILE_DEV_DEBUG=0 \
  "CARGO_TARGET_$(rustc -vV | sed -n 's/^host: //p' | tr a-z- A-Z_)_RUNNER=$PWD/.agents/skills/fork-verify/scripts/app-bundle-runner.sh" \
  pnpm dev:app > "$S/dev.log" 2>&1   # run_in_background
```

Then `getApp("<identifier from pnpm dev:status>")`, never `"OpenIDEA"` (the installed release). Element indices change after every action: read the AX state again before the next click.

- **When to use which.** A session with Computer Use uses it for every real-input case, and keeps the bridge for setup and assertions. A session without it, or with nobody watching, uses the osascript/cliclick recipes below: subagents, `codex exec`, and every Orca bot or `pick-claude-account` worker (their profiles have lcu, but no one answers its approval); both count as real input.
- **First attach asks the user, per worktree.** lcu stores approvals by bundle id and the runner's id is per worktree, so each new worktree asks once. Nobody answering means `getApp` waits indefinitely (lcu's approval timeout is 2^31-1 ms), and pre-approving with `lcu apps allow <.app>` needs the owner's Touch ID or password (Mac mini, 2026-12-13).
- Set the runner only on the `pnpm dev:app` command, never in `.cargo/config.toml`: Cargo applies it to `cargo test` and nextest too.
- A worktree cut from `origin/main` (upstream PRs) has no copy of the runner: point the variable at the main checkout's. The runner takes the identifier from the worktree it runs in.
- No `codesign` needed: the linker's ad-hoc signature was enough (2026-12-13). Inside the bundle `resourceDir()` answers "unknown path"; only the bundled plugin catalog reads it, and the dev build has none.

### Real input recipes

```bash
P=$(pgrep -f "^$(git rev-parse --show-toplevel)/target/debug/openidea" | head -1)   # this worktree's dev process
# Set TITLE to this window's current title from dev:status (it may include the editor filename).
guard_input() { swift .agents/skills/fork-verify/scripts/check-native-input.swift "$P" "$TITLE"; }
guard_input && osascript -e 'tell application "System Events" to keystroke "v" using command down'
# native menu: list items, then `click menu item "<name>" of menu "<menu>" of menu bar 1` (verified: Edit → Paste pasted a sentinel)
osascript -e "tell application \"System Events\" to tell (first process whose unix id is $P) to get name of menu items of menu \"Window\" of menu bar 1"
# window frames (screen points)
osascript -e "tell application \"System Events\" to tell (first process whose unix id is $P) to get {name, position, size} of windows"
# real click / drag / move (screen points)
guard_input && cliclick c:X,Y          # click
guard_input && swift .agents/skills/fork-verify/scripts/drag.swift X1 Y1 X2 Y2   # drag (cliclick `du:` sends an extra buttonless move that cancels tab drags)
guard_input && cliclick m:X,Y          # hover
```

- Inspect the real screen before OS input. A system permission dialog appeared over OpenIDEA while System Events reported the expected frontmost PID and window. The guard also checks WindowServer for on-screen prompts. Run it in the same call immediately before each input, including native menu clicks and wheel bursts. If a prompt is visible, leave it for the user and continue through the webview.
- **Bring the target window forward first**: `manage_window action=focus windowId=project-N`. A window in a tab group, or on another Space (fullscreen), is invisible to System Events until then; only the selected tab of a group is an AX window.
- **Coordinates**: screen point = window origin (from `osascript ... position`) + the element's CSS rect center (from `webview_find_element` or `getBoundingClientRect`). The webview fills the window (`titleBarStyle: Overlay`; the native `NSToolbar` from `src-tauri/src/titlebar.rs` is empty and only places the traffic lights), so no title-bar offset; recheck it once in windowed mode. In fullscreen keep the pointer off the top edge: there the menu bar slides down over the page toolbar and tab row, and a click or capture lands on it. Upstream's `titlebar.rs` hides the native toolbar for the whole fullscreen stay and makes the `NSToolbarFullScreenWindow` strip transparent, so a native toolbar covering the page (the old fork's `AutoHideToolbar`) is a regression to look for, not expected.
- Before a paste test, put a fresh sentinel on the clipboard (`printf 'SENTINEL-%s' $RANDOM | pbcopy`) and read the result through Tauri MCP. Copying inside OpenIDEA hides clipboard bugs.
- Computer Use, `osascript` and `cliclick` drive the real screen: say so to the user first, and don't touch other apps' dialogs (e.g. a "claude wants to control Codex Computer Use" prompt): leave them for the user.

## Tauri MCP on this app

Registered at local scope for this repo in the Claude profiles that work on it (MacBook Pro `~/.claude`; Mac mini `~/.claude`, `~/.claude-ethan`, `~/.claude-la`; 2026-12-13); worktrees, Orca's included, use the main checkout's entry. For a new profile, from the main checkout:

```bash
claude mcp add tauri --scope local -- npx -y @hypothesi/tauri-mcp-server@0.13
```

Keep the minor version equal to the crate (`tauri-plugin-mcp-bridge = "0.13"` in `src-tauri/Cargo.toml`). If the server dropped, ask the user to run `/mcp` to reconnect. A session that never had the tools (a subagent, `codex exec`) talks to the same bridge directly: `node .agents/skills/fork-verify/scripts/bridge-js.mjs <port> <windowLabel> '<script>'` runs `webview_execute_js`'s job; read the DOM through it and keep real input on osascript/cliclick. When native input is off limits (another session is using the screen), screenshot through the same bridge: `bridge-js.mjs <port> - '{"windowLabel":"main"}' capture_native_screenshot` returns the window as a PNG `dataUrl`, balloons included.

Workflow:

1. `driver_session action=start port=<pnpm dev:status port>`.
2. Window labels (`main`, `project-N`) come from `pnpm dev:status`; `manage_window action=list` can miss windows. Pass `windowId` on every call.
3. Find: `webview_dom_snapshot type=accessibility selector=<scope>` (scope it, e.g. `[role=dialog]`; a whole window is large), then act on `ref=eN`.
4. Act: `webview_interact` click / right-click / double-click / hover / scroll by `ref`, CSS, or `strategy=text`.
5. Assert: `webview_find_element` with `properties=["background-color", ...]` returns text, classes, rect, visibility and computed styles in one call. `webview_screenshot` returns the image inline (`maxWidth` keeps it small) and prints the CSS-to-image scale.
6. `webview_execute_js` for app-level setup (see recipes). A bare promise expression works.

Pitfalls found on 2026-11-04:

- **`read_logs source=system` kills the server.** It runs `log show --last 1m` for the whole Mac with no process filter, and the connection closed. Use `source=console` for the webview; read `pnpm dev:app`'s log file (`$S/dev.log`) for Rust.
- **`ipc_monitor` captures nothing here.** It hooks `window.__TAURI__.core`, but the app calls the backend through the `@tauri-apps/api/core` `invoke` module (`src/bindings.ts`). Check backend effects on disk or in the UI instead.
- **`ipc_execute_command` / bridge invoke** only reach plugin commands; app commands answer "Unsupported Tauri command". Call the generated bindings from `webview_execute_js` (recipe below).
- **`webview_keyboard type` fails on CodeMirror** ("HTMLInputElement.value setter"). Use `webview_execute_js`: focus `.cm-content`, then `document.execCommand('insertText', false, text)`.
- **`manage_window action=list` can miss windows** (it listed 3 of 6, including a new project window). `pnpm dev:status` / `ipc_get_backend_state` has the full list.
- **`webview_dom_snapshot` can fail with "aria-api library not loaded"** in a window whose bridge script was not (re)injected. Fall back to `webview_find_element` or `webview_execute_js` in that window.
- **`webview_wait_for` stops at ~5 s** whatever `timeout` says ("Script execution timeout"). Call it again for longer waits.
- **A script whose promise runs past ~5 s comes back empty**: `webview_execute_js` answers "Script execution timeout" and `bridge-js.mjs` returns `null` (a 5 s limit in the bridge's `execute_js.rs`). The script keeps running in the page, so sending it again starts a second copy: two `connectRemote` calls to one host took over each other's remote backend (`taken_over=true` in the dev log, 2026-12-15). Start the work without awaiting it, keep the result on `window`, and read it in later calls.
- **`bridge-js.mjs` also returns `null` for a script that starts with a `//` comment**: the bridge prepends `return ` (`prepare_script` in tauri-plugin-mcp-bridge), so ASI ends the statement there. Put the comment inside the function.
- **A context menu driven by script (a dispatched `contextmenu` event, then `click()` on a row) loses a contenteditable's selection**: WebKit drops it when the menu focuses its first row, so a menu action that refocuses the element finds a caret, not the text (upstream PR 9808, 2026-12-12). Inputs and textareas keep their own selection. Check a contenteditable with a real right-click and click (cliclick). Also close any open popup first: Find Action keeps focus in its search field, so `focus()` on an injected test element does nothing while it is open. Send the `contextmenu` event and the row click in two bridge calls (or await a frame between them): dispatched in one synchronous burst, the menu was built from the state before the right-click's re-render and listed the wrong items (upstream PR 9820).
- **In a diff, ⌘↓ (`diff.jumpToSource` in the IntelliJ keymap) and a double-click open the file in an editor tab**, which ends the diff test. Scroll with Page Down (`key code 121`), or set `scrollTop` for a layout-only check. A wheel `CGEvent` posted from a swift script was not delivered on 2026-11-04 (no Accessibility permission) but reached the page in every counted burst of the all-in-one diff measurements (`features/combined-diff-scroll.md`); check delivery per run as `fast.py`'s `wheel_delta_sum` does. Events posted at `.cghidEventTap` (as `wheel.swift` does) pass through other apps' event taps first: on the Mac mini, Mac Mouse Fix turned one line-unit notch into about 20 decaying pixel events (a 350 ms glide, direction reversed), while stock WKWebView scrolls a notch 40 px in one frame (issue 8571 measurements). For stock behaviour post at `.cgSessionEventTap`, and list active scroll taps with `CGGetEventTapList` before trusting wheel numbers. Page Down and `scrollTop` skip the side-by-side diff's wheel handlers (`diffScroll.ts`), so a wheel bug such as one pane stopping short of a long deletion passes them: dispatch `new WheelEvent("wheel", { deltaY, bubbles: true, cancelable: true })` on each pane's `.cm-scroller` and on `.cm-diffDivider`, then read both panes' `scrollTop`. Those events run only the app's handlers (the pane does not scroll natively), so report a real mouse wheel as unverified.
- **The UI language follows the system** (`navigator.language`, `src/platform/i18n.ts`) unless a setting overrides it; on the Mac mini it is `zh-TW` (Next Difference is `下一個差異`, upstream PR 8712). Match `aria-label`s in both languages, or look the label up in `src/platform/locales/text/zh-TW.json`.
- Synthetic clicks have `event.detail === 0`; CodeMirror treats them as line-select clicks. Set the caret through `document.querySelector('.cm-content').cmTile.view`.
- `strategy=text` can hit a hidden node; prefer the snapshot `ref`. For coordinates use the scale `webview_screenshot` prints, not a fixed ratio.
- The MCP server is shared between sessions: never `driver_session stop` without an `appIdentifier`.
- CSS-module edits often trigger a full page reload in dev: dialogs close, Run sessions and terminal scrollback reset, and each reload spawns a fresh shell. Re-open what you were testing.
- xterm ignores MCP `type` like CodeMirror: focus it, then `document.execCommand('insertText', false, text)`. For Enter, dispatch a `keydown` (`key: 'Enter', keyCode: 13`) on `.xterm-helper-textarea`.
- After the app restarts, a session that answers "Already connected" can still fail every call with `window.__MCP__.resolveAll is not a function`: `driver_session stop appIdentifier=<port>`, then `start` again.
- **On macOS, `OPENIDEA_CONFIG_DIR` / `OPENIDEA_DATA_DIR` / `OPENIDEA_LOCAL_DATA_DIR` / `OPENIDEA_LOG_DIR` do not move the webview's localStorage** (only Windows points the webview profile at the data directory, `webview_profile` in `src-tauri/src/windows.rs`). Two launches of one worktree's dev app with different directories still share localStorage, so a test that plays two devices sets each one's localStorage keys itself before it opens anything. The app appends its dev identifier to each of these directories.
- Background windows throttle timers: `manage_window action=focus` before timing-sensitive steps (debounced LSP/VCS refreshes, `setTimeout` in scripts). Unfocused visible windows screenshot fine; focus if a capture is black.

Recipes (dev build only, since Vite serves `/src/...`):

- **Open a fixture project + file** (setup; the user path is Welcome → Open, a native dialog):
  `webview_execute_js windowId=main script=import("/src/features/app/windows.ts").then(m => m.openProjectInWindow("<S>/repo", true, ["<S>/repo/app.txt"])).then(() => "ok")`.
  A path not trusted before shows **"Trust and Open Project?"** in the window that made the call (`main` for `openProjectInWindow` from `main`, measured 2026-11-17), and the call does not return until it is answered, so don't await it through `bridge-js.mjs` (it times out): snapshot `[role=dialog]`, click the `Trust Project` ref. A path trusted in an earlier run opens without it (the dev data dir persists).
- **Settings** through the same call the Settings page makes:
  `import("/src/bindings.ts").then(m => m.commands.settingsSet("global", "appearance.theme", JSON.stringify("dark"))).then(r => r.status)`.
  Keys and defaults live in `src/features/settings/model/schema.ts` (appearance, general, files …) and `src/platform/workflowSettings.ts` (`vcs.*`). Restore them afterwards.
- **Webview context menus** (gutter, project tree, tabs): `webview_interact action=right-click` on the element, then snapshot `[role=menu]` and click the item's `ref`.
- **Native open panel** (a Browse button): it opens as a sheet on the calling window and the first one can take several seconds, so poll `exists sheet 1 of window "Settings"` on `first process whose unix id is $P` before acting. Its buttons are not direct AX children of the sheet: after `guard_input`, `keystroke return` is Open and typing a name selects that row. Read the field's new value through the bridge. The panel returns a symlink's target, so it can't save a symlink path.

- **Two desktops on one real `openidea-server`** (remote-development evidence, e.g. a shared per-project list): build the server for the host with `rust-remote build --release -p ide-host --bin openidea-server` and copy it back; launch `pnpm dev:app` with `OPENIDEA_SERVER_BINARY=<that file>` (uploaded without a version check) and its own `OPENIDEA_*_DIR` set per desktop. Write the `[[ssh.configs]]` entry into that config directory's `settings.toml` before the launch: a running app did not pick it up. The first connect stops at an unknown host key: compare the fingerprint, back up `~/.ssh/known_hosts`, call `commands.sshTrustHost(<config id>)`, and restore the backup when done. Open with `import("/src/platform/remote.ts").then(m => m.connectRemote({ kind: "ssh", config: <id> }, <remote path>))` without awaiting it, then click `Trust Project`. Switch desktops by stopping the app and launching with the other directories, setting localStorage as above; read the host's files over ssh for the result.

Prefer the user's real path for the behavior under test (click the menu item, not the store setter); internal imports are for setup.

## Launch

From the repo (or worktree) root. `S` is this worktree's scratch directory for logs and throwaway fixtures, so parallel worktrees never share them:

```bash
S=/private/tmp/oi-verify/$(basename "$(git rev-parse --show-toplevel)"); mkdir -p "$S"
PATH="$HOME/.cargo/bin:$PATH" CARGO_PROFILE_DEV_DEBUG=0 pnpm dev:app > "$S/dev.log" 2>&1   # run_in_background
```

Shell state does not carry over between Bash calls: start every call that uses `$S` (fixture scripts in `features/` included) with the same `S=…` line. Copy a `fixtures/` project (go-app, rust-app, ts-app, kotlin-gradle, polyglot) into `$S` before editing it; never commit the `.openidea/` state it creates. A feature that reads commits (log, copy, the diff of a commit) is tested on `scripts/merge-shapes-repo.sh "$S/repo"`, not on a linear history: it has clean, conflict, octopus, back-merge and unrelated-history merges, and a first version checked on one merge copied text nobody could follow (#1239, redone in #1243).

- The agent shell lacks `~/.cargo/bin`; without it the build dies at `cargo metadata`.
- `S` is under `/private/tmp`, not `/tmp`: the app resolves the project root to the real path, and path checks such as tabs following a rename compare literally. A file opened once through `/tmp/…` kept a stale tab after a rename and was misread as a bug in the change (2026-12-01).
- First build takes ~5–10 min. Wait in the background with `until pnpm -s dev:status >/dev/null 2>&1 || grep -q "^error" "$S/dev.log"; do sleep 5; done` (the log's `Running` line carries color codes, so a plain grep for it can miss).
- Per-worktree identity `ai.l0ng.openidea.dev.w<hash>` with its own data dir `~/Library/Application Support/<identifier>/`; the installed OpenIDEA and its settings are untouched.
- Vite hot-reloads frontend edits. Rust edits rebuild and restart the app, closing the windows you set up.
- For a before/after run that swaps a frontend file to `main`'s version (`git show main:<f> > <f>`, `cp`), check that Vite serves the swapped text (`curl -s localhost:<vite port>/<f>`) before you click: the watcher missed such an overwrite and the app kept the old `links.ts`, so a before run showed the fixed behaviour (upstream PR 8715, 2026-12-08).
- For an A/B of a frontend change that queues background requests, reload the webview (`location.reload()` through the bridge) before each arm: the previous arm's queue kept sending requests after the file switch and counted in the next arm's numbers (upstream PR 9004, 2026-12-09).
- The Mac mini is short on disk: build locally only to touch the UI; Rust tests/clippy go through `rust-remote`.
- One real-input session per Mac: before launching, and again before real OS input (osascript/cliclick) or opening new windows, run `pgrep -fl "target/debug/openidea"` and read the listed paths (an agent whose prompt quotes the string matches too). Another worktree's dev app may be running real-input tests or a perf A/B, and focus stealing breaks both: wait for it to exit. Before each osascript/cliclick also check that the frontmost window belongs to your pid. Two agents clicking at once sent clicks into each other's windows (2026-11-09).
- If the `pnpm dev:app` process exits while the app window stays open, Vite is gone and any webview reload shows an empty `#root`: stop that app and launch again.
- The window shows "OpenIDEA 无法启动 / Could not load startup script", or a bridge `import()` fails with "Importing a module script failed", while Vite answers `504 Outdated Optimize Dep` (check a dep URL from a transformed module with `fetch`; seen after a Playwright run, and after `pnpm build` plus a full `pnpm test`, in the same worktree): stop this worktree's app, `rm -rf node_modules/.vite`, launch again.
- `commands.appRestart()` (the updater's restart) ends the whole `pnpm dev:app` session and does not relaunch it. To test reopening, quit from the app menu (confirm Exit), then run `pnpm dev:app` again.

## Doctor

`pnpm -s dev:status`: healthy is JSON with `bridges[0].port` (9223+) whose `app.identifier` equals `identifier`. Exit 1 "No MCP bridge found" = still compiling, crashed (`$S/dev.log`), or not running. `driver_session action=status` shows what Tauri MCP is connected to.

## Native AppKit

- Window frames: `osascript -e 'tell application "System Events" to tell (first process whose unix id is <pid>) to get {position, size} of windows'`. Fullscreen should equal the screen (minus the notch safe area on notched displays).
- Pixels: `screencapture -x <evidence dir>/after-1.png`. Drags: `cliclick dd:x,y dm:x,y du:x,y` in screen points.
- Run against the `pnpm dev:app` process itself (with or without the `.app` runner). A plain `cargo build` binary lacks `devUrl` (blank window). Earlier hand-made wrappers around such a binary needed `codesign --force --sign -` (else POSIX 162) and their own Vite; the runner avoids both because `pnpm dev:app` still starts it.
- AppKit view trees: lldb attach hangs (Developer mode off). Temporarily `eprintln!` `_subtreeDescription` behind an env var; remove before committing.
- AppKit chrome (`hide_tab_bar`, which hides the tab bar's accessory view after each group change, and the fullscreen strip `conceal` and the page-drawn traffic lights in `titlebar.rs`) can only be judged live: AppKit re-applies state on its run loop. Recheck after a resize, a tab switch, a new tab, entering and leaving fullscreen.
- When something looks broken, `git stash` and check the baseline before blaming your change.

## Measuring jank

Measure in the dev app, with the window frontmost (background windows throttle `requestAnimationFrame`), on a fixture as big as the user's case (a clone of this repo, PR `develop` → the fork base, gave 442 files):

- **Frames**: a `requestAnimationFrame` loop that records gaps over 40 ms, then real clicks with cliclick; report the gaps and their sum. Before/after on the same clicks is the evidence.
- **Where the time goes**: time React with a temporary `<Profiler>`, the code under suspicion with `performance.now()`, and `requestAnimationFrame` callbacks by wrapping it; most of a gap that none of them owns is forced layout.
- **Layout cost**: toggle a 1 px `padding` on an element near the area, read `offsetHeight`, take the median of 6–8 runs. Find the expensive subtree by hiding candidates with `display: none` and timing again; save each element's previous inline `display` first, or the restore leaves it hidden and every later number is wrong.
- **Try a fix before editing**: append a `<style>` with the candidate rule, time it, remove it.
- Remove the instrumentation before committing.

Backend time (Rust work behind a command) follows its own rules:

- **Repeated idle CPU spikes**: record a quiet baseline, then isolate focus changes and file events. Correlate each trigger with scan counts, `prewalked`, walk and classification times, and Git status requests. Sample the same build during a spike. A scan log alone cannot attribute process CPU, and a prewalked scan already received its file list.
- **Measure file-heavy Rust on this Mac, not on `rust-remote`'s Linux host.** Linux hides macOS costs: `File::sync_all` is `F_FULLFSYNC` here (3.5 ms per file against 0.03 ms unsynced, 2026-12-04) and `realpath` is about 3× slower, so a 1.5 s Linux run was 286 s of paste in the app.
- **Build the crates under test optimized, the rest as usual**: start `pnpm dev:app` with `CARGO_PROFILE_DEV_PACKAGE_<CRATE>_OPT_LEVEL=3` per crate (`IDE_CLIP`, `IDE_HOST`); unoptimized, the copy picker took 4.7 s against 2.4 s.
- **Interleave the A/B in one sitting**: before, after, then before again (or alternate rounds), with `sysctl -n vm.loadavg` logged per round. A fixture of tens of thousands of new files keeps `fseventsd` near 100% CPU for 5+ minutes, and other sessions' builds moved single runs from 15 s to 43 s. When load drifts, trust CPU-sample shares (`sample <pid>`) over wall time.

For Git Log, Commit and Push layout changes, use two disposable repositories whose long names differ near the end, long branches, and staged and unstaged edits. At default and narrow widths in staging mode, show how to distinguish the target repository and branch before acting. Check repository colours across views and verify the selected repository against the actual staged paths or a local bare remote.

## Evidence

Put proof (anything a PR or a later session reads; it must survive reboots) in the main checkout's `.agent-work/<topic>/evidence/` (add `.agent-work/` to `.git/info/exclude` if missing; the main checkout is `$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")`), not under `/tmp`. Name it `before.png`, `after.png`, `after-N.png` for multi-step flows, same state and window size; report absolute paths for the PR's **How it was verified**, and never commit screenshots to the branch. The baseline for `before.png` is `fork/develop` or the change stashed, not fork `main` (the last release):

- Before/after screenshots plus the numbers that matter (computed colors, frames, text) as `.json`/`.txt`. Save a Tauri MCP screenshot with `filePath` when it must outlive the session.
- Cover every entry the feature map lists for the feature, and light and dark themes for anything colored.
- Check side effects directly: files on disk, the fixture repo's `git` state, settings in the dev data dir.
- PASS/FAIL per case with the screenshot path. A WebKit permission bubble or any dialog a user would also see is a FAIL.
- Evidence comes from the final build: save each case's output (clipboard text, numbers) to a file when you run it, and after a change that rebuilds the feature rerun the cases and retake the screenshots. A report written afterwards had five passes with no saved output and a screenshot from the previous version (#1243).

## Cleanup

1. Restore settings you changed through the same bindings call.
2. Stop the `pnpm dev:app` you started by stopping the background task you launched it in (killing pids left parts of the `tauri dev` tree running; never `pkill openidea`, the installed app has the same name).
3. `rm -rf "$S"/repo* "$S"/tabs` (throwaway fixtures).
4. Build output (`./target`, cargo caches): follow the machine rules.
5. When the worktree goes away, also delete its dev data dir `~/Library/Application Support/<identifier>/` (the identifier `pnpm dev:status` reports): they pile up one per worktree (44 on this Mac on 2026-11-12, up to 644 MB).

## Feature map

`features/README.md` indexes the fork's user-facing features and how to prove each. Update an entry when a run teaches you something new.

Upstream flows worth a smoke pass after a broad change: ⌘⇧O Goto File · ⌘⇧F Find in Files (preview scroll + highlight) · ⌘⇧A Find Action · editor edit/undo/autosave · Terminal (Unicode, venv) · Commit view at the default narrow width · Problems · Run → Stop · Project view New / Delete (nested `a/b.txt` names) · ⌘, Settings search (+ Keymap filter) · Git Log on a repo without commits.
