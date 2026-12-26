#!/bin/bash
# SessionStart (compact): tell the agent how often this session was compacted. Workers are told to stop
# and report at the 4th compaction but lost count (2026-12-21..25: 9 reported late, 4 never did).
set -euo pipefail
transcript=$(jq -r '.transcript_path // empty')
[ -f "$transcript" ] || exit 0
# The boundary of the compaction that fired this hook is not in the transcript yet.
n=$(($(grep -c '"subtype":"compact_boundary"' "$transcript" || true) + 1))
[ "$n" -ge 4 ] || exit 0
echo "This session has been compacted $n times. If your task spec sets a stop at a number of compactions and you have reached it, stop now and report where you are stuck; otherwise ignore this."
