import type { DocSync } from "./DocSync";

/**
 * Fork #1122: upstream's in-place phone reconnect (upstream PR 9953) resends an edit whose fate the
 * lost connection hid (a reply lost, or a failed send folded back into the buffer) when the backend
 * has since moved on, and wipes another window's later change (a delete the desktop restored comes
 * back deleted). Off by default: such a resume is refused and goes through upstream's "Cannot safely
 * resume document". Drop once upstream checks the version there too.
 */
export const forkDocResume = { upstream: false };

export function forkUncertainResume(sync: DocSync, snap: { text: string; version: number }) {
  if (forkDocResume.upstream || (!sync.inflight && !sync.buffer)) return false;
  // Nothing to resend, or the backend never moved: upstream's resume is exact.
  if (snap.text === sync.localText.toString() || snap.version <= sync.serverVersion) return false;
  // One revision past an in-flight batch: upstream tells ours from another window's by its text.
  if (sync.inflight && snap.version === sync.serverVersion + 1) return false;
  return true;
}
