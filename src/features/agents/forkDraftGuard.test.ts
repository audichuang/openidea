import { expect, it } from "vitest";
import { emptyDraft } from "./composerModel";
import { getContext } from "@/platform/context";
import { draftLostOnReload, trackForkDraftGuard } from "./forkDraftGuard";
import { updateComposer } from "./store";
import { loadSavedComposerDrafts, saveComposerDraftsImmediate } from "./storePersistence";

const draft = (text: string) => ({ ...emptyDraft(), text });
const none = new Map();

it("lets an empty composer hibernate", () => {
  expect(draftLostOnReload({ composers: new Map([["home", draft("  ")]]), queuedEdits: none })).toBe(false);
});

it("counts a short draft storage drops for 50 newer ones", () => {
  const mine = new Map([["taskA", draft("mine")]]);
  saveComposerDraftsImmediate(mine, ["taskA"]);
  expect(loadSavedComposerDrafts().has("taskA")).toBe(true);
  const newer = new Map(Array.from({ length: 50 }, (_, i) => [`newer${i}`, draft("newer")] as const));
  saveComposerDraftsImmediate(newer, [...newer.keys()]);
  expect(loadSavedComposerDrafts().has("taskA")).toBe(false);
  expect(draftLostOnReload({ composers: mine, queuedEdits: none })).toBe(true);
});

it("counts an inline message edit, which storage skips", () => {
  const composers = new Map([["edit:task:3", draft("edited")]]);
  localStorage.clear();
  saveComposerDraftsImmediate(composers, ["edit:task:3"]);
  expect(loadSavedComposerDrafts().size).toBe(0);
  expect(draftLostOnReload({ composers, queuedEdits: none })).toBe(true);
});

it("counts a draft that holds only an attached file", () => {
  const files = [{ path: "/p/a.ts", rel: "a.ts", attached: true }];
  const composers = new Map([["home", { ...emptyDraft(), files }]]);
  expect(draftLostOnReload({ composers, queuedEdits: none })).toBe(true);
});

it("counts a queued message being edited", () => {
  const original = { id: "q1", prompt: { text: "queued", files: [], images: [] } };
  const queuedEdits = new Map([["task", { original, stashed: null }]]);
  expect(draftLostOnReload({ composers: new Map(), queuedEdits } as never)).toBe(true);
});

it("mirrors the store's drafts into the context key until disposed", () => {
  const key = "fork.agentDraftUnsaved";
  const dispose = trackForkDraftGuard();
  try {
    expect(getContext()[key]).toBe(false);
    updateComposer("t", { text: "x" });
    expect(getContext()[key]).toBe(true);
    updateComposer("t", emptyDraft());
    expect(getContext()[key]).toBe(false);
  } finally {
    dispose();
  }
  expect(key in getContext()).toBe(false);
});
