#!/bin/bash
# Real-keyboard typing latency in the dev app (WebKit). Usage: measure.sh <port> <window> <pid> <AppKit title> <label>
# The file must be the active tab of <window>, over 1000 lines. Writes $OUT/<label>.json.
set -u
PORT=$1 WIN=$2 P=$3 TITLE=$4 LABEL=$5
D=$(cd "$(dirname "$0")/.." && pwd)
B=$D/bridge-js.mjs
OUT=${OUT:-/tmp/oi-verify/editor-typing}
mkdir -p "$OUT"
js() { node "$B" "$PORT" "$WIN" "$1"; }
# Caret on a new line near the end of the active editor (the file must be the active tab).
js "(() => { const views = [...document.querySelectorAll('.cm-content')].map(c => c.cmTile?.view).filter(Boolean); const v = views.find(v => v.state.doc.lines > 1000); if (!v) return 'no view'; const d = v.state.doc; const pos = d.line(d.lines - 6).to; v.dispatch({ selection: { anchor: pos }, scrollIntoView: true }); v.focus(); window.__view = v; return d.lines + ' lines'; })()"
sleep 6
js "(() => { window.__lat = []; window.__gaps = []; window.__on = true; if (!window.__inst) { window.__inst = true; addEventListener('keydown', e => { if (!window.__on) return; const t = e.timeStamp; requestAnimationFrame(() => setTimeout(() => window.__lat.push(performance.now() - t), 0)); }, { capture: true }); let last = 0; const loop = (t) => { if (window.__on && last) window.__gaps.push(t - last); last = t; requestAnimationFrame(loop); }; requestAnimationFrame(loop); } window.__view.dispatch(window.__view.state.replaceSelection('\n    ')); return 'armed'; })()"
sleep 1
swift "$D/check-native-input.swift" "$P" "$TITLE" && osascript -e 'tell application "System Events"
repeat 40 times
keystroke "x"
delay 0.08
end repeat
end tell'
sleep 1
js "(() => { window.__on = false; const s = a => [...a].sort((x, y) => x - y); const q = (a, p) => s(a)[Math.min(a.length - 1, Math.floor(a.length * p))]; const l = window.__lat, g = window.__gaps; return JSON.stringify({ keys: l.length, p50: q(l, 0.5), p95: q(l, 0.95), max: Math.max(...l), over16: l.filter(x => x > 16.7).length, frames: g.length, gapsOver20: g.filter(x => x > 20).length, gapP95: q(g, 0.95) }); })()" | tee "$OUT/$LABEL.json"
# Remove the typed text so the next run starts from the same document.
js "(() => { const v = window.__view; const d = v.state.doc; const head = v.state.selection.main.head; const line = d.lineAt(head); const prev = d.lineAt(line.from - 1); v.dispatch({ changes: { from: prev.to, to: line.to } }); return 'reset ' + d.lines; })()"
