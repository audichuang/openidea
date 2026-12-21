#!/bin/bash
# Read-only check that a commit has a Fork CI run green on every required job and nothing red against it.
# Usage: fork-ci-evidence.sh <sha> [--allow-dispatch]   (exit 0 only with evidence and no counter-evidence)
#
# Evidence: a fork-ci.yml run for the sha on develop or rebase/** (push, workflow_dispatch or
# schedule) whose required jobs all succeeded in its latest attempt, whether the run has finished or not.
# Required is every job but the macOS Rust tests and the E2E shards (they run long or flake and report
# after the release, FORK.md Release, #932), plus the macOS job's clippy step, the only lint of
# macOS-only code. "Fork CI release gate" must be among them: it needs the other required jobs, so a
# run that has only started (few jobs listed, all green) is no evidence; the Rust test legs it cannot
# need are counted here. Nothing required may be skipped but "Text catalog" (a develop push that only
# touched docs or the workflow skips the scope-gated jobs and proves nothing;
# gh workflow run fork-ci.yml --ref develop runs everything), cancelled, startup_failed,
# action_required or neutral.
# --allow-dispatch also takes a workflow_dispatch run on any non-tag branch (dry runs only).
# Counter-evidence: any fork-ci.yml run for the sha, whatever its event or state, whose latest
# attempt has a failed or timed-out required job (a cancelled run keeps the job that failed before it
# was cancelled), that concluded failure with no failed macOS-test or E2E job to explain it, or that is
# a rerun (attempt > 1) neither completed with success nor green on every required job: a cancelled or
# running rerun must not hide the failure it followed.
# Except a run created after an evidence run completed: the same code already passed, so a later red
# on it is a flake. It does not block a release; a red develop push still alerts (#862, v0.1.58 waited
# 3 h on three different macOS flakes after the rebase run had passed).
set -euo pipefail

sha=${1:?usage: fork-ci-evidence.sh <sha> [--allow-dispatch]}
allow_dispatch=false
[ "${2:-}" != --allow-dispatch ] || allow_dispatch=true
repo=${GITHUB_REPOSITORY:-audichuang/openidea}

# GitHub's API can answer 5xx for minutes (HTTP 502 for ~10 min on 2026-12-04, which failed a green
# release check); retry those, pass every other error straight through.
api() {
  local err i out
  err=$(mktemp)
  for i in 1 2 3 4 5 6 7 8 9 10; do
    # Buffered, so a page that failed mid --paginate is not printed twice.
    if out=$(gh api "$@" 2>"$err"); then printf '%s\n' "$out"; rm -f "$err"; return 0; fi
    grep -q 'HTTP 5[0-9][0-9]' "$err" && [ "$i" -lt 10 ] || break
    echo "gh api $1: $(cat "$err"), retry $i" >&2
    sleep "${FORK_CI_API_RETRY_SLEEP:-60}"
  done
  cat "$err" >&2; rm -f "$err"; return 1
}

runs=$(api --paginate "repos/$repo/actions/workflows/fork-ci.yml/runs?head_sha=$sha&per_page=100" |
  jq -r '.workflow_runs[] | [.id, .event, .head_branch, .status, (.conclusion // "-"), .run_attempt, (.created_at // "-")] | @tsv')
[ -n "$runs" ] || { echo "no fork-ci.yml run for $sha"; exit 1; }

# A 404 means the name is not a tag, so a branch; any other error must not pass for either answer.
is_tag() {
  local out
  out=$(api "repos/$repo/git/ref/tags/$1" 2>&1) && return 0
  grep -q 'HTTP 404' <<< "$out" && return 1
  echo "gh api failed looking up tag $1: $out" >&2; exit 2
}

# The macOS leg that runs clippy: the only one, or the first of hosted slices.
mac_step='.jobs[] | select(.name | test("^Rust tests \\(macos[^ )]*( 1/[0-9]+)?\\)$")) | ((.steps // []) | map(select(.name == "Clippy (macOS)")) | first) as $s |
  ["Clippy (macOS) step", ($s.conclusion // "-"), ($s.completed_at // "-")] | @tsv'
evidence=""
evidence_done=""
counter=0
later=""
while IFS=$'\t' read -r id event branch status conclusion attempt created; do
  # One row per job, and one for the macOS job's clippy step.
  raw=$(api --paginate "repos/$repo/actions/runs/$id/attempts/$attempt/jobs?per_page=100")
  jobs=$(jq -r '.jobs[] | [.name, (.conclusion // "-"), (.completed_at // "-")] | @tsv' <<< "$raw"; jq -r "$mac_step" <<< "$raw")
  # A rerun of the macOS job resets its steps. A clippy step that has not run again keeps the success an
  # earlier attempt gave this commit, or rerunning a flaky macOS test would take back a gate that passed.
  if [ "$attempt" -gt 1 ] && grep -q '^Clippy (macOS) step' <<< "$jobs" && ! grep -Eq $'^Clippy \\(macOS\\) step\t(success|failure|timed_out)\t' <<< "$jobs"; then
    a=$((attempt - 1))
    while [ "$a" -ge 1 ]; do
      prev=$(api --paginate "repos/$repo/actions/runs/$id/attempts/$a/jobs?per_page=100" | jq -r "$mac_step")
      if grep -q $'\tsuccess\t' <<< "$prev"; then jobs=$(grep -v '^Clippy (macOS) step' <<< "$jobs"; printf '%s\n' "$prev"); break; fi
      a=$((a - 1))
    done
  fi
  req=$(awk -F'\t' '$1 !~ /^Rust tests \(macos/ && $1 !~ /^E2E \(/ && $1 != "Fork CI passed" && $1 != "Alert on red develop"' <<< "$jobs")
  bad=$(awk -F'\t' '$2 == "failure" || $2 == "timed_out" { printf "%s%s: %s", sep, $1, $2; sep = ", " }' <<< "$req")
  opt_red=$(awk -F'\t' '($1 ~ /^Rust tests \(macos/ || $1 ~ /^E2E \(/) && ($2 == "failure" || $2 == "timed_out" || $2 == "cancelled") { printf "%s%s: %s", sep, $1, $2; sep = ", " }' <<< "$jobs")
  note=""
  if [ "$status" = completed ] && [ "$conclusion" = startup_failure ]; then
    note="counter-evidence, run concluded $conclusion"
  elif [ -n "$bad" ]; then
    note="counter-evidence, $bad"
  elif [ "$status" = completed ] && { [ "$conclusion" = failure ] || [ "$conclusion" = timed_out ]; } && [ -z "$opt_red" ]; then
    note="counter-evidence, run concluded $conclusion with no failed job to explain it"
  else
    ok_branch=false
    case "$branch" in develop | rebase/*) case "$event" in push | workflow_dispatch | schedule) ok_branch=true ;; esac ;; esac
    if [ "$ok_branch" != true ] && [ "$allow_dispatch" = true ] && [ "$event" = workflow_dispatch ] && ! is_tag "$branch"; then
      ok_branch=true
    fi
    odd=$(awk -F'\t' '$2 == "cancelled" || $2 == "startup_failure" || $2 == "action_required" || $2 == "neutral" { printf "%s%s: %s", sep, $1, $2; sep = ", " }' <<< "$req")
    pending=$(awk -F'\t' '$2 == "-" { printf "%s%s", sep, $1; sep = ", " }' <<< "$req")
    skipped=$(awk -F'\t' '$2 == "skipped" && $1 !~ /^Text catalog/ { printf "%s%s", sep, $1; sep = ", " }' <<< "$req")
    gate=$(awk -F'\t' '$1 == "Fork CI release gate" { print $2 }' <<< "$req")
    # Every Linux and Windows slice: the n of "k/n" in their names.
    legs=$(awk -F'\t' '$1 == "Clippy (macOS) step" { m = 1 }
      $1 ~ /^Rust tests \(ubuntu/ { u++; if (match($1, /\/[0-9]+\)$/)) un = substr($1, RSTART + 1, RLENGTH - 2) }
      $1 ~ /^Rust tests \(windows/ { w++; if (match($1, /\/[0-9]+\)$/)) n = substr($1, RSTART + 1, RLENGTH - 2) }
      END { print (u > 0 && (un == "" || u == un)) + m + (w > 0 && (n == "" || w == n)) }' <<< "$req")
    why=""
    if [ "$ok_branch" != true ]; then why="$event on $branch"
    elif [ -n "$odd" ]; then why=$odd
    elif [ -n "$pending" ] && [ "$status" = completed ]; then why="did not run: $pending"
    elif [ -n "$pending" ]; then why="still running: $pending"
    elif [ "$gate" != success ]; then why="Fork CI release gate: ${gate:-missing}"
    elif [ -n "$skipped" ]; then why="skipped: $skipped"
    elif [ "$legs" != 3 ]; then why="a Rust tests leg is missing (a Linux or Windows slice or the macOS clippy step)"
    fi
    if [ -z "$why" ]; then
      note="evidence${opt_red:+ (not required: $opt_red)}"; [ -n "$evidence" ] || evidence=$id
      # When this attempt's last required job finished (a rerun of an older attempt moves the run's updated_at, not this).
      # ISO 8601 UTC strings compare as text.
      done_at=$(awk -F'\t' '$3 != "-" && $3 > m { m = $3 } END { print m }' <<< "$req")
      if [ -n "$done_at" ] && { [ -z "$evidence_done" ] || [[ "$done_at" < "$evidence_done" ]]; }; then evidence_done=$done_at; fi
    # A finished rerun of a dispatch that left job groups out (its release gate skipped) whose required jobs that
    # ran all succeeded only reran what it left optional: no evidence, and no failure to hide either.
    elif [ "$attempt" -gt 1 ] && { [ "$status" != completed ] || [ "$conclusion" != success ]; } &&
      ! { [ "$event" = workflow_dispatch ] && [ "$status" = completed ] && [ "$gate" = skipped ] && [ -z "$odd" ] && [ -z "$pending" ]; }; then
      note="counter-evidence, attempt $attempt after a failure, $why"
    else
      note="not evidence, $why"
    fi
  fi
  case "$note" in counter-evidence*) later+="$id"$'\t'"$created"$'\n' ;; esac
  echo "run $id ($event $branch, attempt $attempt, $status/$conclusion): $note"
done <<< "$runs"

while IFS=$'\t' read -r id created; do
  [ -n "$id" ] || continue
  if [ -n "$evidence_done" ] && [ "$created" != - ] && [[ "$created" > "$evidence_done" ]]; then
    echo "run $id: created $created, after evidence run $evidence completed ($evidence_done): a flake on code that passed, not counter-evidence"
  else
    counter=1
  fi
done <<< "$later"

[ "$counter" = 0 ] || { echo "rejected: counter-evidence above"; exit 1; }
[ -n "$evidence" ] || { echo "rejected: no Fork CI run with every required job green for $sha (for a full run: gh workflow run fork-ci.yml --ref develop)"; exit 1; }
echo "evidence: $evidence"
