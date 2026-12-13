import { afterEach, describe, expect, it } from "vitest";
import { ChangeSet } from "@codemirror/state";
import type { TextChange } from "@/platform/ipc";
import { DocSync } from "./DocSync";
import { forkDocResume } from "./forkDocResume";

function apply(text: string, changes: TextChange[]) {
  let out = "";
  let pos = 0;
  for (const c of changes) {
    out += text.slice(pos, c.from) + c.insert;
    pos = c.to;
  }
  return out + text.slice(pos);
}

// A phone deletes "b" from "abc" and the backend commits it, but the phone never learns so: the
// reply is lost at the disconnect (`lostReply`), or the send fails and so does the snapshot after
// it (`failedSend`). The desktop then restores "b". Fork #1122.
async function deleteThenRestore(how: "lostReply" | "failedSend") {
  const server = { text: "abc", version: 0, edits: [] as Array<{ base: number; changes: TextChange[] }> };
  let failSnapshots = how === "failedSend" ? 1 : 0;
  const queue: Array<() => void> = [];
  const transport = {
    edit: (base: number, changes: TextChange[]) =>
      new Promise<number>((resolve, reject) => {
        queue.push(() => {
          server.edits.push({ base, changes });
          server.text = apply(server.text, changes);
          server.version++;
          if (how === "failedSend" && server.edits.length === 1) reject({ kind: "unavailable", message: "lost" });
          else resolve(server.version);
        });
      }),
    snapshot: async () => {
      if (failSnapshots-- > 0) throw new Error("lost");
      return { text: server.text, version: server.version };
    },
  };
  const scheduled: Array<() => void> = [];
  const sync = new DocSync(0, "abc", transport, { applyRemote: () => {}, onError: () => {} }, (fn) =>
    scheduled.push(fn),
  );
  const local = (changes: ChangeSet) => {
    sync.local(changes);
    scheduled.splice(0).forEach((f) => f());
  };
  local(ChangeSet.of([{ from: 1, to: 2 }], 3));
  if (how === "lostReply") sync.pause();
  queue.shift()!();
  await new Promise((r) => setTimeout(r, 0));
  if (how === "failedSend") sync.pause();
  expect(server).toMatchObject({ text: "ac", version: 1 });
  server.text = "abc";
  server.version = 2;
  return { sync, server, queue, local, snap: await transport.snapshot() };
}

async function resumeAndSend(sync: DocSync, queue: Array<() => void>, snap: { text: string; version: number }) {
  sync.resume(snap);
  sync.flush();
  queue.splice(0).forEach((f) => f());
  await Promise.resolve();
}

afterEach(() => {
  forkDocResume.upstream = false;
});

describe("fork #1122: phone resume after an edit whose fate the disconnect hid", () => {
  it.each(["lostReply", "failedSend"] as const)("refuses by default (%s)", async (how) => {
    const { sync, server, queue, snap } = await deleteThenRestore(how);
    expect(sync.canResume(snap, true)).toBe(false);
    expect(queue).toHaveLength(0);
    expect(server).toMatchObject({ text: "abc", version: 2 });
  });

  it.each(["lostReply", "failedSend"] as const)(
    "with upstream's behaviour switched on, deletes the restored text again (%s)",
    async (how) => {
      forkDocResume.upstream = true;
      const { sync, server, queue, snap } = await deleteThenRestore(how);
      expect(sync.canResume(snap, true)).toBe(true);
      await resumeAndSend(sync, queue, snap);
      expect(server.edits.at(-1)).toEqual({ base: 2, changes: [{ from: 1, to: 2, insert: "" }] });
      expect(server).toMatchObject({ text: "ac", version: 3 });
    },
  );

  it("resumes when the phone already holds the backend's text, without sending anything", async () => {
    const { sync, server, queue, local, snap } = await deleteThenRestore("lostReply");
    local(ChangeSet.of([{ from: 1, insert: "b" }], 2));
    expect(sync.canResume(snap, true)).toBe(true);
    await resumeAndSend(sync, queue, snap);
    expect(server.edits).toHaveLength(1);
    expect(server).toMatchObject({ text: "abc", version: 2 });
    expect(sync.idle).toBe(true);
  });

  it("resumes when only the lost edit itself reached the backend", async () => {
    const { sync } = await deleteThenRestore("lostReply");
    expect(sync.canResume({ text: "ac", version: 1 }, true)).toBe(true);
  });
});
