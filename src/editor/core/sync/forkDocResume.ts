import type { ChangeSet, Text } from "@codemirror/state";

/**
 * Fork #1122: upstream's in-place phone reconnect (upstream PR 9953) resends an edit whose reply
 * was lost when the snapshot text equals the confirmed text, even after later revisions (another
 * window restored what the edit removed), and wipes that restore. Off by default: such a resume is
 * refused and goes through upstream's "Cannot safely resume document". Drop once upstream checks
 * the version there too.
 */
export const forkDocResume = { upstream: false };

export function forkUncertainResume(
  inflight: ChangeSet | null,
  stale: boolean,
  base: number,
  confirmed: Text,
  snap: { text: string; version: number },
) {
  return (
    !forkDocResume.upstream &&
    !!inflight &&
    !stale &&
    snap.version > base + 1 &&
    inflight.apply(confirmed).toString() !== snap.text
  );
}
