import type { DocSync } from "./DocSync";

/**
 * Fork #1122: upstream's in-place phone reconnect (upstream PR 9953) can resend an edit whose fate
 * the lost connection hid (its reply was lost, or its send failed) and wipe what another window did
 * since: a delete the desktop restored comes back deleted, also after a host restart that reopened
 * the document at version 0, and also when the phone typed the deleted text back while offline.
 * Neither versions nor text tell those apart from safe cases, so by default a document that still
 * holds unacknowledged edits does not resume in place: upstream's "Cannot safely resume document"
 * takes over. Before v0.1.60 a dropped phone connection reloaded the page and dropped such edits.
 * Drop once upstream resumes these without resending.
 */
export const forkDocResume = { upstream: false };

export function forkUncertainResume(sync: DocSync) {
  // Typing undone while offline leaves an empty buffer: nothing to resend.
  return !forkDocResume.upstream && !!(sync.inflight || (sync.buffer && !sync.buffer.empty));
}
