# Editor typing latency (real keys, WebKit)

What a performance change to per-keystroke editor work (semantic highlighting, parse-tree passes, decorations) must show in the dev app: typing latency with real keystrokes in WKWebView, against the base in the same session. `pnpm perf` covers Chromium only. Used for l0ng-ai/openidea#8899 (Java semantic colours).

## Fixture and setup

- Large source files in a scratch git repo, e.g. guava's `LocalCache.java` (5k lines) and a class repeated to about 25k lines. Open with the `openProjectInWindow` recipe (`../SKILL.md`). Opening a second file of an open project from `main` may load the project into `main` instead; open further files from the project window with `(await import("/src/workbench/contributions.ts")).editorService().openFile(path)`.
- Bring the window forward through the bridge (`window.__TAURI__.window.getCurrentWindow().setFocus()`, needs `pnpm dev:app`), then `scripts/editor-typing/measure.sh <port> <window> <pid> "<AppKit title>" <label>`. It puts the caret near the end of the largest editor, types 40 real `x` keys 80 ms apart behind the input guard, records keydown → first timer after the next frame and rAF gaps, and removes the typed line.
- Same-session base: write the base versions over the changed files with `git show <base>:<file> > <file>` (`git checkout <base> -- <file>` also stages them), then `fetch("/<file>?t=" + Date.now())` from the window to confirm Vite serves the swapped text before `location.reload()`. Reload every open window: each runs its own module graph. Restore with `git checkout HEAD -- <files>` and check `git status`.

## Reading the numbers

- The measurement includes the wait for the next frame, so a key that does nothing heavy reads about one frame (p50 10–18 ms); compare p95, max and frame gaps over 20 ms, alternating base and branch runs.
- A reloaded project window comes back on the project's last active file, which may be the other fixture: check the line count the script prints before trusting a run, and reopen the target file.
- Judge "not worse than base" against base's spread against itself: on the Mac mini, four base-only `pnpm perf` runs of `typingLarge` gave 0–7.8% missed frames and 57–61 ms to open (2026-12-08).
