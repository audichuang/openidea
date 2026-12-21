#!/bin/bash
# Scenario test for fork-ci-evidence.sh: a fake gh serves canned runs and jobs, one case per situation.
set -euo pipefail
script="$(cd "$(dirname "$0")" && pwd)/fork-ci-evidence.sh"
failed=0
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
mkdir -p "$t/bin"
cat > "$t/bin/gh" <<'EOS'
#!/bin/bash
# runs.json: {"workflow_runs": [...]}; jobs-<run>-<attempt>.json: {"jobs": [...]}; tags.txt: tag names.
# flaky: how many more calls answer HTTP 502 before the fake recovers.
if [ -s "$FAKE/flaky" ]; then
  n=$(cat "$FAKE/flaky")
  if [ "$n" -gt 0 ]; then echo $((n - 1)) > "$FAKE/flaky"; echo "gh: Server Error (HTTP 502)" >&2; exit 1; fi
fi
case "$*" in
  *git/ref/tags/*)
    all="$*"; tag=${all##*/git/ref/tags/}
    if [ "$tag" = boom ]; then echo "gh: Server Error (HTTP 500)" >&2; exit 1; fi
    grep -qx "$tag" "$FAKE/tags.txt" || { echo "gh: Not Found (HTTP 404)" >&2; exit 1; } ;;
  *attempts/*/jobs*) cat "$FAKE/jobs-$(sed -E 's|.*runs/([0-9]+)/attempts/([0-9]+)/jobs.*|\1-\2|' <<< "$*").json" ;;
  *workflows/fork-ci.yml/runs*) cat "$FAKE/runs.json" ;;
  *) echo "unexpected gh $*" >&2; exit 1 ;;
esac
EOS
chmod +x "$t/bin/gh"

reset() { rm -f "$t"/*.json "$t/tags.txt" "$t/flaky"; touch "$t/tags.txt"; echo '{"workflow_runs":[]}' > "$t/runs.json"; }
# run <id> <event> <branch> <status> <conclusion> <attempt> [created_at]
run() {
  jq --argjson i "$1" --arg e "$2" --arg b "$3" --arg s "$4" --arg c "$5" --argjson a "$6" --arg ca "${7:-}" \
    '.workflow_runs += [{id: $i, event: $e, head_branch: $b, status: $s, conclusion: (if $c == "" then null else $c end), run_attempt: $a}
      + (if $ca == "" then {} else {created_at: $ca} end)]' \
    "$t/runs.json" > "$t/r.tmp" && mv "$t/r.tmp" "$t/runs.json"
}
# jobs <id> <attempt> "name=conclusion"...; JOB_DONE sets every job's completed_at; MAC_CLIPPY is the
# conclusion of the macOS job's clippy step (success unless set; empty for still running).
jobs() {
  local id=$1 attempt=$2; shift 2
  printf '%s\n' "$@" | jq -R --arg d "${JOB_DONE:-}" --arg mc "${MAC_CLIPPY-success}" 'split("=") | {name: .[0], conclusion: (if .[1] == "" then null else .[1] end)} + (if $d == "" then {} else {completed_at: $d} end)
      + (if (.[0] | test("^Rust tests \\(macos[^ )]*( 1/[0-9]+)?\\)$")) then {steps: [{name: "Clippy (macOS)", conclusion: (if $mc == "" then null else $mc end)} + (if $d == "" then {} else {completed_at: $d} end)]} else {} end)' |
    jq -s '{jobs: .}' > "$t/jobs-$id-$attempt.json"
}
# Job set of a full run (run 46371355566, attempt 2, updated to five E2E shards).
GREEN=("Rust tests (ubuntu-22.04)=success" "Rust tests (windows-latest 1/3)=success" "Rust tests (windows-latest 2/3)=success" "Rust tests (windows-latest 3/3)=success" "Rust tests (macos-latest)=success" "E2E (1/5)=success" "E2E (2/5)=success" "E2E (3/5)=success" "E2E (4/5)=success" "E2E (5/5)=success" "Remote server (linux musl)=success" "Upstream ci.yml unchanged=success" "Cargo deny=success" "Frontend static checks=success" "Frontend tests (1/3)=success" "Frontend tests (2/3)=success" "Frontend tests (3/3)=success" "Clippy (windows-latest)=success" "Clippy (ubuntu-22.04)=success" "Plugins (SDK, fixtures)=success" "Scope=success" "Auto-rebase precheck scenarios=success" "Text catalog=skipped" "Alert on red develop=skipped" "Fork CI release gate=success" "Fork CI passed=success")
# green_but <name=conclusion>: GB = the full set with one job replaced.
green_but() { local j; GB=(); for j in "${GREEN[@]}"; do [ "${j%%=*}" = "${1%%=*}" ] || GB+=("$j"); done; GB+=("$1"); }
# check <label> <want exit> [script args...]
check() {
  local label=$1 want=$2; shift 2
  local out rc=0
  out=$(FAKE=$t PATH="$t/bin:$PATH" GITHUB_REPOSITORY=o/r FORK_CI_API_RETRY_SLEEP=0 bash "$script" abc "$@" 2>&1) || rc=$?
  if [ "$rc" != "$want" ]; then
    echo "FAIL $label: exit $rc (want $want)"; sed 's/^/    /' <<< "$out"; failed=1
  else
    echo "ok   $label"
  fi
}

reset; run 1 push rebase/v1 completed success 1; jobs 1 1 "${GREEN[@]}"
check "full green rebase push run" 0

reset; run 1 push rebase/v1 completed success 1; jobs 1 1 "${GREEN[@]}"; echo 3 > "$t/flaky"
check "green run behind three HTTP 502 answers" 0

reset; run 1 push develop completed success 1
jobs 1 1 "Scope=success" "Clippy (ubuntu-latest)=skipped" "Rust tests (windows-latest 1/3)=skipped" "Fork CI passed=success"
check "develop push with skipped jobs only" 1

reset; run 1 push rebase/v1 completed cancelled 1
jobs 1 1 "Scope=success" "Clippy (ubuntu-latest)=failure" "Rust tests (windows-latest 1/3)=cancelled" "Fork CI passed=cancelled"
check "cancelled run holding a failed job" 1

reset; run 1 push rebase/v1 completed success 1; jobs 1 1 "${GREEN[@]}"
run 2 push develop in_progress "" 2; jobs 2 2 "Scope=success" "Clippy (ubuntu-latest)=failure" "Rust tests (windows-latest 1/3)="
check "failed run rerun in progress (attempt 2)" 1

reset; run 1 push rebase/v1 completed success 1; jobs 1 1 "${GREEN[@]}"
run 2 push develop completed cancelled 2; jobs 2 2 "Scope=success" "Clippy (ubuntu-latest)=success" "Rust tests (windows-latest 1/3)=cancelled" "Fork CI passed=cancelled"
check "failed run rerun and cancelled (attempt 2)" 1
reset; run 1 push rebase/v1 completed success 2; jobs 1 2 "${GREEN[@]}"
check "rerun completed success is evidence" 0

# v0.1.58 (#862): the develop push of a commit the rebase run had passed went red on flakes (macOS ones then;
# a required job here, since the macOS tests no longer count, #932).
reset; run 1 push rebase/v1 completed success 1 2026-12-07T05:10:00Z; JOB_DONE=2026-12-07T07:27:00Z jobs 1 1 "${GREEN[@]}"
green_but "Rust tests (windows-latest 1/3)=failure"
run 2 push develop completed failure 3 2026-12-07T07:56:00Z; jobs 2 3 "${GB[@]}"
check "red develop run created after the evidence run completed" 0
reset; run 1 push rebase/v1 completed success 1 2026-12-07T05:10:00Z; JOB_DONE=2026-12-07T07:27:00Z jobs 1 1 "${GREEN[@]}"
green_but "Rust tests (windows-latest 1/3)=failure"
run 2 push develop completed failure 1 2026-12-07T06:00:00Z; jobs 2 1 "${GB[@]}"
check "red run created before the evidence run completed" 1
reset; green_but "Rust tests (windows-latest 1/3)=failure"
run 2 push develop completed failure 1 2026-12-07T07:56:00Z; jobs 2 1 "${GB[@]}"
check "red run with no evidence at all" 1
# The evidence is a rerun (attempt 2) finished at 13:00: a red run created before that still counts.
reset; run 1 push rebase/v1 completed success 2 2026-12-07T05:10:00Z; JOB_DONE=2026-12-07T13:00:00Z jobs 1 2 "${GREEN[@]}"
green_but "Rust tests (windows-latest 1/3)=failure"
run 2 push develop completed failure 1 2026-12-07T07:56:00Z; jobs 2 1 "${GB[@]}"
check "red run created before a rerun evidence attempt finished" 1

reset; run 1 push rebase/v1 completed success 1; jobs 1 1 "${GREEN[@]}"
run 2 push develop in_progress "" 1; jobs 2 1 "Scope=success" "Clippy (ubuntu-latest)=" "Fork CI passed="
check "first attempt still running beside a green rebase run" 0

reset; run 1 workflow_dispatch ci-test/x completed success 1; jobs 1 1 "${GREEN[@]}"
check "workflow_dispatch run without the flag" 1
check "workflow_dispatch run with --allow-dispatch" 0 --allow-dispatch
reset; run 1 workflow_dispatch v1 completed success 1; jobs 1 1 "${GREEN[@]}"; echo v1 > "$t/tags.txt"
check "workflow_dispatch run on a tag, with the flag" 1 --allow-dispatch

reset; run 1 workflow_dispatch develop completed success 1; jobs 1 1 "${GREEN[@]}"
check "workflow_dispatch on develop without the flag" 0
reset; run 1 schedule develop completed success 1; jobs 1 1 "${GREEN[@]}"
check "schedule on develop" 0
reset; run 1 schedule feature/x completed success 1; jobs 1 1 "${GREEN[@]}"
check "schedule on another branch" 1

reset; run 1 push rebase/v1 completed success 1; green_but "Rust tests (windows-latest 2/3)=cancelled"; jobs 1 1 "${GB[@]}"
check "cancelled shard with a green Fork CI passed" 1
reset; run 1 push rebase/v1 completed success 1; green_but "Cargo deny=startup_failure"; jobs 1 1 "${GB[@]}"
check "startup_failure job" 1
reset; run 1 push rebase/v1 completed failure 1; jobs 1 1 "${GREEN[@]}"
check "run concluded failure without a failure job" 1
reset; run 1 push rebase/v1 completed success 1; jobs 1 1 "${GREEN[@]}"
run 2 push develop completed failure 1; jobs 2 1 "Scope=success" "Fork CI passed=success"
check "green run beside a failed-conclusion run without failure jobs" 1
reset; run 1 push develop completed success 1; jobs 1 1 "${GREEN[@]}"
check "full run with Alert on red develop skipped is evidence" 0
reset; run 1 workflow_dispatch boom completed success 1; jobs 1 1 "${GREEN[@]}"
check "tag lookup fails with a non-404 error" 2 --allow-dispatch

# #932: a release waits for the required jobs only; the macOS Rust tests and E2E report after it.
REQ=(); for j in "${GREEN[@]}"; do case "$j" in "Rust tests (macos"* | "E2E ("* | "Fork CI passed="*) REQ+=("${j%%=*}=") ;; *) REQ+=("$j") ;; esac; done
# green_without <name prefix>: GB = the full set without the jobs whose name starts with it.
green_without() { local j; GB=(); for j in "${GREEN[@]}"; do case "$j" in "$1"*) ;; *) GB+=("$j") ;; esac; done; }
reset; run 1 push rebase/v1 in_progress "" 1; jobs 1 1 "${REQ[@]}"
check "required jobs green while macOS tests and E2E still run" 0
reset; run 1 push rebase/v1 in_progress "" 1; MAC_CLIPPY="" jobs 1 1 "${REQ[@]}"
check "macOS clippy step still running" 1
reset; run 1 push rebase/v1 completed failure 1; green_but "Rust tests (macos-latest)=failure"; MAC_CLIPPY=failure jobs 1 1 "${GB[@]}"
check "macOS clippy step failed" 1
reset; run 1 push rebase/v1 completed failure 1; green_but "Rust tests (macos-latest)=failure"; jobs 1 1 "${GB[@]}"
check "macOS tests red after a green clippy step" 0
reset; run 1 push rebase/v1 completed failure 1; green_but "E2E (5/5)=cancelled"; jobs 1 1 "${GB[@]}"
check "E2E shard cancelled at its time limit" 0
reset; run 1 push rebase/v1 in_progress "" 2; jobs 1 2 "${REQ[@]}"
check "rerun of an E2E shard in progress, required jobs green (attempt 2)" 0
reset; run 1 push rebase/v1 in_progress "" 1; jobs 1 1 "Scope=success"
check "run that has only started" 1
reset; run 1 push rebase/v1 in_progress "" 1; green_but "Rust tests (windows-latest 3/3)="; jobs 1 1 "${GB[@]}"
check "Windows shard still running" 1
reset; run 1 push rebase/v1 completed success 1; green_without "Fork CI release gate"; jobs 1 1 "${GB[@]}"
check "run without the release gate job" 1
reset; run 1 push rebase/v1 completed success 1; green_without "Rust tests (windows"; jobs 1 1 "${GB[@]}"
check "no Windows Rust tests job listed" 1
reset; run 1 push develop completed success 1
jobs 1 1 "Scope=success" "Clippy (ubuntu-22.04)=skipped" "Fork CI release gate=success" "Fork CI passed=success"
check "docs-only develop push with a green release gate" 1
reset; run 1 push rebase/v1 completed success 1; jobs 1 1 "${GREEN[@]}"
run 2 push develop completed cancelled 1; green_but "Rust tests (ubuntu-22.04)=cancelled"; jobs 2 1 "${GB[@]}"
check "cancelled run with no failed job beside a green run" 0
reset; run 1 push rebase/v1 completed success 1; green_without "Rust tests (windows-latest 1/3)"; jobs 1 1 "${GB[@]}"
check "one Windows shard not listed" 1
# A rerun of the macOS job resets its clippy step; the first attempt's success stands.
reset; run 1 push rebase/v1 in_progress "" 2; green_but "Rust tests (macos-latest)=failure"; jobs 1 1 "${GB[@]}"
green_but "Rust tests (macos-latest)="; MAC_CLIPPY="" jobs 1 2 "${GB[@]}"
check "macOS job rerun in progress after a green clippy step (attempt 2)" 0
reset; run 1 push rebase/v1 completed cancelled 2; green_but "Rust tests (macos-latest)=failure"; jobs 1 1 "${GB[@]}"
green_but "Rust tests (macos-latest)=cancelled"; MAC_CLIPPY="" jobs 1 2 "${GB[@]}"
check "macOS job rerun got no runner (attempt 2)" 0
reset; run 1 push rebase/v1 completed failure 2; green_but "Rust tests (macos-latest)=failure"; jobs 1 1 "${GB[@]}"
MAC_CLIPPY=failure jobs 1 2 "${GB[@]}"
check "macOS clippy step failed in the rerun (attempt 2)" 1
reset; run 1 push rebase/v1 in_progress "" 2; green_but "Rust tests (macos-latest)=cancelled"; MAC_CLIPPY="" jobs 1 1 "${GB[@]}"
green_but "Rust tests (macos-latest)="; MAC_CLIPPY="" jobs 1 2 "${GB[@]}"
check "macOS clippy step never ran in any attempt" 1
reset; run 1 push rebase/v1 completed cancelled 1; green_but "Rust tests (macos-latest)=cancelled"; MAC_CLIPPY="" jobs 1 1 "${GB[@]}"
check "macOS job got no runner (says did not run)" 1

# Sliced legs : Linux in three slices like Windows, hosted macOS in two with clippy in the first.
SLICED=(); for j in "${GREEN[@]}"; do case "$j" in "Rust tests (ubuntu"* | "Rust tests (macos"* | "E2E ("*) ;; *) SLICED+=("$j") ;; esac; done
SLICED+=("Rust tests (ubuntu-latest 1/3)=success" "Rust tests (ubuntu-latest 2/3)=success" "Rust tests (ubuntu-latest 3/3)=success"
  "Rust tests (macos-latest 1/2)=success" "Rust tests (macos-latest 2/2)=success")
for k in 1 2 3 4 5 6 7 8; do SLICED+=("E2E ($k/8)=success"); done
sliced_but() { local j; GB=(); for j in "${SLICED[@]}"; do [ "${j%%=*}" = "${1%%=*}" ] || GB+=("$j"); done; GB+=("$1"); }
reset; run 1 push develop completed success 1; jobs 1 1 "${SLICED[@]}"
check "sliced full green run" 0
reset; run 1 push develop completed success 1; GB=(); for j in "${SLICED[@]}"; do [ "${j%%=*}" = "Rust tests (ubuntu-latest 2/3)" ] || GB+=("$j"); done; jobs 1 1 "${GB[@]}"
check "one Linux slice not listed" 1
reset; run 1 push develop in_progress "" 1; sliced_but "Rust tests (macos-latest 2/2)="; jobs 1 1 "${GB[@]}"
check "second macOS slice still running, clippy done in the first" 0
reset; run 1 push develop in_progress "" 1; sliced_but "Rust tests (macos-latest 1/2)="; MAC_CLIPPY="" jobs 1 1 "${GB[@]}"
check "first macOS slice's clippy step still running" 1
# A dispatch that leaves job groups out skips the release gate (A2): never evidence, even on develop.
reset; run 1 workflow_dispatch develop completed success 1
jobs 1 1 "Scope=success" "Upstream ci.yml unchanged=success" "Auto-rebase precheck scenarios=success" "Rust tests (macos-latest)=success" \
  'Clippy (${{ matrix.os }})=skipped' "Remote server (linux musl)=skipped" "Plugins (SDK, fixtures)=skipped" "Cargo deny=skipped" \
  "Frontend static checks=skipped" "Text catalog=skipped" 'Frontend tests (${{ matrix.shard }}/3)=skipped' 'E2E (${{ matrix.shard }}/8)=skipped' \
  "Fork CI release gate=skipped" "Fork CI passed=success"
check "macOS-only dispatch on develop" 1
reset; run 1 workflow_dispatch develop completed success 1; GB=(); for j in "${SLICED[@]}"; do case "$j" in "E2E ("* | "Fork CI release gate="*) ;; *) GB+=("$j") ;; esac; done
jobs 1 1 "${GB[@]}" 'E2E (${{ matrix.shard }}/8)=skipped' "Fork CI release gate=skipped"
check "dispatch with only E2E left out, on develop" 1
# A finished rerun of a narrowed dispatch whose only red is optional does not veto a full green run.
reset; run 1 push develop completed success 1 2026-12-07T05:10:00Z; JOB_DONE=2026-12-07T07:27:00Z jobs 1 1 "${SLICED[@]}"
run 2 workflow_dispatch develop completed failure 2 2026-12-07T06:00:00Z; GB=(); for j in "${SLICED[@]}"; do case "$j" in "E2E ("* | "Fork CI release gate="* | "Rust tests (macos-latest 2/2)="*) ;; *) GB+=("$j") ;; esac; done
jobs 2 2 "${GB[@]}" "Rust tests (macos-latest 2/2)=failure" "Fork CI release gate=skipped"
check "finished narrowed rerun red only on a macOS slice" 0
reset; run 1 push develop completed success 1 2026-12-07T05:10:00Z; JOB_DONE=2026-12-07T07:27:00Z jobs 1 1 "${SLICED[@]}"
run 2 workflow_dispatch develop in_progress "" 2 2026-12-07T06:00:00Z; jobs 2 2 "${GB[@]}" "Rust tests (macos-latest 2/2)=" "Fork CI release gate=skipped"
check "narrowed rerun still running" 1
reset; run 1 push develop completed success 1 2026-12-07T05:10:00Z; JOB_DONE=2026-12-07T07:27:00Z jobs 1 1 "${SLICED[@]}"
run 2 workflow_dispatch develop completed failure 2 2026-12-07T06:00:00Z; sliced_but "Fork CI release gate=skipped"; GB0=("${GB[@]}"); GB=(); for j in "${GB0[@]}"; do [ "${j%%=*}" = "Cargo deny" ] || GB+=("$j"); done; jobs 2 2 "${GB[@]}" "Cargo deny=failure"
check "narrowed rerun with a red required job" 1
reset; run 1 push develop completed success 1 2026-12-07T05:10:00Z; JOB_DONE=2026-12-07T07:27:00Z jobs 1 1 "${SLICED[@]}"
run 2 workflow_dispatch ci/x completed cancelled 2 2026-12-07T06:00:00Z; sliced_but "Fork CI release gate=skipped"; GB0=("${GB[@]}")
SLICED_SAVE=("${SLICED[@]}"); SLICED=("${GB0[@]}")
sliced_but "Rust tests (ubuntu-latest 2/3)=failure"; jobs 2 1 "${GB[@]}"
sliced_but "Rust tests (ubuntu-latest 2/3)=cancelled"; jobs 2 2 "${GB[@]}"
SLICED=("${SLICED_SAVE[@]}")
check "narrowed rerun of a red Linux slice cancelled" 1

reset
check "no run at all" 1

exit $failed
