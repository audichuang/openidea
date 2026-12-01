#!/usr/bin/env bash
# Cargo starts openidea_lib when ide_host emits metadata. On the 7 GiB hosted Mac,
# let the first library finish codegen before the second starts.
previous=""
for argument in "$@"; do
  if [[ "$previous" == --crate-name ]]; then
    case "$argument" in
      ide_host | openidea_lib)
        exec /usr/bin/lockf -k "$RUNNER_TEMP/fork-release-rustc.lock" "$@"
        ;;
    esac
    break
  fi
  previous=$argument
done
exec "$@"
