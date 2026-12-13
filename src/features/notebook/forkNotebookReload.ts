/**
 * Fork (#872): a notebook does not reload by itself when another program changes its file, as before
 * upstream's l0ng-ai/openidea#8612. A cell edit typed while that reload is in flight goes out of sync
 * and is replayed as the whole cell over the reloaded text, and Save no longer reports the conflict,
 * so the other program's change is lost unseen. Save still reports the change on disk and Reload
 * from Disk loads it. Tests flip it to cover upstream.
 */
export const forkNotebookReload = { upstream: false };
