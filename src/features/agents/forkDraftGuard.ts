import { clearContext, setContext } from "@/platform/context";
import { useAgents } from "./store";

type DraftState = Pick<ReturnType<typeof useAgents.getState>, "composers" | "queuedEdits">;

/**
 * A draft a page reload (hibernation) can lose that upstream's `unsentAgentImages` (images only)
 * does not cover: composer storage is one key shared by every desktop window and rewritten whole by
 * each, skips inline message edits, keeps 50 drafts and long text not at all, and swallows a failed
 * write; a queued message being edited exists only in memory. So any non-empty draft counts.
 */
export const draftLostOnReload = (s: DraftState) =>
  s.queuedEdits.size > 0 || [...s.composers.values()].some((d) => d.text.trim() || d.files.length);

/** fork (#1157): keeps the tab awake (`installHibernationGuard`) while `draftLostOnReload` holds. */
export function trackForkDraftGuard(): () => void {
  const sync = () => setContext("fork.agentDraftUnsaved", draftLostOnReload(useAgents.getState()));
  sync();
  const off = useAgents.subscribe((s, prev) => {
    if (s.composers !== prev.composers || s.queuedEdits !== prev.queuedEdits) sync();
  });
  return () => {
    off();
    clearContext("fork.agentDraftUnsaved");
  };
}
