#!/bin/bash
# Scenario test for fork-release-reuse.sh: a fake gh serves the candidate runs as they change over
# time, and fake date/sleep move a clock instead of waiting.
set -euo pipefail
script="$(cd "$(dirname "$0")" && pwd)/fork-release-reuse.sh"
failed=0
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
mkdir -p "$t/bin"
# runs.<n>.json: what the n-th runs listing returns (the highest n at or below the call count);
# artifacts-<id>.txt: that run's artifact names.
cat > "$t/bin/gh" <<'EOS'
#!/bin/bash
case "$*" in
  *workflows/fork-release.yml/runs*)
    n=$(( $(cat "$FAKE/calls") + 1 )); echo "$n" > "$FAKE/calls"
    [ ! -e "$FAKE/fail.$n" ] || { echo "gh: Server Error (HTTP 500)" >&2; exit 1; }
    while [ "$n" -gt 0 ] && [ ! -e "$FAKE/runs.$n.json" ]; do n=$((n - 1)); done
    cat "$FAKE/runs.$n.json" ;;
  *actions/runs/*/artifacts*)
    id=$(sed -E 's|.*runs/([0-9]+)/artifacts.*|\1|' <<< "$*")
    cat "$FAKE/artifacts-$id.txt" 2>/dev/null || true ;;
  *) echo "unexpected gh $*" >&2; exit 1 ;;
esac
EOS
cat > "$t/bin/date" <<'EOS'
#!/bin/bash
cat "$FAKE/clock"
EOS
cat > "$t/bin/sleep" <<'EOS'
#!/bin/bash
echo $(( $(cat "$FAKE/clock") + $1 )) > "$FAKE/clock"
echo $(( $(cat "$FAKE/sleeps") + 1 )) > "$FAKE/sleeps"
EOS
chmod +x "$t/bin/"*

T0=1796256000 # 2026-12-03T00:00:00Z
reset() {
  rm -f "$t"/runs.* "$t"/artifacts-* "$t"/fail.* "$t/out"
  echo 0 > "$t/calls"; echo 0 > "$t/sleeps"; echo "$T0" > "$t/clock"; touch "$t/out"
}
# state <n> "<id> <branch> <status> <conclusion> <minutes before T0> [attempt]"...: the n-th listing onwards.
state() {
  local n=$1; shift
  printf '%s\n' "$@" | jq -R 'select(length > 0) | split(" ") | {id: (.[0] | tonumber), head_branch: .[1], status: .[2],
      conclusion: (if .[3] == "-" then null else .[3] end), run_attempt: ((.[5] // "1") | tonumber),
      created_at: ('"$T0"' - (.[4] | tonumber) * 60 | todateiso8601)}' |
    jq -s '{workflow_runs: .}' > "$t/runs.$n.json"
}
builds() { printf 'candidate-1.0.0-fork.1-%s\n' aarch64-apple-darwin x86_64-pc-windows-msvc > "$t/artifacts-$1.txt"; }
# check <label> <want run id, or "" for build> [max sleeps]
check() {
  local label=$1 want=$2 max=${3:-} out rc=0 got sleeps
  out=$(FAKE=$t PATH="$t/bin:$PATH" GITHUB_REPOSITORY=o/r GITHUB_SHA=abc GITHUB_RUN_ID=99 \
    GITHUB_OUTPUT="$t/out" MODE=release VERSION=1.0.0-fork.1 bash "$script" 2>&1) || rc=$?
  got=$(sed -n 's/^run=//p' "$t/out")
  sleeps=$(cat "$t/sleeps")
  if [ "$rc" != 0 ] || [ "$got" != "$want" ] || { [ -n "$max" ] && [ "$sleeps" -gt "$max" ]; }; then
    echo "FAIL $label: exit $rc, run '$got' (want '$want'), $sleeps sleeps (max ${max:-any})"
    sed 's/^/    /' <<< "$out"; failed=1
  else
    echo "ok   $label ($sleeps sleeps)"
  fi
}

reset; state 1 "99 v1.0.0-fork.1 in_progress - 0"
check "no candidate builds at once" "" 0

reset; state 1 "5 develop in_progress - 100"; state 4 "5 develop completed success 100"; builds 5
check "building candidate that succeeds is used" 5 3

reset; state 1 "5 develop in_progress - 100"; state 3 "5 develop completed failure 100"; builds 5
check "failed candidate builds" "" 2

reset; state 1 "5 develop completed cancelled 10"
check "cancelled candidate builds" "" 0

reset; state 1 "5 develop completed success 10"; printf 'candidate-1.0.0-fork.1-aarch64-apple-darwin\n' > "$t/artifacts-5.txt"
check "success missing the Windows build builds" "" 0

reset; state 1 "5 develop completed success 10"; printf 'candidate-1.0.0-fork.0-%s\n' aarch64-apple-darwin x86_64-pc-windows-msvc > "$t/artifacts-5.txt"
check "success with another version builds" "" 0

# fork.7: the candidate was still building past the old 90-round cap and succeeded 23 minutes later.
reset; state 1 "5 develop in_progress - 92"; state 25 "5 develop completed success 92"; builds 5
check "candidate past 90 minutes is still awaited" 5 24

# A 300-minute cold build can start after a plan and a queue behind another candidate.
reset; state 1 "5 develop in_progress - 327"; state 4 "5 develop completed success 327"; builds 5
check "queued then built for the full 300 minutes" 5 3

reset; state 1 "5 develop queued - 320"
check "candidate stuck past the age limit builds" "" 10

# #617: the newest candidate was cancelled while an older rebase candidate was nearly done.
reset; state 1 "4 rebase/v1 in_progress - 60" "5 develop in_progress - 30"
state 3 "4 rebase/v1 in_progress - 60" "5 develop completed cancelled 30"
state 6 "4 rebase/v1 completed success 60" "5 develop completed cancelled 30"; builds 4
check "older candidate still running after the newest is cancelled" 4 5

reset; state 1 "4 develop completed success 60" "5 develop completed success 30"; builds 4; builds 5
check "oldest success wins" 4 0

reset; state 1 "4 develop in_progress - 60" "5 develop completed success 30"; builds 5
check "a finished success is not held for an older running one" 5 0

# The age limit ran out at the listing, but the candidate succeeded before the final check.
reset; state 1 "5 develop in_progress - 330"; state 2 "5 develop completed success 330"; builds 5
check "final recheck catches a just-finished success" 5 0

reset; state 1 "5 develop in_progress - 10"; touch "$t/fail.2" "$t/fail.3"; state 4 "5 develop completed success 10"; builds 5
check "listing errors are retried" 5 3

# Codex round 1: new candidates keep appearing; the whole wait still ends at 330 minutes.
reset; state 1 "5 develop queued - 0"; state 61 "6 develop queued - -60"; state 121 "7 develop queued - -120"
check "candidates that keep appearing do not extend the wait" "" 330

reset; state 1 ""; state 2 "5 develop completed success 10"; builds 5
check "final recheck catches a candidate the first listing missed" 5 0

# Codex round 2: the recheck after an empty listing shows a running candidate; keep waiting for it.
reset; state 1 ""; state 2 "5 develop in_progress - 10"; state 3 "5 develop completed success 10"; builds 5
check "a running candidate the first listing missed is awaited" 5 1

# Codex round 3: the decision is the second empty listing; a later listing must not overrule it
# with a success-only check (a candidate appearing after it is not seen at all).
reset; state 1 ""; state 3 "5 develop in_progress - 1"; state 4 "5 develop completed success 1"; builds 5
check "two empty listings build without a third" "" 0
[ "$(cat "$t/calls")" = 2 ] || { echo "FAIL two empty listings: $(cat "$t/calls") listings"; failed=1; }

reset; state 1 "5 develop in_progress - 0"; state 331 "5 develop completed success 0"; builds 5
check "a success right at the deadline is still used" 5 330

reset; state 1 "5 develop in_progress - 10"; for n in $(seq 2 260); do touch "$t/fail.$n"; done
check "a runs list that stays unreadable builds after five tries" "" 5

reset; state 1 "5 develop completed success 10 2"; builds 5
check "a rerun candidate (attempt 2) is not used" "" 0

reset; state 1 "5 feature/x completed success 10"; builds 5
check "release ignores other branches" "" 0

exit "$failed"
