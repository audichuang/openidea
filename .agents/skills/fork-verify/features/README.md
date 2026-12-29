# OpenIDEA feature map

One file per user-facing feature: what it is, how a user reaches it, how to drive it, what proves it. Driver names refer to `../SKILL.md` (MCP = `mcp__tauri__*`; native = osascript/cliclick/screencapture for real input and AppKit).

| Feature                                                       | File                                                                 | Driver          |
| ------------------------------------------------------------- | -------------------------------------------------------------------- | --------------- |
| Annotate with Git Blame (gutter colors, dates, color modes)   | [vcs-annotate.md](vcs-annotate.md)                                   | MCP             |
| Project window tabs (macOS window groups, fullscreen)         | [window-tabs.md](window-tabs.md)                                     | native + MCP    |
| Incoming check (background fetch)                             | [vcs-incoming-check.md](vcs-incoming-check.md)                       | MCP             |
| Theme switching (light / dark / high contrast / color themes) | [themes.md](themes.md)                                               | MCP             |
| Clipboard paste into editor/terminal and Grid copy formats    | [clipboard-paste.md](clipboard-paste.md)                             | MCP + native    |
| Git Graph editor tab (graph, details, menus, hover)           | [git-graph.md](git-graph.md)                                         | MCP + native    |
| Git performance on a large repository (hermes-agent fixture)  | [git-perf.md](git-perf.md)                                           | MCP + native    |
| All-in-one diff scrolling (reveal, Previous/Next File, wheel) | [combined-diff-scroll.md](combined-diff-scroll.md)                   | native + bridge |
| ClipCode copy picker and paste Move All To                    | [clipcode-pick-and-destination.md](clipcode-pick-and-destination.md) | bridge          |
| Editor typing latency with real keys (WebKit, base A/B)       | [editor-typing-perf.md](editor-typing-perf.md)                       | native + bridge |
| ClipCode copy / paste performance (60k-file fixture)          | [clipcode-perf.md](clipcode-perf.md)                                 | bridge          |
| ClipCode round trips (data comes back unchanged)              | [clipcode-roundtrip.md](clipcode-roundtrip.md)                       | script + bridge |
| Copy Log and Diff (commits as text, merge-shapes fixture)     | [commit-text-copy.md](commit-text-copy.md)                           | bridge          |
| Updating the installed release (before / after, user's data)  | [updater.md](updater.md)                                             | native          |

Not mapped yet, so plan them from source: Git staging mode (`src/features/vcs/staging.ts`; what a rebase must keep is in `FORK.md`, Rebase conflicts) and the updater's endpoint choice (`src-tauri/src/fork_updater.rs`; the fork endpoint is injected only by release builds, so endpoint checks need a candidate build).
