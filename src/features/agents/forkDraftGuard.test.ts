import { afterEach, expect, it } from "vitest";
import { emptyDraft } from "./composerModel";
import { draftLostOnReload } from "./forkDraftGuard";
import { saveComposerDraftsImmediate, loadSavedComposerDrafts, MAX_SAVED_DRAFT_CHARS } from "./storePersistence";
import { useAgents } from "./store";

afterEach(() => useAgents.setState({ composers: new Map(), queuedEdits: new Map() }));

const draft = (text: string) => ({ ...emptyDraft(), text });

it("leaves a draft that storage keeps to upstream's guard", () => {
  const composers = new Map([["home", draft("short")]]);
  saveComposerDraftsImmediate(composers);
  expect(loadSavedComposerDrafts().get("home")?.text).toBe("short");
  expect(draftLostOnReload({ composers, queuedEdits: new Map() })).toBe(false);
});

it("counts a draft longer than storage keeps", () => {
  const long = "x".repeat(MAX_SAVED_DRAFT_CHARS + 1);
  const composers = new Map([["home", draft(long)]]);
  saveComposerDraftsImmediate(composers);
  expect(loadSavedComposerDrafts().has("home")).toBe(false);
  expect(draftLostOnReload({ composers, queuedEdits: new Map() })).toBe(true);
});

it("counts a queued message being edited", () => {
  const original = { id: "q1", prompt: { text: "queued", files: [], images: [] } };
  const queuedEdits = new Map([["task", { original, stashed: draft("set aside") }]]);
  expect(draftLostOnReload({ composers: new Map(), queuedEdits } as never)).toBe(true);
});
