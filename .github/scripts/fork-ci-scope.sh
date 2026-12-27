#!/bin/bash
# Fork CI scope: reads changed paths on stdin, prints rust=<bool>, web=<bool> and macos=<bool>.
# Usage: fork-ci-scope.sh [<base> <head>]. macos says whether the Rust change needs the macOS job; that takes the
# two commits (fork-ci-macos.py reads the files), and without them, or when it fails, macos equals rust.
# Mirrors upstream ci.yml's path lists (web, backend, read_by_web); fork-ci-scope.test.sh checks it.
# rust_paths classifies in a subshell, with its own rust.
# shellcheck disable=SC2030,SC2031
set -euo pipefail
rust=false web=false
classify() {
  case "$1" in
    # Never reaches the app or a test: agent docs, fork rules, the auto-rebase skill.
    # The release workflow only runs on a fork tag; CI cannot exercise it.
    *.md|docs/*|LICENSE|NOTICE|.agents/*|.claude/*|scripts/fork/*|.github/workflows/fork-release.yml|.github/actions/fork-release-setup/*) ;;
    # The crate manifests are read by a frontend test too (scripts/smoke-paths.test.ts, upstream's ci.yml).
    Cargo.toml|crates/*/Cargo.toml) rust=true; web=true ;;
    # Backend files frontend tests and e2e fixtures load (upstream's ci.yml read_by_web).
    crates/ide-host/src/bin/openidea-plugin/theme-template/*|crates/ide-plugin/tests/fixtures/*) rust=true; web=true ;;
    crates/ide-db/src/snowflake/*|crates/ide-db/tests/fixtures/snowflake/*) rust=true; web=true ;;
    src-tauri/icons/*|src-tauri/capabilities/*|src-tauri/tauri.conf.json) rust=true; web=true ;;
    crates/*|src-tauri/*|Cargo.lock|deny.toml|rustfmt.toml|wit/*) rust=true ;;
    # src/bindings.ts is generated from Rust: a change there needs the bindings check too.
    src/bindings.ts) rust=true; web=true ;;
    src/*|e2e/*|public/*|perf/*|index.html|vite.config.ts|playwright.config.ts|knip.ts|tsconfig*.json) web=true ;;
    *) rust=true; web=true ;;
  esac
}
# The Rust-side paths between two commits, NUL-separated. --no-renames: a moved file counts on both sides.
rust_paths() {
  git diff -z --no-renames --name-only "$1" "$2" | while IFS= read -r -d '' f; do
    rust=false
    classify "$f"
    # Only Linux jobs read these three: the bindings comparison, cargo deny and cargo fmt.
    case "$f" in src/bindings.ts|deny.toml|rustfmt.toml) continue ;; esac
    if [ "$rust" = true ]; then printf '%s\0' "$f"; fi
  done
}
while IFS= read -r f; do classify "$f"; done
macos=$rust
if [ "$rust" = true ] && [ $# = 2 ]; then
  macos=$(base=$(git merge-base "$1" "$2") && rust_paths "$base" "$2" | python3 "$(dirname "$0")/fork-ci-macos.py" "$base" "$2") ||
    { echo "macOS: the check failed, so its job runs" >&2; macos=true; }
fi
echo "rust=$rust"
echo "web=$web"
echo "macos=$macos"
