#!/bin/bash
# Cargo runner for `pnpm dev:app`: starts the dev binary from inside a minimal .app bundle, because lcu and
# Codex Computer Use only attach to bundled apps (getApp on the bare binary answers "Invalid app").
# Usage (macOS): see "Computer Use on the dev app" in ../SKILL.md.
set -euo pipefail
bin=$1
shift
# Only the app binary is wrapped; anything else cargo runs with this runner starts as usual.
[[ "$(basename "$bin")" == openidea && "$(uname)" == Darwin ]] || exec "$bin" "$@"
case "$bin" in /*) ;; *) bin="$PWD/$bin" ;; esac
# The worktree being run, not the one holding this script: an upstream-based worktree has no copy of it.
root=$(git rev-parse --show-toplevel)
id=$(cd "$root" && node -e 'import("./scripts/dev-session.ts").then(m => console.log(m.worktreeId(m.worktreeRoot)))')
# Next to the binary, so `pgrep -f "^<worktree>/target/debug/openidea"` still finds the process.
app="$bin.app"
mkdir -p "$app/Contents/MacOS"
/usr/libexec/PlistBuddy -c "Clear dict" \
  -c "Add :CFBundleIdentifier string $id" \
  -c "Add :CFBundleExecutable string openidea" \
  -c "Add :CFBundleName string OpenIDEA Dev $(basename "$root")" \
  -c "Add :CFBundlePackageType string APPL" \
  -c "Add :NSHighResolutionCapable bool true" \
  "$app/Contents/Info.plist" >/dev/null 2>&1 || true
cp -c "$bin" "$app/Contents/MacOS/openidea" 2>/dev/null || cp "$bin" "$app/Contents/MacOS/openidea"
exec "$app/Contents/MacOS/openidea" "$@"
