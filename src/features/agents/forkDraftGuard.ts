import { clearContext, setContext } from "@/platform/context";
import { useAgents } from "./store";
import { MAX_SAVED_DRAFT_CHARS } from "./storePersistence";

type DraftState = Pick<ReturnType<typeof useAgents.getState>, "composers" | "queuedEdits">;

/**
 * What a page reload loses beyond upstream's `unsentAgentImages`: a draft over the storage cap,
 * and a queued message being edited (unqueued from the backend, with the draft it set aside).
 */
export const draftLostOnReload = (s: DraftState) =>
  s.queuedEdits.size > 0 || [...s.composers.values()].some((d) => d.text.length > MAX_SAVED_DRAFT_CHARS);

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
