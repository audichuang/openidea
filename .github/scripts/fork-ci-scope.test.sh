#!/bin/bash
# Cases for fork-ci-scope.sh: a path and the rust/web jobs it must turn on.
set -euo pipefail
script="$(cd "$(dirname "$0")" && pwd)/fork-ci-scope.sh"
failed=0
check() {
  local got
  got=$(printf '%s\n' "$1" | bash "$script" | paste -sd' ' -)
  [ "$got" = "$2" ] || { echo "FAIL $1: got '$got', want '$2'"; failed=1; }
}
check docs/en/guide/vcs.mdx "rust=false web=false"
check scripts/fork/regroup-map.toml "rust=false web=false"
check .agents/skills/fork-verify/evals/must_keep.json "rust=false web=false"
check crates/ide-vcs/src/lib.rs "rust=true web=false"
check src/features/vcs/CommitView.tsx "rust=false web=true"
check src/bindings.ts "rust=true web=true"
check crates/ide-host/Cargo.toml "rust=true web=true"
check crates/ide-host/src/bin/openidea-plugin/theme-template/themes/dark.json "rust=true web=true"
check fixtures/folding/a.ts "rust=true web=true"
# upstream ci.yml read_by_web
check crates/ide-plugin/tests/fixtures/hello/src/lib.rs "rust=true web=true"
check crates/ide-db/src/snowflake/mod.rs "rust=true web=true"
check crates/ide-db/tests/fixtures/snowflake/schema.json "rust=true web=true"
check src-tauri/icons/icon.png "rust=true web=true"
check src-tauri/capabilities/default.json "rust=true web=true"
check src-tauri/tauri.conf.json "rust=true web=true"
# neighbours of those paths stay Rust-only
check crates/ide-db/src/lib.rs "rust=true web=false"
check src-tauri/tauri.windows.conf.json "rust=true web=false"
check src-tauri/src/lib.rs "rust=true web=false"
# several paths add up
got=$(printf '%s\n' docs/a.md crates/ide-vcs/src/lib.rs src/main.tsx | bash "$script" | paste -sd' ' -)
[ "$got" = "rust=true web=true" ] || { echo "FAIL mixed: got '$got'"; failed=1; }
[ "$failed" = 0 ] && echo "fork-ci-scope: all cases pass"
exit "$failed"
