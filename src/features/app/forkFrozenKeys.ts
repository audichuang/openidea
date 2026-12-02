/**
 * Fork: while a closing window waits frozen, a window capture listener swallows every key, as before
 * the rebase onto upstream main 9443517d1. Upstream's `freezeInput` (#7428) only suspends keymap
 * dispatch, so a Dialog left open still runs its default button on an Enter aimed at the body
 * (`Dialog.tsx` takes those). Tests flip it to cover upstream.
 */
export const forkFrozenKeys = { upstream: false };
