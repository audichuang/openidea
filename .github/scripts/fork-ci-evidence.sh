#!/bin/bash
# Read-only check that a commit has a complete, green Fork CI run and nothing red against it.
# Usage: fork-ci-evidence.sh <sha> [--allow-dispatch]   (exit 0 only with evidence and no counter-evidence)
#
# Evidence: a fork-ci.yml run for the sha on develop or rebase/** (push, workflow_dispatch or
# schedule) whose latest attempt completed, whose `Fork CI passed` job succeeded and which skipped
# nothing but `Text catalog` and `Alert on red develop` (reporting, not verification), with the run concluded success and no job cancelled, startup_failed,
# action_required or neutral (a develop push that only touched docs or the workflow skips the
# scope-gated jobs and proves nothing; `gh workflow run fork-ci.yml --ref develop` runs everything).
# --allow-dispatch also takes a workflow_dispatch run on any non-tag branch (dry runs only).
# Counter-evidence: any fork-ci.yml run for the sha, whatever its event or state, whose latest
# attempt has a failed or timed-out job (a cancelled run keeps the job that failed before it was
# cancelled), or that is a rerun (attempt > 1) not completed with success: a cancelled or running rerun must
# not hide the failure it followed.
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

evidence=""
evidence_done=""
counter=0
later=""
while IFS=$'\t' read -r id event branch status conclusion attempt created; do
  jobs=$(api --paginate "repos/$repo/actions/runs/$id/attempts/$attempt/jobs?per_page=100" |
    jq -r '.jobs[] | [.name, (.conclusion // "-"), (.completed_at // "-")] | @tsv')
  bad=$(awk -F'\t' '$2 == "failure" || $2 == "timed_out" { printf "%s%s: %s", sep, $1, $2; sep = ", " }' <<< "$jobs")
  note=""
  if [ "$status" = completed ] && { [ "$conclusion" = failure ] || [ "$conclusion" = timed_out ] || [ "$conclusion" = startup_failure ]; }; then
    note="counter-evidence, run concluded $conclusion${bad:+ ($bad)}"
  elif [ -n "$bad" ]; then
    note="counter-evidence, $bad"
  elif [ "$attempt" -gt 1 ] && { [ "$status" != completed ] || [ "$conclusion" != success ]; }; then
    note="counter-evidence, attempt $attempt is $status/$conclusion after a failure"
  else
    ok_branch=false
    case "$branch" in develop | rebase/*) case "$event" in push | workflow_dispatch | schedule) ok_branch=true ;; esac ;; esac
    if [ "$ok_branch" != true ] && [ "$allow_dispatch" = true ] && [ "$event" = workflow_dispatch ] && ! is_tag "$branch"; then
      ok_branch=true
    fi
    passed=$(awk -F'\t' '$1 == "Fork CI passed" { print $2 }' <<< "$jobs")
    odd=$(awk -F'\t' '$2 == "cancelled" || $2 == "startup_failure" || $2 == "action_required" || $2 == "neutral" { printf "%s%s: %s", sep, $1, $2; sep = ", " }' <<< "$jobs")
    skipped=$(awk -F'\t' '$2 == "skipped" && $1 !~ /^Text catalog/ && $1 != "Alert on red develop" { printf "%s%s", sep, $1; sep = ", " }' <<< "$jobs")
    if [ "$ok_branch" != true ]; then note="not evidence, $event on $branch"
    elif [ "$status" != completed ]; then note="not evidence, $status"
    elif [ "$conclusion" != success ]; then note="not evidence, run concluded $conclusion"
    elif [ -n "$odd" ]; then note="not evidence, $odd"
    elif [ "$passed" != success ]; then note="not evidence, Fork CI passed: ${passed:-missing}"
    elif [ -n "$skipped" ]; then note="not evidence, skipped: $skipped"
    else
      note="evidence"; [ -n "$evidence" ] || evidence=$id
      # When this attempt's last job finished (a rerun of an older attempt moves the run's updated_at, not this).
      # ISO 8601 UTC strings compare as text.
      done_at=$(awk -F'\t' '$3 != "-" && $3 > m { m = $3 } END { print m }' <<< "$jobs")
      if [ -n "$done_at" ] && { [ -z "$evidence_done" ] || [[ "$done_at" < "$evidence_done" ]]; }; then evidence_done=$done_at; fi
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
[ -n "$evidence" ] || { echo "rejected: no complete green Fork CI run for $sha (for a full run: gh workflow run fork-ci.yml --ref develop)"; exit 1; }
echo "evidence: $evidence"
