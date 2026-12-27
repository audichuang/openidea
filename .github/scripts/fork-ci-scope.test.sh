#!/bin/bash
# Cases for fork-ci-scope.sh: a path and the rust/web jobs it must turn on, then what needs the macOS job.
set -euo pipefail
script="$(cd "$(dirname "$0")" && pwd)/fork-ci-scope.sh"
failed=0
# Without the two commits macos equals rust.
check() {
  local got want="$2 macos=false"
  case "$2" in rust=true*) want="$2 macos=true" ;; esac
  got=$(printf '%s\n' "$1" | bash "$script" | paste -sd' ' -)
  [ "$got" = "$want" ] || { echo "FAIL $1: got '$got', want '$want'"; failed=1; }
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
[ "$got" = "rust=true web=true macos=true" ] || { echo "FAIL mixed: got '$got'"; failed=1; }

# macOS: every case is a change between two commits of a small repo.
workflow="$(cd "$(dirname "$0")/../workflows" && pwd)/fork-ci.yml"
repo=$(mktemp -d)
trap 'rm -rf "${repo:?}"' EXIT
cd "$repo"
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.com GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.com
put() { mkdir -p "$(dirname "$1")"; printf '%b' "$2" > "$1"; }
commit() { git add -A && git commit -q --allow-empty -m "$1"; }
git init -q
mkdir -p .github/workflows && cp "$workflow" .github/workflows/fork-ci.yml
# Modules a parent brings in: their own files say nothing about macOS.
put crates/a/src/lib.rs '#[cfg(target_os = "macos")]\n// why\n#[allow(dead_code)]\npub(crate) mod native;\n#[cfg(all(unix, not(target_os = "linux")))]\nmod bsd;\n#[cfg(windows)]\nmod win;\n#[cfg(unix)]\nmod posix;\nmod plain;\n'
put crates/a/src/tunnel.rs '#[cfg(target_vendor = "apple")]\n#[path = "tunnel/mac_impl.rs"]\nmod imp;\n#[cfg(target_os = "macos")]\nmod inner;\n'
put crates/a/src/whole.rs '#![cfg(target_os = "macos")]\nmod part;\n'
commit root
git tag root
# verdict <want> <label>: the change from the tag "before" to HEAD.
verdict() {
  local got
  got=$(git diff --name-only before HEAD | bash "$script" before HEAD 2>"$repo/.git/log" | grep '^macos=')
  if [ "$got" != "macos=$1" ] || grep -q 'check failed' "$repo/.git/log"; then
    echo "FAIL macOS, $2: got '$got', want '$1'; $(cat "$repo/.git/log")"; failed=1
  fi
}
# mac <want> <path> <content before> <content after>; "-" is no file.
mac() {
  git checkout -q --detach root
  [ "$3" = - ] || put "$2" "$3"
  commit before && git tag -f before >/dev/null
  if [ "$4" = - ]; then rm "$2"; else put "$2" "$4"; fi
  commit after
  verdict "$1" "$2: $3 -> $4"
}
f=crates/a/src/plain.rs
# ordinary Rust, and what Linux or Windows builds too
mac false "$f" 'fn a() {}\n' 'fn b() {}\n'
mac false "$f" - '#[cfg(unix)]\nfn a() {}\n#[cfg(not(windows))]\nfn b() {}\n#[cfg(target_os = "windows")]\nfn c() {}\n'
mac false "$f" - '// On macOS /var is a symlink.\nfn a() {}\n'
mac false crates/a/src/win.rs 'a' 'b'
mac false crates/a/src/posix.rs 'a' 'b'
# conditional compilation, in each spelling
mac true "$f" - '#[cfg(target_os = "macos")]\nfn a() {}\n'
mac true "$f" - 'fn a() -> bool { cfg!(target_os="macos") }\n'
mac true "$f" - '#[cfg(any(\n    windows,\n    target_os = "macos",\n))]\nfn a() {}\n'
mac true "$f" - '#[cfg_attr(target_os = "macos", ignore)]\nfn a() {}\n'
mac true "$f" - '#[cfg(target_vendor = "apple")]\nfn a() {}\n'
mac true "$f" - '#[cfg(not(any(target_os = "linux", windows)))]\nfn a() {}\n'
mac true "$f" - '#[cfg(all(unix, not(target_os = "linux")))]\nfn a() {}\n'
mac true "$f" - '#[cfg(target_arch = "aarch64")]\nfn a() {}\n'
mac true "$f" - 'fn a() { match std::env::consts::OS { _ => {} } }\n'
mac true "$f" - 'fn a() { run("xcrun") }\n'
# a file that has macOS code elsewhere counts whole; so does removing that code
mac true "$f" '#[cfg(target_os = "macos")]\nfn a() {}\nfn b() {}\n' '#[cfg(target_os = "macos")]\nfn a() {}\nfn c() {}\n'
mac true "$f" '#[cfg(target_os = "macos")]\nfn a() {}\n' 'fn a() {}\n'
mac true "$f" '#[cfg(target_os = "macos")]\nfn a() {}\n' -
mac false "$f" 'fn a() {}\n' -
# modules behind a parent's cfg, at any depth, new and deleted
mac true crates/a/src/native.rs 'a' 'b'
mac true crates/a/src/native/deep/x.rs - 'a'
mac true crates/a/src/bsd/mod.rs 'a' -
mac true crates/a/src/tunnel/mac_impl.rs 'a' 'b'
mac true crates/a/src/tunnel/inner.rs 'a' 'b'
mac true crates/a/src/whole/part.rs 'a' 'b'
# manifests, lockfile, build scripts, toolchain and Cargo config
mac true crates/a/Cargo.toml - "[target.'cfg(target_os = \"macos\")'.dependencies]\nobjc2 = \"1\"\n"
mac false crates/a/Cargo.toml '[dependencies]\na = "1"\n' '[dependencies]\na = "2"\n'
mac true Cargo.lock 'a' 'b'
mac true Cargo.toml 'a' 'b'
mac true crates/a/build.rs 'a' 'b'
mac true rust-toolchain.toml - '[toolchain]\nchannel = "stable"\n'
mac true .cargo/config.toml 'a' 'b'
mac true .config/nextest.toml 'a' 'b'
# resources: by name, by content, and binaries, which say nothing
mac true src-tauri/Info.plist - '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN">\n'
mac true src-tauri/dock-tile/Tile.m '#import <Cocoa/Cocoa.h>\n' -
mac true src-tauri/macos/a.txt - 'a'
mac true src-tauri/icons/icon.icns 'icns\0000a' 'icns\0000b'
mac true src-tauri/icons/icon.icon/Assets/mark.svg '<svg/>' '<svg></svg>'
mac true src-tauri/icons/icon.icon/Assets/mark.svg '<svg/>' -
mac false crates/a/tests/fixtures/a.json '{}' '[]'
# frontend, docs and what only Linux jobs read never need it
mac false deny.toml 'a' 'b'
mac false src/bindings.ts 'a' 'b // macOS'
mac false src/platform/keymaps/intellij-macos.ts 'a' 'b'
mac false docs/macos.md 'a' 'b'
# CI: what the macOS leg runs, and the rest of the workflow
mac true .github/actions/target-cache/artifacts.mjs 'a' 'b'
mac true .github/scripts/nextest-flaky.mjs 'a' 'b'
mac false .github/scripts/fork-ci-evidence.sh 'a' 'b'
# edit <want> <sed script>: an edit to fork-ci.yml
edit() {
  git checkout -q --detach root && git tag -f before >/dev/null
  sed "$2" "$workflow" > .github/workflows/fork-ci.yml
  ! git diff --quiet || { echo "FAIL workflow edit '$2' matched nothing"; failed=1; }
  commit after
  verdict "$1" "workflow $2"
}
edit true 's/name: Clippy (macOS)/name: Clippy (mac)/'
edit true 's/CARGO_INCREMENTAL: 0/CARGO_INCREMENTAL: 1/'
edit true 's/"group": "macos"/"group": "mac"/'
edit false 's/name: Fork CI release gate/name: Gate/'
# a rename counts on both sides
git checkout -q --detach root
put crates/a/src/native.rs 'fn same() {}\nfn text() {}\n' && commit before && git tag -f before >/dev/null
git mv crates/a/src/native.rs crates/a/src/plain.rs && commit after
verdict true "renamed out of a macOS module"
git tag -f before >/dev/null && git mv crates/a/src/plain.rs crates/a/src/native.rs && commit after
verdict true "renamed into a macOS module"
# a name git quotes in its listing
git checkout -q --detach root && git tag -f before >/dev/null
put 'crates/a/src/名 字.rs' '#[cfg(target_os = "macos")]\n' && commit after
verdict true "a quoted name"
# one macOS file among ordinary ones is enough
git checkout -q --detach root && git tag -f before >/dev/null
put crates/a/src/plain.rs a && put crates/a/src/native.rs a && put src/a.ts a && commit after
verdict true mixed
# a check that fails runs the job
got=$(echo crates/a/src/plain.rs | bash "$script" before no-such-commit 2>/dev/null | grep '^macos=')
[ "$got" = "macos=true" ] || { echo "FAIL unreadable commit: got '$got'"; failed=1; }
# so does a git grep killed by a signal, which prints nothing
git checkout -q --detach root && git tag -f before >/dev/null
put crates/a/src/native.rs a && commit after
# shellcheck disable=SC2016 # the stub expands these itself
mkdir .git/stub && printf '#!/bin/bash\n[ "$1" != grep ] || kill -9 $$\nexec "%s" "$@"\n' "$(command -v git)" > .git/stub/git && chmod +x .git/stub/git
got=$(echo crates/a/src/native.rs | PATH="$repo/.git/stub:$PATH" bash "$script" before HEAD 2>/dev/null | grep '^macos=')
[ "$got" = "macos=true" ] || { echo "FAIL killed git grep: got '$got'"; failed=1; }
[ "$failed" = 0 ] && echo "fork-ci-scope: all cases pass"
exit "$failed"
