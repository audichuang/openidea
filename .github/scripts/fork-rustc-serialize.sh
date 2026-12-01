#!/usr/bin/env bash
# RUSTC_WRAPPER for the macOS release build: the two largest crates (codegen-units = 1) never compile
# at the same time. Cargo's pipelining starts openidea_lib as soon as ide_host's metadata exists, so
# both ran their single-threaded LLVM codegen side by side on the 3-core / 7 GB runner.
rustc=$1
shift
crate="" lib=""
prev=""
for a in "$@"; do
  case "$prev" in
    --crate-name) crate=$a ;;
    --crate-type) case "$a" in lib | rlib) lib=1 ;; esac ;;
  esac
  prev=$a
done
case "$crate" in openidea_lib | ide_host) [ -n "$lib" ] || exec "$rustc" "$@" ;; *) exec "$rustc" "$@" ;; esac

lock="${RUNNER_TEMP:-/tmp}/fork-rustc-heavy.lock"
until mkdir "$lock" 2> /dev/null; do sleep 5; done
trap 'rmdir "$lock"' EXIT
echo "fork-rustc-serialize: $crate start $(date -u +%H:%M:%S)" >> "${RUNNER_TEMP:-/tmp}/fork-rustc-serialize.log"
"$rustc" "$@"
rc=$?
echo "fork-rustc-serialize: $crate end $(date -u +%H:%M:%S) rc=$rc" >> "${RUNNER_TEMP:-/tmp}/fork-rustc-serialize.log"
exit $rc
