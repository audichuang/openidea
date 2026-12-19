import { expect, it } from "vitest";
import { emptyDraft } from "./composerModel";
import { draftLostOnReload } from "./forkDraftGuard";
import { loadSavedComposerDrafts, saveComposerDraftsImmediate } from "./storePersistence";

const draft = (text: string) => ({ ...emptyDraft(), text });
const none = new Map();

it("lets an empty composer hibernate", () => {
  expect(draftLostOnReload({ composers: new Map([["home", draft("  ")]]), queuedEdits: none })).toBe(false);
});

it("counts a short draft another window's save overwrites", () => {
  const mine = new Map([["taskA", draft("mine")]]);
  saveComposerDraftsImmediate(mine);
  saveComposerDraftsImmediate(new Map([["taskB", draft("theirs")]]));
  expect(loadSavedComposerDrafts().has("taskA")).toBe(false);
  expect(draftLostOnReload({ composers: mine, queuedEdits: none })).toBe(true);
});

it("counts an inline message edit, which storage skips", () => {
  const composers = new Map([["edit:task:3", draft("edited")]]);
  saveComposerDraftsImmediate(composers);
  expect(loadSavedComposerDrafts().size).toBe(0);
  expect(draftLostOnReload({ composers, queuedEdits: none })).toBe(true);
});

it("counts a queued message being edited", () => {
  const original = { id: "q1", prompt: { text: "queued", files: [], images: [] } };
  const queuedEdits = new Map([["task", { original, stashed: null }]]);
  expect(draftLostOnReload({ composers: new Map(), queuedEdits } as never)).toBe(true);
});
