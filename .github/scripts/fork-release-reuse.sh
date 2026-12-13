#!/bin/bash
# Release plan's candidate reuse (fork-release.yml): writes run=<id> to $GITHUB_OUTPUT when a tag (or
# dry run) can publish a candidate's assets; writes nothing when it has to build them itself.
# Env: GITHUB_REPOSITORY, GITHUB_SHA, GITHUB_RUN_ID, GITHUB_OUTPUT, MODE (release|dryrun), VERSION.
#
# It reuses the oldest successful candidate built for this commit that carries the same version and
# both platforms (the oldest never changes once a later develop candidate also succeeds, so a rerun
# publishes the same files). While no candidate qualifies, it waits as long as any candidate is
# still running, not only the newest: the newest failing or being cancelled says nothing about an
# older one that is about to finish (#617).
set -euo pipefail

# A candidate run is a short plan, the 120-minute build job and the artifact upload, and a develop
# candidate may first queue behind the one in flight (develop candidates no longer cancel each
# other). One older than this is stuck in a runner queue or hung, so it stops counting as running. The fixed 90-minute cap
# this replaced gave up on v0.1.56-fork.7's macOS candidate 23 minutes before it succeeded.
max_age=$((240 * 60))
# Bounds the whole wait too, against candidates that keep appearing.
deadline=$(($(date +%s) + max_age))

# Oldest first: "<id> <status> <conclusion> <created epoch>". Releases only trust develop and
# rebase/** candidates; a dry run any branch. run_attempt 1 only: a rerun's artifacts share names
# with the first attempt's, and download-artifact by run id takes the newest, so which build it
# would publish is unclear.
candidates() {
  gh api --paginate "repos/$GITHUB_REPOSITORY/actions/workflows/fork-release.yml/runs?head_sha=$GITHUB_SHA&per_page=100" |
    jq -rs --arg self "$GITHUB_RUN_ID" --arg mode "$MODE" '
      [.[].workflow_runs[] | select(.id != ($self | tonumber) and .run_attempt == 1)
        | select(if $mode == "dryrun" then (.head_branch | test("^(v.*-fork[.]|fork-release-dryrun-)") | not)
                 else (.head_branch | test("^(develop|rebase/.*)$")) end)]
      | sort_by(.created_at)[] | "\(.id) \(.status) \(.conclusion) \(.created_at | fromdateiso8601)"'
}
has_builds() {
  local names t
  names=$(gh api "repos/$GITHUB_REPOSITORY/actions/runs/$1/artifacts" --jq '.artifacts[] | select(.expired | not) | .name')
  for t in aarch64-apple-darwin x86_64-pc-windows-msvc; do
    grep -qx "candidate-$VERSION-$t" <<< "$names" ||
      { echo "::notice::candidate run $1 has no $VERSION build for $t"; return 1; }
  done
}
use() { echo "::notice::publishing the assets of candidate run $1"; echo "run=$1" >> "$GITHUB_OUTPUT"; exit 0; }
# Rescanned each round: whichever candidate finishes first, the oldest success is still the one used.
oldest_success() {
  local id status conclusion
  while read -r id status conclusion _; do
    if [ "$status" = completed ] && [ "$conclusion" = success ] && has_builds "$id"; then use "$id"; fi
  done <<< "$1"
}

build() {
  local id status conclusion
  while read -r id status conclusion _; do
    [ -z "$id" ] || echo "::notice::candidate run $id: $status ${conclusion/null/unfinished}"
  done <<< "$list"
  echo "::notice::no usable candidate for $GITHUB_SHA: building"
  exit 0
}

# Stops after two listings in a row with nothing running: one that timed out, or one the first
# listing did not show yet, may have finished or appeared since.
quiet=0
# A runs list that stays unreadable (403, 5xx, bad JSON) is not a passing outage: build after five.
failures=0
while [ "$(date +%s)" -lt "$deadline" ]; do
  if ! list=$(candidates); then
    failures=$((failures + 1))
    [ "$failures" -lt 5 ] || { echo "::warning::cannot list the candidate runs: building"; exit 0; }
    echo "::warning::cannot list the candidate runs; retrying"
    sleep 60
    continue
  fi
  failures=0
  oldest_success "$list"
  now=$(date +%s)
  running=$(awk -v now="$now" -v max="$max_age" '$2 != "completed" && now - $4 < max { printf "%s ", $1 }' <<< "$list")
  if [ -z "$running" ]; then
    [ "$quiet" = 0 ] || build
    quiet=1
    continue
  fi
  quiet=0
  echo "candidate runs ${running}still running; waiting"
  sleep 60
done

# Only the deadline gets here: a candidate may have succeeded since the last listing.
list=$(candidates) || list=""
oldest_success "$list"
build
