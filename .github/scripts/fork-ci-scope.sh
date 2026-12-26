#!/bin/bash
# Fork CI scope: reads changed paths on stdin, prints rust=<bool> and web=<bool>.
# Mirrors upstream ci.yml's path lists (web, backend, read_by_web); fork-ci-scope.test.sh checks it.
set -euo pipefail
rust=false web=false
while IFS= read -r f; do
  case "$f" in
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
done
echo "rust=$rust"
echo "web=$web"
