#!/bin/bash
# Prints the id of a pull_request Fork CI run that passed every E2E shard on the tree a develop push
# just made, so that push can skip E2E. Usage: fork-ci-same-tree.sh <before> <sha>  (exit 0 with a run id)
#
# The PR run proves it only when it tested this exact tree against the develop commit the push moved from:
# its Scope job annotates "tree=<merge ref's tree> base=<PR base>" (fork-ci.yml). develop takes PRs by
# rebase or squash (merge commits are off), so the PR is found through the commit, not a second parent.
# A develop that moved between that PR run and the merge gives another base, and usually another tree:
# no match. Every other doubt (no PR, an API error, a shard not green in the run's latest attempt) exits
# non-zero, and the caller then runs E2E.
set -euo pipefail
before=${1:?usage: fork-ci-same-tree.sh <before> <sha>}
sha=${2:?usage: fork-ci-same-tree.sh <before> <sha>}
repo=${GITHUB_REPOSITORY:-audichuang/openidea}
[[ $before =~ ^[0-9a-f]{40}$ ]] && [ "$before" != 0000000000000000000000000000000000000000 ] || { echo "no usable before sha: $before" >&2; exit 1; }
tree=$(git rev-parse "$sha^{tree}")

heads=$(gh api "repos/$repo/commits/$sha/pulls" --jq '.[] | select(.merged_at != null and .base.ref == "develop") | .head.sha')
[ -n "$heads" ] || { echo "no merged PR into develop for $sha" >&2; exit 1; }
for head in $heads; do
  runs=$(gh api "repos/$repo/actions/workflows/fork-ci.yml/runs?event=pull_request&head_sha=$head&per_page=100" \
    --jq '.workflow_runs[] | "\(.id) \(.run_attempt)"')
  while read -r id attempt; do
    [ -n "$id" ] || continue
    jobs=$(gh api --paginate "repos/$repo/actions/runs/$id/attempts/$attempt/jobs?per_page=100" --jq '.jobs[] | [.id, .name, (.conclusion // "-")] | @tsv')
    # Every shard k/n listed and green, n read from their names.
    awk -F'\t' '$2 ~ /^E2E \(/ { s++; if ($3 != "success") bad = 1; if (match($2, /\/[0-9]+\)$/)) n = substr($2, RSTART + 1, RLENGTH - 2) }
      END { exit !(s > 0 && !bad && n != "" && s == n) }' <<< "$jobs" || continue
    # A rerun carries Scope over under a new job id without its annotations: read every attempt's.
    notes=""
    for ((a = 1; a <= attempt; a++)); do
      scope=$(gh api "repos/$repo/actions/runs/$id/attempts/$a/jobs?per_page=100" --jq '.jobs[] | select(.name == "Scope") | .id')
      [ -z "$scope" ] || notes+=$(gh api "repos/$repo/check-runs/$scope/annotations" --jq '.[].message')$'\n'
    done
    if grep -qx "tree=$tree base=$before" <<< "$notes"; then
      echo "$id"; exit 0
    fi
  done <<< "$runs"
done
echo "no PR run passed every E2E shard on tree $tree against $before" >&2
exit 1
