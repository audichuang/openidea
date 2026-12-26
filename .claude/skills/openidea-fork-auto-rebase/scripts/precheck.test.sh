#!/bin/bash
# Scenario test for precheck.sh: fake git, gh and alert script in a temp HOME, one case per lock state.
# A broken precheck stops the hourly auto-rebase without a sound, so Fork CI runs this.
set -euo pipefail
precheck="$(cd "$(dirname "$0")" && pwd)/precheck.sh"
iso_ago() { node -e 'console.log(new Date(Date.now() - process.argv[1] * 3600e3).toISOString().replace(/\.\d+Z$/, "Z"))' "$1"; }
failed=0

# check <label> <want exit> <want alert 0|1> <newest> <base> <held lock|""> <"needs-human moved [approved sha]" marks> [age h] [fail] [stamp age h]
check() {
  local label=$1 want=$2 want_alert=$3 newest=$4 base=$5 held=$6 marks=$7 age=${8:-1} fail=${9:-} stamp=${10:-}
  # COMMENTS: PR comments JSON; when set, the fake gh runs precheck's real --jq filter on it instead of echoing marks.
  local comments=${COMMENTS:-}
  # FORKTAG: fork release tags of the base (default: released); DEVCI: "status conclusion" of develop's tip Fork CI.
  local forktag=${FORKTAG-x} devci=${DEVCI:-completed success}
  # RELRUN: "status conclusion run-id" of the newest fork tag's fork-release run; RELEASED: published release tags;
  # TIP: develop's tip (the fake fork tag points at def).
  local relrun=${RELRUN:-in_progress } released=${RELEASED:-} tip=${TIP:-0123456789abcdef}
  # CJOBS: ids of the release run's cancelled jobs; ANN: their annotation messages.
  local cjobs=${CJOBS:-} ann=${ANN:-}
  local t
  t=$(mktemp -d)
  mkdir -p "$t/Project/openidea" "$t/bin" "$t/.config/fork-automation" "$t/.cache/fork-automation"
  printf '#!/bin/bash\necho "ALERT $2"\n' > "$t/.config/fork-automation/precheck-alert.sh"
  cat > "$t/bin/git" <<EOF
#!/bin/bash
case "\$1" in
  describe) echo $base ;;
  ls-remote)
    if [ "\$2" = --tags ] && [ "\$4" != 'refs/tags/$base-fork.*' ]; then
      [ -z "${SIDETAG:-}" ] || printf 'def\trefs/tags/$newest-fork.1\n'
    elif [ "\$2" = --tags ]; then [ -z "$forktag" ] || printf 'def\trefs/tags/$base-fork.1\n'
    else [ -z "$held" ] || printf 'abc\trefs/heads/rebase/$held\n'; fi ;;
  rev-parse) echo $tip ;;
esac
EOF
  cat > "$t/bin/gh" <<EOF
#!/bin/bash
[ "$fail" != fail ] || exit 1
case "\$*" in
  *releases/latest*) echo $newest ;;
  */jobs*) [ -z "$cjobs" ] || echo "$cjobs" ;;
  *annotations*) [ -z "$ann" ] || echo "$ann" ;;
  *fork-release.yml*) echo "$relrun" ;;
  *"run list"*) echo "$devci" ;;
  *"release list"*) [ -z "$released" ] || echo "$released" ;;
  *commits/*) echo $(iso_ago "$age") ;;
  *"pr list"*)
    if [ "${PR_STATE:-OPEN}" = CLOSED ] && [[ "\$*" != *"--state all"* ]]; then exit 0; fi
    while [ \$# -gt 0 ]; do
      [ "\$1" = --jq ] && { jq -r "\$2" <<<'[{"number":7,"state":"${PR_STATE:-OPEN}","headRefOid":"${PR_HEAD:-abc}","updatedAt":"$(iso_ago "$age")"}]'; exit; }
      shift
    done ;;
  *"pr view"*)
    if [ -n '$comments' ]; then
      while [ \$# -gt 0 ]; do [ "\$1" = --jq ] && { jq -r "\$2" <<<'$comments'; exit; }; shift; done
    fi
    echo "$marks" ;;
esac
EOF
  chmod +x "$t/bin/"* "$t/.config/fork-automation/precheck-alert.sh"
  [ -z "$stamp" ] || touch -d "$(iso_ago "$stamp")" "$t/.cache/fork-automation/openidea-rebase-precheck-down-since"
  local out rc=0
  # Why env -u BASH_ENV: a BASH_ENV toolchain file rebuilds PATH for the fake HOME and puts the real gh first.
  out=$(HOME=$t PATH="$t/bin:$PATH" env -u BASH_ENV bash "$precheck" 2>&1) || rc=$?
  local alerted=0
  grep -q '^ALERT' <<<"$out" && alerted=1
  rm -rf "$t"
  if [ "$rc" != "$want" ] || [ "$alerted" != "$want_alert" ] ||
     { [ -n "${EXPECT:-}" ] && ! grep -Fxq "$EXPECT" <<<"$out"; }; then
    echo "FAIL $label: exit $rc (want $want), alert $alerted (want $want_alert)"
    sed 's/^/    /' <<<"$out"
    failed=1
  else
    echo "ok   $label"
  fi
}

check "no lock, newer release"          0 0 v0.1.35 v0.1.34 ""      ""
check "no lock, same release"           1 0 v0.1.34 v0.1.34 ""      ""
check "no lock, 0.1.9 vs 0.1.10"        0 0 v0.1.10 v0.1.9  ""      ""
# v0.1.63 was tagged on a side branch: develop on a later upstream main never has it as an ancestor.
SIDETAG=x check "newer release off main, already shipped by the fork" 1 0 v0.1.35 v0.1.34 "" ""
check "waiting lock superseded"         0 0 v0.1.36 v0.1.34 v0.1.35 "1 0"
check "waiting lock current"            1 0 v0.1.35 v0.1.34 v0.1.35 "1 0"
check "waiting lock, develop moved"     0 0 v0.1.35 v0.1.35 v0.1.35 "1 0"
check "releasing, fresh"                1 0 v0.1.35 v0.1.35 v0.1.35 "1 1" 1
check "releasing, stale"                0 0 v0.1.35 v0.1.35 v0.1.35 "1 1" 8
check "in flight, fresh"                1 0 v0.1.36 v0.1.35 v0.1.36 "0 0" 1
check "in flight, stale"                0 0 v0.1.36 v0.1.35 v0.1.36 "0 0" 8
check "gh down, first hour"             1 0 v0.1.36 v0.1.35 ""      ""    1 fail
check "gh down 2 h"                     1 0 v0.1.36 v0.1.35 ""      ""    1 fail 2
check "gh down 7 h"                     1 1 v0.1.36 v0.1.35 ""      ""    1 fail 7
check "odd release tag"                 1 0 nightly-1 v0.1.35 ""    ""
check "approved lock tip"               0 0 v0.1.35 v0.1.34 v0.1.35 "1 0 abc"
check "approved, develop already moved" 0 0 v0.1.35 v0.1.35 v0.1.35 "1 0 abc"
check "approved an older tip"           1 0 v0.1.35 v0.1.34 v0.1.35 "1 0 def"
check "approved, then develop-moved"    1 0 v0.1.35 v0.1.35 v0.1.35 "1 1 abc" 1
check "approved, released run died"     0 0 v0.1.35 v0.1.35 v0.1.35 "1 1 abc" 8
ME='"author":{"login":"audichuang"}'
COMMENTS="{\"comments\":[{$ME,\"body\":\"<!-- auto-rebase:needs-human -->\\nlook\"},{$ME,\"body\":\"<!-- auto-rebase:approved abc -->\\nok\"}]}" \
  check "real filter: approved tip"     0 0 v0.1.35 v0.1.34 v0.1.35 ""
COMMENTS="{\"comments\":[{$ME,\"body\":\"<!-- auto-rebase:needs-human -->\"},{$ME,\"body\":\"<!-- auto-rebase:approved def -->\"}]}" \
  check "real filter: approved old tip" 1 0 v0.1.35 v0.1.34 v0.1.35 ""
COMMENTS="{\"comments\":[{$ME,\"body\":\"<!-- auto-rebase:needs-human -->\"}]}" \
  check "real filter: not approved"     1 0 v0.1.35 v0.1.34 v0.1.35 ""
NH="{$ME,\"body\":\"<!-- auto-rebase:needs-human -->\"}"
AP="{$ME,\"body\":\"<!-- auto-rebase:approved abc -->\"}"
COMMENTS="{\"comments\":[$NH,$AP,$NH]}" \
  check "real filter: approval rejected, lock current"  1 0 v0.1.35 v0.1.34 v0.1.35 ""
COMMENTS="{\"comments\":[$NH,$AP,$NH,$AP]}" \
  check "real filter: re-approved after rejection"      0 0 v0.1.35 v0.1.34 v0.1.35 ""
# Why: the skill posts corrections after a handback without the marker (PR #511), so they keep a later approval.
COMMENTS="{\"comments\":[$NH,$AP,{$ME,\"body\":\"更正上一則\"}]}" \
  check "real filter: plain correction after approval"  0 0 v0.1.35 v0.1.34 v0.1.35 ""
COMMENTS="{\"comments\":[$NH,$AP,$NH]}" \
  check "real filter: approval rejected, upstream newer" 0 0 v0.1.36 v0.1.34 v0.1.35 ""
# Why: the fork is public; anyone can comment, and an approval moves develop and ships to the user's machines.
COMMENTS="{\"comments\":[$NH,{\"author\":{\"login\":\"mallory\"},\"body\":\"<!-- auto-rebase:approved abc -->\"}]}" \
  check "real filter: outsider's approval"              1 0 v0.1.35 v0.1.34 v0.1.35 ""
COMMENTS="{\"comments\":[$NH,$AP,{\"author\":{\"login\":\"mallory\"},\"body\":\"<!-- auto-rebase:needs-human -->\"}]}" \
  check "real filter: outsider's needs-human after approval" 0 0 v0.1.35 v0.1.34 v0.1.35 ""
MV="{$ME,\"body\":\"<!-- auto-rebase:develop-moved abc -->\"}"
HOLD="{$ME,\"body\":\"<!-- auto-rebase:hold-release abc -->\\nstop before tag\"}"
HELD="release held: rebase/v0.1.35 at abc"
COMMENTS="{\"comments\":[$HOLD,$MV]}" EXPECT="$HELD" \
  check "held release is distinct from in flight" 1 0 v0.1.35 v0.1.35 v0.1.35 ""
COMMENTS="{\"comments\":[$NH,$AP,$MV,$HOLD]}" EXPECT="$HELD" \
  check "hold outlives six hours and earlier approval" 1 0 v0.1.36 v0.1.35 v0.1.35 "" 8
COMMENTS="{\"comments\":[$MV,$HOLD,$AP,$NH]}" EXPECT="$HELD" RELRUN="completed failure" \
  check "withdrawn approval blocks failed release recovery" 1 0 v0.1.35 v0.1.35 v0.1.35 ""
COMMENTS="{\"comments\":[$MV,$HOLD,{$ME,\"body\":\"<!-- auto-rebase:approved def -->\"}]}" EXPECT="$HELD" \
  check "wrong SHA cannot release hold" 1 0 v0.1.35 v0.1.35 v0.1.35 "" 8
COMMENTS="{\"comments\":[$MV,$HOLD,{\"author\":{\"login\":\"mallory\"},\"body\":\"<!-- auto-rebase:approved abc -->\"}]}" EXPECT="$HELD" \
  check "outsider cannot approve held release" 1 0 v0.1.35 v0.1.35 v0.1.35 "" 8
COMMENTS="{\"comments\":[$MV,$HOLD,$AP,{\"author\":{\"login\":\"mallory\"},\"body\":\"<!-- auto-rebase:hold-release abc -->\"}]}" \
  EXPECT="release approved: rebase/v0.1.35 at abc" check "owner approval resumes despite outsider hold" 0 0 v0.1.35 v0.1.35 v0.1.35 ""
COMMENTS="{\"comments\":[$HOLD,$MV,$AP,$MV]}" EXPECT="in flight: rebase/v0.1.35" \
  check "resumed release does not start every hour" 1 0 v0.1.35 v0.1.35 v0.1.35 ""
COMMENTS="{\"comments\":[$HOLD,$AP,$MV,$NH,$AP]}" EXPECT="release approved: rebase/v0.1.35 at abc" \
  check "re-approval after needs-human resumes a claimed release" 0 0 v0.1.35 v0.1.35 v0.1.35 ""
for suffix in "" " ABC" " <sha>"; do
  COMMENTS="{\"comments\":[$MV,{$ME,\"body\":\"<!-- auto-rebase:hold-release$suffix -->\"}]}" \
    EXPECT="release held: rebase/v0.1.35 at invalid" check "malformed hold '$suffix' blocks stale recovery" 1 0 v0.1.35 v0.1.35 v0.1.35 "" 8
done
COMMENTS="{\"comments\":[$HOLD]}" EXPECT="$HELD" \
  check "interrupted before develop-moved still held" 1 0 v0.1.35 v0.1.35 v0.1.35 "" 8
COMMENTS="{\"comments\":[$HOLD,$AP]}" EXPECT="release approved: rebase/v0.1.35 at abc" \
  check "approved before lease push" 0 0 v0.1.35 v0.1.34 v0.1.35 ""
COMMENTS="{\"comments\":[$HOLD,$AP]}" EXPECT="release approved: rebase/v0.1.35 at abc" TIP=abc \
  check "approved after push without develop-moved" 0 0 v0.1.35 v0.1.35 v0.1.35 ""
OLD_HOLD="{$ME,\"body\":\"<!-- auto-rebase:hold-release def -->\"}"
OLD_AP="{$ME,\"body\":\"<!-- auto-rebase:approved def -->\"}"
OLD_MV="{$ME,\"body\":\"<!-- auto-rebase:develop-moved def -->\"}"
COMMENTS="{\"comments\":[$OLD_HOLD,$OLD_AP,$OLD_MV]}" EXPECT="release held: rebase/v0.1.35 at def" \
  check "old approval and moved cannot clear hold on changed lock tip" 1 0 v0.1.35 v0.1.35 v0.1.35 "" 8
COMMENTS="{\"comments\":[$OLD_HOLD,$OLD_AP,$HOLD,$AP]}" EXPECT="release approved: rebase/v0.1.35 at abc" \
  check "replacement hold accepts new tip approval" 0 0 v0.1.35 v0.1.34 v0.1.35 ""
PR_STATE=CLOSED COMMENTS="{\"comments\":[$HOLD,$MV]}" EXPECT="$HELD" \
  check "closing PR cannot discard hold" 1 0 v0.1.35 v0.1.35 v0.1.35 "" 8
PR_STATE=CLOSED COMMENTS="{\"comments\":[$HOLD,$AP]}" EXPECT="release approved: rebase/v0.1.35 at abc" \
  check "closed PR can resume held release on approval" 0 0 v0.1.35 v0.1.35 v0.1.35 ""
PR_STATE=CLOSED COMMENTS="{\"comments\":[$NH,$AP]}" EXPECT="in flight: rebase/v0.1.35" \
  check "closed PR without hold cannot approve new run" 1 0 v0.1.35 v0.1.34 v0.1.35 ""
PR_STATE=CLOSED PR_HEAD=def COMMENTS="{\"comments\":[$OLD_HOLD]}" \
  check "old closed hold lets a reused lock go stale" 0 0 v0.1.35 v0.1.34 v0.1.35 "" 8
PR_STATE=CLOSED COMMENTS="{\"comments\":[$OLD_HOLD,$OLD_AP,$OLD_MV]}" \
  check "old claimed hold on a closed PR cannot block stale recovery" 0 0 v0.1.35 v0.1.34 v0.1.35 "" 8
PR_STATE=CLOSED PR_HEAD=def COMMENTS="{\"comments\":[$HOLD]}" \
  check "closed PR with another head is ignored even if hold matches" 0 0 v0.1.35 v0.1.34 v0.1.35 "" 8
FORKTAG= check "same release, never released, CI green" 0 0 v0.1.46 v0.1.46 "" ""
FORKTAG= DEVCI="in_progress " check "same release, never released, CI running" 1 0 v0.1.46 v0.1.46 "" ""
FORKTAG= DEVCI="completed failure" check "same release, never released, CI red" 1 0 v0.1.46 v0.1.46 "" ""
FORKTAG= DEVCI="completed failure" check "never released, CI red 7 h" 1 1 v0.1.46 v0.1.46 "" "" 1 "" 7
RELRUN="completed failure" check "release failed, develop moved past"        0 0 v0.1.35 v0.1.35 v0.1.35 "1 1" 1
RELRUN="completed failure" TIP=def check "release failed, develop on the tag" 1 0 v0.1.35 v0.1.35 v0.1.35 "1 1" 1
RELRUN="completed failure" DEVCI="in_progress " check "release failed, develop CI running" 1 0 v0.1.35 v0.1.35 v0.1.35 "1 1" 1
RELRUN="completed failure" RELEASED=v0.1.35-fork.1 check "release failed, but that tag is published" 1 0 v0.1.35 v0.1.35 v0.1.35 "1 1" 1
RELRUN="in_progress " check "release running, develop moved past"          1 0 v0.1.35 v0.1.35 v0.1.35 "1 1" 1
RELRUN="completed failure" check "no lock, release failed, develop moved past" 0 0 v0.1.35 v0.1.35 "" ""
RELRUN="completed failure" TIP=def check "no lock, release failed, develop on the tag" 1 0 v0.1.35 v0.1.35 "" ""
RELRUN="completed failure" DEVCI="completed failure" check "no lock, release failed, develop CI red" 1 0 v0.1.35 v0.1.35 "" ""
TO="The job has exceeded the maximum execution time of 2h0m0s"
RELRUN="completed cancelled 9" CJOBS=11 ANN="$TO" check "release timed out, develop moved past"          0 0 v0.1.35 v0.1.35 v0.1.35 "1 1" 1
RELRUN="completed cancelled 9" CJOBS=11 ANN="$TO" check "no lock, release timed out, develop moved past" 0 0 v0.1.35 v0.1.35 "" ""
RELRUN="completed cancelled 9" CJOBS=11 ANN="The operation was canceled." check "release cancelled by hand" 1 0 v0.1.35 v0.1.35 "" ""
RELRUN="completed cancelled 9" check "release cancelled, no cancelled job"        1 0 v0.1.35 v0.1.35 "" ""
RELRUN="completed cancelled 9" CJOBS=11 ANN="$TO" TIP=def check "release timed out, develop on the tag" 1 0 v0.1.35 v0.1.35 "" ""
RELRUN="in_progress - 9" CJOBS=11 ANN="$TO" check "release still running, develop moved past"  1 0 v0.1.35 v0.1.35 "" ""
check "no lock, released"                    1 0 v0.1.35 v0.1.35 "" ""
exit "$failed"
