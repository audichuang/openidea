import type { DocSync } from "./DocSync";

/**
 * Fork #1122: upstream's in-place phone reconnect (upstream PR 9953) can resend an edit whose fate
 * the lost connection hid (its reply was lost, or its send failed) and wipe what another window did
 * since: a delete the desktop restored comes back deleted, also after a host restart that reopened
 * the document at version 0. Versions cannot tell those apart, so by default a document that still
 * holds unacknowledged edits differing from the backend's text does not resume in place: upstream's
 * "Cannot safely resume document" takes over. Before v0.1.60 a dropped phone connection reloaded the
 * page and dropped such edits. Drop once upstream resumes these without resending.
 */
export const forkDocResume = { upstream: false };

export function forkUncertainResume(sync: DocSync, snap: { text: string; version: number }) {
  if (forkDocResume.upstream || (!sync.inflight && !sync.buffer)) return false;
  return snap.text !== sync.localText.toString();
}
