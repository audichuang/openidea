#!/bin/bash
# Routes the fork's macOS jobs to the MacBook Pro's self-hosted runner (openidea-mbp) while it is at home,
# and back to hosted runners when it is away (the user's call, 2026-12-14: no hosted queue and no Actions
# spend at home). Runs on the Mac mini, which stays at home, from the LaunchAgent
# com.audichuang.openidea-mbp-route every 3 min; install with: install -m 755 <this file> ~/.local/bin/openidea-mbp-route
# --dry-run prints what it would do.
set -u
R=audichuang/openidea
BODY='["self-hosted","openidea-mbp"]'
VARS="FORK_MACOS_RUNNER FORK_MACOS_RELEASE_RUNNER"
STATE="$HOME/.cache/openidea-mbp-route"
DRY=0; [ "${1:-}" = --dry-run ] && DRY=1
mkdir -p "$STATE"
log() { echo "$(date '+%F %T') $*"; }
act() { if [ $DRY = 1 ]; then log "dry-run: $*"; else "$@"; fi; }

# Home: ios-remote's verdict, ignoring only its iOS-only reasons (Xcode, simulator runtime, sim-vault, build
# slots, a busy repo); any other reason, known or not, counts as away. It needs a checkout of the repo.
IOS_ONLY='^(沒選 Xcode|沒有 iOS 模擬器 runtime|掛不上本機 sim-vault 映像|建置名額已滿|.* 上已有同一個 repo 的工作在跑)$'
at_home() {
  local why
  if [ "${1#會送到 }" != "$1" ]; then return 0; fi
  [ "${1#留在本機：}" != "$1" ] || return 1
  why=$(printf '%s' "${1#留在本機：}" | tr '；' '\n' | grep -Ev "$IOS_ONLY")
  [ -z "$why" ]
}
if [ "${1:-}" = --self-test ]; then
  at_home "會送到 macbookpro" && at_home "留在本機：建置名額已滿；macbookpro 上已有同一個 repo 的工作在跑" &&
    ! at_home "留在本機：不在家（閘道 a，這台 b）" && ! at_home "留在本機：沒插電；建置名額已滿" &&
    ! at_home "留在本機：不在 git checkout 裡" && ! at_home "" && echo ok && exit 0
  echo FAIL; exit 1
fi
cd "${OPENIDEA_CHECKOUT:-$HOME/Project/openidea}" || exit 0
verdict=$(ios-remote --check 2>/dev/null | tail -1)
home=0; at_home "$verdict" && home=1
# An API failure changes nothing: a wrong "offline" would bounce jobs that are about to start.
status=$(gh api "repos/$R/actions/runners" --jq '.runners[] | select(.name == "openidea-mbp") | .status') || exit 0
want=0; [ $home = 1 ] && [ "$status" = online ] && want=1
have=$(gh variable list -R "$R" --json name --jq '.[].name') || exit 0

for v in $VARS; do
  set_now=0; printf '%s\n' "$have" | grep -qx "$v" && set_now=1
  if [ $want = 1 ] && [ $set_now = 0 ]; then
    log "route on ($verdict; runner $status): set $v"; act gh variable set "$v" -R "$R" --body "$BODY"
  elif [ $want = 0 ] && [ $set_now = 1 ]; then
    log "route off ($verdict; runner ${status:-missing}): delete $v"; act gh variable delete "$v" -R "$R"
  fi
done
if [ $want = 1 ]; then [ $DRY = 1 ] || rm -f "$STATE/away-ticks"; exit 0; fi

# Away or offline: a job already queued for openidea-mbp would wait up to 24 h. Jobs queue there normally
# (one at a time), and one bad probe must not cancel anything, so act only after 5 away ticks in a row
# (15 min). Only the newest Fork CI run of its branch is cancelled, and its cancelled jobs are rerun on
# hosted runners on a later tick: a release run is only logged (a rerun candidate is not reused by a tag,
# and a release run stuck here is handled by hand, FORK.md Merge gate), and rerunning a superseded run would cancel the newest one.
ticks=$(( $(cat "$STATE/away-ticks" 2>/dev/null || echo 0) + 1 ))
[ $DRY = 1 ] || echo "$ticks" > "$STATE/away-ticks"
for f in "$STATE"/cancelled-*; do
  [ -e "$f" ] || continue
  id=${f##*-}
  st=$(gh run view "$id" -R "$R" --json status --jq .status) || continue
  [ "$st" = completed ] || continue
  log "rerun $id on hosted runners"; act gh run rerun "$id" -R "$R" --failed && act rm -f "$f"
done
for s in queued in_progress; do
  gh run list -R "$R" --status "$s" --limit 30 --json databaseId,workflowName,headBranch \
    --jq '.[] | [.databaseId, .workflowName, .headBranch] | @tsv' |
  while IFS=$'\t' read -r id wf branch; do
    stuck=$(gh api "repos/$R/actions/runs/$id/jobs" --jq '[.jobs[] | select(.status == "queued" and (.labels | index("openidea-mbp")))] | length') || continue
    [ "${stuck:-0}" -gt 0 ] || continue
    [ -e "$STATE/cancelled-$id" ] && continue
    if [ "$wf" != "Fork CI" ]; then log "run $id ($wf) waits for openidea-mbp, which cannot take it: left alone"; continue; fi
    if [ "$ticks" -lt 5 ]; then log "run $id waits for openidea-mbp (away tick $ticks of 5)"; continue; fi
    newest=$(gh run list -R "$R" --workflow fork-ci.yml --branch "$branch" --limit 1 --json databaseId --jq '.[0].databaseId') || continue
    [ "$newest" = "$id" ] || { log "run $id waits for openidea-mbp but is superseded on $branch: left alone"; continue; }
    log "run $id waits for openidea-mbp after $ticks away ticks: cancel, rerun on hosted runners next tick"
    act gh run cancel "$id" -R "$R" && act touch "$STATE/cancelled-$id"
  done
done
