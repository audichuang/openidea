# Updating the installed release

The user's own `OpenIDEA Fork.app` (`ai.l0ng.openidea`), updated from inside the app and then clicked through. This is the user's working app: it can have company projects open, and it has their settings.

## How to get to it (user POV)

App menu → "Check for Updates…" → the notification's "Install and Restart".

## Before the update

1. Copy the app bundle, `~/Library/Application Support/ai.l0ng.openidea` and `~/Library/Preferences/ai.l0ng.openidea.plist` to a private directory outside any repo or synced folder (`cp -cRp` clones them on APFS).
2. Record counts only: windows, project tabs, editor tabs of the front project. Do not open, screenshot or name the user's projects.
3. If the restart asks about unsaved changes, running processes or terminals, cancel and ask the user.

## Proof

- `CFBundleShortVersionString` and About show the new version, `codesign --verify --deep --strict` passes, and the process started after the bundle changed.
- Against the backup: `window-groups.json` has the same `projects` in the same order, and `settings.toml` differs only in `lastRunVersion`.
- Then drive the release's fixes on synthetic projects in the installed app. A pass on the dev build does not count for it. A check that needs another UI language is not run unless the user agrees to the settings change.

## Gotchas

- Recent projects keep 30 entries (`MAX_RECENT_PROJECTS`): each synthetic project opened pushes out the user's oldest one, and removing it afterwards does not bring that one back. Compare `recent.json` with the backup at the end; put lost entries back only while the app is quit, or tell the user how many are gone.
- Closing the test tabs can leave another project in front (`selected` in `window-groups.json`). It may have no files open, which looks like lost editor tabs: switch back to the project that was in front before counting.
