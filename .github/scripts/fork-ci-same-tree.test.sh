#!/bin/bash
# Cases for fork-ci-same-tree.sh: a fake gh serves a PR, its runs, their jobs and the Scope annotation.
set -euo pipefail
script="$(cd "$(dirname "$0")" && pwd)/fork-ci-same-tree.sh"
failed=0
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
git init -q "$t/repo"
git -C "$t/repo" -c user.name=t -c user.email=t@t commit -q --allow-empty -m one
sha=$(git -C "$t/repo" rev-parse HEAD)
tree=$(git -C "$t/repo" rev-parse 'HEAD^{tree}')
before=1111111111111111111111111111111111111111
mkdir -p "$t/bin"
cat > "$t/bin/gh" <<'EOS'
#!/bin/bash
# pulls.json, runs.json, jobs-<run>-<attempt>.json, annotations-<job>.json; "fail" fails every call.
[ ! -e "$FAKE/fail" ] || { echo "gh: Server Error (HTTP 502)" >&2; exit 1; }
args=("$@"); jq=; for ((i = 0; i < ${#args[@]}; i++)); do [ "${args[i]}" = --jq ] && jq=${args[i + 1]}; done
case "$*" in
  *commits/*/pulls*) f=pulls.json ;;
  *workflows/fork-ci.yml/runs*) f=runs.json ;;
  *attempts/*/jobs*) f="jobs-$(sed -E 's|.*runs/([0-9]+)/attempts/([0-9]+)/jobs.*|\1-\2|' <<< "$*").json" ;;
  *check-runs/*/annotations*) f="annotations-$(sed -E 's|.*check-runs/([0-9]+)/annotations.*|\1|' <<< "$*").json" ;;
  *) echo "unexpected gh $*" >&2; exit 1 ;;
esac
[ -e "$FAKE/$f" ] || { echo "gh: Not Found (HTTP 404)" >&2; exit 1; }
jq -r "$jq" "$FAKE/$f"
EOS
chmod +x "$t/bin/gh"

# setup <E2E conclusion of shard 3> <annotation>: one merged PR, one run (attempt 1) with five shards.
setup() {
  rm -f "$t"/*.json "$t/fail"
  echo '[{"merged_at": "2026-12-21T00:00:00Z", "base": {"ref": "develop"}, "head": {"sha": "aaa"}}]' > "$t/pulls.json"
  echo '{"workflow_runs": [{"id": 7, "run_attempt": 1}]}' > "$t/runs.json"
  jq -n --arg c "$1" '{jobs: ([{id: 70, name: "Scope", conclusion: "success"}]
    + [range(1; 6) | {id: (100 + .), name: "E2E (\(.)/5)", conclusion: (if . == 3 then $c else "success" end)}])}' > "$t/jobs-7-1.json"
  jq -n --arg m "$2" '[{message: "other"}, {message: $m}]' > "$t/annotations-70.json"
}
check() {
  local label=$1 want=$2 b=${3:-$before} out rc=0
  out=$(cd "$t/repo" && FAKE=$t PATH="$t/bin:$PATH" GITHUB_REPOSITORY=o/r bash "$script" "$b" "$sha" 2>&1) || rc=$?
  if [ "$rc" != "$want" ]; then echo "FAIL $label: exit $rc (want $want)"; sed 's/^/    /' <<< "$out"; failed=1; else echo "ok   $label"; fi
}

setup success "tree=$tree base=$before"; check "same tree on the same base, every shard green" 0
setup success "tree=$tree base=2222222222222222222222222222222222222222"; check "develop moved before the merge" 1
setup success "tree=0000000000000000000000000000000000000000 base=$before"; check "PR tested another tree" 1
setup failure "tree=$tree base=$before"; check "a red shard" 1
setup skipped "tree=$tree base=$before"; check "a skipped shard" 1
setup success "tree=$tree base=$before"; jq '.jobs |= map(select(.name != "E2E (4/5)"))' "$t/jobs-7-1.json" > "$t/x" && mv "$t/x" "$t/jobs-7-1.json"
check "a shard missing from the run" 1
setup success "tree=$tree base=$before"; jq '.jobs |= map(select(.name | startswith("E2E") | not))' "$t/jobs-7-1.json" > "$t/x" && mv "$t/x" "$t/jobs-7-1.json"
check "PR run without E2E" 1
setup success "tree=$tree base=$before"; echo '[]' > "$t/pulls.json"; check "no PR for the commit" 1
setup success "tree=$tree base=$before"; echo '[{"merged_at": null, "base": {"ref": "develop"}, "head": {"sha": "aaa"}}]' > "$t/pulls.json"
check "PR not merged" 1
setup success "tree=$tree base=$before"; touch "$t/fail"; check "API error" 1
setup success "tree=$tree base=$before"; check "before is all zeros" 1 0000000000000000000000000000000000000000
# A rerun: only the latest attempt counts.
setup success "tree=$tree base=$before"; echo '{"workflow_runs": [{"id": 7, "run_attempt": 2}]}' > "$t/runs.json"
jq '.jobs |= map(if .name == "E2E (2/5)" then .conclusion = "failure" else . end)' "$t/jobs-7-1.json" > "$t/jobs-7-2.json"
check "latest attempt has a red shard" 1
setup success "tree=$tree base=$before"; cp "$t/jobs-7-1.json" "$t/jobs-7-2.json"; echo '{"workflow_runs": [{"id": 8, "run_attempt": 1}, {"id": 7, "run_attempt": 2}]}' > "$t/runs.json"
echo '{"jobs": [{"id": 80, "name": "Scope", "conclusion": "success"}]}' > "$t/jobs-8-1.json"
check "an older run of the head passed (rerun green)" 0
# A rerun's carried-over Scope has a new id and no annotations; the first attempt's still proves the tree.
setup success "tree=$tree base=$before"; echo '{"workflow_runs": [{"id": 7, "run_attempt": 2}]}' > "$t/runs.json"
jq '.jobs |= map(if .name == "Scope" then .id = 71 else . end)' "$t/jobs-7-1.json" > "$t/jobs-7-2.json"; echo '[]' > "$t/annotations-71.json"
check "rerun carried Scope over without its annotations" 0
[ "$failed" = 0 ] && echo "fork-ci-same-tree: all cases pass"
exit "$failed"
