#!/bin/bash
# Orca automation precheck for the OpenIDEA fork: exit 0 when upstream has a newer release than develop's base and
# no run holds the fork's rebase/* lock, when a held lock went stale (a run died; the skill's step 0 handles it), or
# when a lock left for the user is obsolete (a newer release, or develop already on its version; step 0 retires it),
# or when develop already sits on the newest release but the fork never released it and develop's Fork CI is green
# (develop moved by hand, or a run died between moving develop and tagging; the skill's RELEASE mode), or when a
# moved lock's release failed and develop has since moved past its tag (the skill releases the next fork.N).
# An owner's hold-release survives PR closure and never goes stale. A later approval of the held
# lock tip resumes the run even if it died before recording develop-moved.
set -euo pipefail
name="OpenIDEA fork 自動 rebase"
trap 'rc=$?; m="precheck failed (exit $rc) at line $LINENO: $BASH_COMMAND"; echo "$m" >&2; "$HOME/.config/fork-automation/precheck-alert.sh" "$name" "$m" || true' ERR
# Why: a hiccup retries next hour; 6 h down (dead token, outage) blocks every rebase, so alert (once a day).
down="$HOME/.cache/fork-automation/openidea-rebase-precheck-down-since"
skipped=
trap '[ -n "$skipped" ] || rm -f "$down"' EXIT
skip() {
  skipped=1
  echo "$1; skipped"
  mkdir -p "${down%/*}"
  [ -e "$down" ] || touch "$down"
  if [ -n "$(find "$down" -mmin +360)" ]; then
    "$HOME/.config/fork-automation/precheck-alert.sh" "$name" "precheck 連續 6 小時以上失敗：$1" || true
  fi
  exit 1
}
# Why: a tag's fork-release runs the workflow at the tag's commit, so a release that failed on the workflow itself
# (v0.1.48-fork.1, #354) only ships as a new fork.N once a fix moved develop past the tag (#355). Exits 0 to start
# the run when that is the state; returns otherwise.
timed_out() {
  local jobs id notes
  [ -n "$1" ] || return 1
  jobs=$(gh api "repos/audichuang/openidea/actions/runs/$1/jobs" --jq '.jobs[] | select(.conclusion == "cancelled") | .id') || skip "gh api run jobs failed"
  for id in $jobs; do
    notes=$(gh api "repos/audichuang/openidea/check-runs/$id/annotations" --jq '.[].message') || skip "gh api annotations failed"
    grep -q 'exceeded the maximum execution time' <<<"$notes" && return 0
  done
  return 1
}
release_failed_past() {
  local tags tip last published rel ci status conclusion run
  tags=$(git ls-remote --tags fork "refs/tags/${1}-fork.*") || skip "git ls-remote fork tags failed"
  tip=$(git rev-parse fork/develop)
  last=$(sed -n 's#.*refs/tags/\(.*-fork\.[0-9]*\)$#\1#p' <<<"$tags" | sort -V | tail -1)
  [ -n "$last" ] || return 0
  ! grep -q "^$tip" <<<"$tags" || return 0
  published=$(gh release list -R audichuang/openidea --limit 30 --json tagName --jq '.[].tagName') || skip "gh release list failed"
  ! grep -qx "$last" <<<"$published" || return 0
  rel=$(gh run list -R audichuang/openidea --workflow fork-release.yml --branch "$last" --json status,conclusion,databaseId --jq '.[0] // empty | "\(.status) \(if (.conclusion // "") == "" then "-" else .conclusion end) \(.databaseId)"') || skip "gh run list failed"
  # Why "-": a running run has an empty conclusion, and read would shift the run id into its place.
  read -r status conclusion run <<<"$rel"
  [ "$status" = completed ] || return 0
  case $conclusion in
    failure) ;;
    # Why: a job past its timeout-minutes ends the run as cancelled, not failure (v0.1.60-fork.1's macOS build,
    # #1127); a cancel by hand or by a newer run carries no such annotation and leaves the tag to the user.
    cancelled) timed_out "$run" || return 0 ;;
    *) return 0 ;;
  esac
  ci=$(gh run list -R audichuang/openidea --workflow fork-ci.yml --branch develop --commit "$tip" --json status,conclusion --jq '.[0] // empty | "\(.status) \(.conclusion)"') || skip "gh run list failed"
  # shortcut: the whole run's conclusion, stricter than fork-ci-evidence.sh (#932): a develop run red only on
  # the macOS tests or E2E keeps this backstop waiting. Call the script here if that ever strands a release.
  [ "$ci" = "completed success" ] || return 0
  echo "release failed: $last failed and develop moved past it to ${tip:0:9} with green Fork CI"
  exit 0
}
cd "$HOME/Project/openidea"
git fetch -q fork develop || skip "git fetch fork failed"
git fetch -q origin --no-tags '+refs/tags/v*:refs/tags/v*' || skip "git fetch origin tags failed"
# Only a published GitHub Release counts, not every pushed tag.
newest=$(gh api repos/l0ng-ai/openidea/releases/latest --jq .tag_name) || skip "gh api releases/latest failed"
# Why no alert: an odd upstream tag is upstream's to fix, and its next release replaces it.
[[ $newest =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "latest upstream release tag '$newest' is not vX.Y.Z; skipped"; exit 1; }
base=$(git describe --tags --abbrev=0 --match 'v[0-9]*.[0-9]*.[0-9]*' --exclude '*-fork*' fork/develop)
echo "upstream=$newest develop-base=$base"
newer() { [ "$1" != "$2" ] && [ "$(printf '%s\n%s\n' "$1" "$2" | sort -V | tail -1)" = "$1" ]; }
# Why: v0.1.63 was tagged on a side branch, so a develop on a later upstream main never has that tag as an ancestor;
# the fork release of that version proves it caught up.
if newer "$newest" "$base"; then
  shipped=$(git ls-remote --tags fork "refs/tags/${newest}-fork.*") || skip "git ls-remote fork tags failed"
  [ -z "$shipped" ] || base=$newest
fi
locks=$(git ls-remote fork 'refs/heads/rebase/*') || skip "git ls-remote fork failed"
lock=$(head -1 <<<"$locks")
if [ -n "$lock" ]; then
  branch=${lock#*refs/heads/}
  held=${branch#rebase/}
  lock_tip=${lock%%[[:space:]]*}
  # Why stale after 6 h: a healthy run pushes or comments at every stage (longest gap: one CI round plus a release);
  # a dead one never resumes on its own.
  when=$(gh api "repos/audichuang/openidea/commits/$lock_tip" --jq .commit.committer.date) || skip "gh api lock commit failed"
  # A new run can reuse a branch name and die before opening its PR. Only a closed PR
  # whose head and hold both match this lock tip can still hold the release.
  pr=$(gh pr list -R audichuang/openidea --head "$branch" --state all --json number,state,updatedAt,headRefOid --jq 'max_by(.number) // empty | "\(.number) \(.state) \(.updatedAt) \(.headRefOid)"') || skip "gh pr list failed"
  read -r number state updated pr_head <<<"$pr"
  [ "$state" = OPEN ] && when=$(printf '%s\n%s\n' "$when" "$updated" | sort | tail -1)
  # Why both: the automation runs on macOS (BSD date); precheck.test.sh also runs in Linux CI (GNU date).
  since=$(date -j -u -f '%Y-%m-%dT%H:%M:%SZ' "$when" +%s 2>/dev/null || date -u -d "$when" +%s)
  age=$(( $(date +%s) - since ))
  waiting=0
  moved=0
  approved=-
  if [ -n "$number" ] && { [ "$state" = OPEN ] || [ "$pr_head" = "$lock_tip" ]; }; then
    # Why only audichuang: the fork is public, and an outsider's approved marker would move develop and ship a release.
    # A new hold invalidates even an approval of the same SHA. After approval the resuming run
    # repeats develop-moved so the next hourly check sees a release in flight again.
    marks=$(gh pr view "$number" -R audichuang/openidea --json comments --jq '
      reduce (.comments[] | select(.author.login == "audichuang") | (.body | split("\n")[0] // "")
              | if startswith("<!-- auto-rebase:hold-release") then
                  {kind: "hold-release", sha: ([capture("^<!-- auto-rebase:hold-release (?<sha>[0-9a-f]+) -->").sha][0] // "invalid")}
                else capture("^<!-- auto-rebase:(?<kind>needs-human|approved|develop-moved)( (?<sha>[0-9a-f]+))? -->") end) as $m
        ({waiting: 0, moved: "0", approved: "-", hold: "-", claimed: false};
          if $m.kind == "needs-human" then .waiting = 1 | .approved = "-" | .claimed = false
          elif $m.kind == "hold-release" then .hold = $m.sha | .approved = "-" | .claimed = false
          elif $m.sha == null then .
          elif $m.kind == "approved" then .approved = $m.sha
          else
            if .approved == .hold and .hold == $m.sha then .claimed = true else . end
            | .moved = $m.sha
          end)
      | [.waiting, .moved, .approved, .hold, .claimed] | @tsv') || skip "gh pr view failed"
    read -r waiting moved approved hold claimed <<<"$marks"
    if [ "$state" != OPEN ] && [ "$hold" != "$lock_tip" ]; then
      waiting=0
      moved=0
    elif [ -n "$hold" ] && [ "$hold" != - ]; then
      if [ "$approved" != "$hold" ] || [ "$lock_tip" != "$hold" ]; then
        echo "release held: $branch at $hold"
        exit 1
      fi
      if [ "$claimed" != true ]; then
        echo "release approved: $branch at $hold"
        exit 0
      fi
    fi
  fi
  # Why before the obsolete check: the user may move develop onto the approved commit themselves, which makes the
  # lock look obsolete; the run must still release it. Only an approval of the current lock tip counts, and only
  # when it comes after the last needs-human comment: a run that rejected the approval (say Fork CI red on that sha)
  # posts a new needs-human, and the stale approval would otherwise start a run, and a comment, every hour.
  if [ "$waiting" != 0 ] && [ "$moved" = 0 ] && [ "$approved" = "$lock_tip" ]; then
    echo "approved by the user: $branch at $approved"
    exit 0
  fi
  if [ "$moved" != 0 ] && [ "$base" = "$held" ]; then
    release_failed_past "$held"
  fi
  # Why moved first: once develop moved, a release is running (or died) whatever earlier comments say.
  if [ "$waiting" = 0 ] || [ "$moved" != 0 ]; then
    if [ "$age" -gt 21600 ]; then
      echo "stale lock: $branch (${age}s since last activity)"
      exit 0
    fi
    echo "in flight: $branch"
    exit 1
  fi
  # Why: a lock left for the user otherwise blocks every later release in silence; step 0 backs it up and retires it.
  if newer "$newest" "$held" || [ "$base" = "$held" ]; then
    echo "obsolete lock: $branch waits for the user, but upstream=$newest develop-base=$base"
    exit 0
  fi
  echo "waiting for the user: $branch"
  exit 1
fi
if [ "$base" = "$newest" ]; then
  # Why: the newer-release check below never fires again for a base develop already sits on, so a manual rebase
  # that skipped the release left v0.1.46 unreleased in silence (2026-11-17).
  tags=$(git ls-remote --tags fork "refs/tags/${base}-fork.*") || skip "git ls-remote fork tags failed"
  if [ -n "$tags" ]; then
    release_failed_past "$base"
    exit 1
  fi
  tip=$(git rev-parse fork/develop)
  ci=$(gh run list -R audichuang/openidea --workflow fork-ci.yml --branch develop --commit "$tip" --json status,conclusion --jq '.[0] // empty | "\(.status) \(.conclusion)"') || skip "gh run list failed"
  case $ci in
    "completed success") echo "unreleased: develop on $base has no ${base}-fork.* release"; exit 0 ;;
    # Why skip: it alerts once develop stays red for 6 h, instead of a silent hourly no-op.
    completed*) skip "develop on $base is unreleased and Fork CI on ${tip:0:9} is ${ci#completed }" ;;
    *) echo "unreleased: develop on $base waits for Fork CI on ${tip:0:9} (${ci:-no run yet})"; exit 1 ;;
  esac
fi
newer "$newest" "$base" || exit 1
