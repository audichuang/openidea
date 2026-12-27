#!/bin/bash
# Times ClipCode copy in the running dev app of this worktree: clipCopy Exclude, then Include.
# Usage: clip-copy-time.sh <folder>...   (env LABEL = window label, default project-1)
# Prints one JSON line: files, seconds per mode, estimated vs real Include bytes, payload hashes.
set -u
cd "$(git rev-parse --show-toplevel)"
B=.agents/skills/fork-verify/scripts/bridge-js.mjs
PORT=$(pnpm -s dev:status | python3 -I -c 'import json,sys; print(json.load(sys.stdin)["bridges"][0]["port"])')
PATHS=$(python3 -I -c 'import json,sys; print(json.dumps(sys.argv[1:]))' "$@")
js() { node "$B" "$PORT" "${LABEL:-project-1}" "$1" 2>/dev/null | tail -1; }
# bridge-js returns null past ~5 s, so start the work and poll window.__clipTime.
js "
window.__clipTime = null;
(async () => {
  const { call, commands, nextRequestId } = await import('/src/platform/ipc.ts');
  const source = { kind: 'files', paths: $PATHS };
  const sha = async (t) => Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(t)))).slice(0, 8).map((b) => b.toString(16).padStart(2, '0')).join('');
  const t0 = performance.now();
  const ex = await call(commands.clipCopy(nextRequestId(), source, 'exclude'));
  const t1 = performance.now();
  const inc = await call(commands.clipCopy(nextRequestId(), source, 'include'));
  const t2 = performance.now();
  window.__clipTime = { files: ex.files, incFiles: inc.files, nonText: ex.nonText.count,
    exclude: (t1 - t0) / 1000, include: (t2 - t1) / 1000,
    estIncludeBytes: ex.nonText.estimatedIncludeBytes ?? null, includeBytes: new TextEncoder().encode(inc.text).length,
    exSha: await sha(ex.text), incSha: await sha(inc.text) };
})().catch((e) => { window.__clipTime = { err: String(e) }; });
'started'" >/dev/null
# Give up after 10 minutes (the app closed or the bridge went away) instead of polling forever.
for _ in $(seq 1200); do
  r=$(js 'JSON.stringify(window.__clipTime)')
  if [ -n "$r" ] && [ "$r" != "null" ]; then echo "$r"; exit 0; fi
  sleep 0.5
done
echo '{"err":"no result after 10 minutes"}'; exit 1
