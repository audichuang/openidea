import { afterEach, describe, expect, it } from "vitest";
import { ChangeSet, Text } from "@codemirror/state";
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

// A phone deletes "b"; the backend commits it but the reply is lost at the disconnect; the
// desktop then restores "b". Fork #1122.
async function lostAckThenRestore() {
  const server = { text: "abc", version: 0, edits: [] as Array<{ base: number; changes: TextChange[] }> };
  const queue: Array<() => void> = [];
  const transport = {
    edit: (base: number, changes: TextChange[]) =>
      new Promise<number>((resolve) => {
        queue.push(() => {
          server.edits.push({ base, changes });
          server.text = apply(server.text, changes);
          resolve(++server.version);
        });
      }),
    snapshot: async () => ({ text: server.text, version: server.version }),
  };
  const scheduled: Array<() => void> = [];
  let view = Text.of(["abc"]);
  const sync = new DocSync(0, "abc", transport, { applyRemote: (cs) => (view = cs.apply(view)) }, (fn) =>
    scheduled.push(fn),
  );
  const del = ChangeSet.of([{ from: 1, to: 2 }], view.length);
  view = del.apply(view);
  sync.local(del);
  scheduled.splice(0).forEach((f) => f());
  sync.pause();
  queue.shift()!();
  await Promise.resolve();
  server.text = "abc";
  server.version = 2;
  return { sync, server, queue, snap: await transport.snapshot() };
}

afterEach(() => {
  forkDocResume.upstream = false;
});

describe("fork #1122: phone resume after a lost reply", () => {
  it("refuses to resume by default instead of resending the committed delete", async () => {
    const { sync, server, queue, snap } = await lostAckThenRestore();
    expect(sync.canResume(snap, true)).toBe(false);
    expect(queue).toHaveLength(0);
    expect(server).toMatchObject({ text: "abc", version: 2 });
  });

  it("with upstream's behaviour switched on, resends the delete over the restore", async () => {
    forkDocResume.upstream = true;
    const { sync, server, queue, snap } = await lostAckThenRestore();
    expect(sync.canResume(snap, true)).toBe(true);
    sync.resume(snap);
    queue.shift()!();
    await Promise.resolve();
    expect(server.edits.map((e) => e.base)).toEqual([0, 2]);
    expect(server).toMatchObject({ text: "ac", version: 3 });
  });

  it("still resumes a reconnect where no other revision came in", async () => {
    const { sync } = await lostAckThenRestore();
    expect(sync.canResume({ text: "ac", version: 1 }, true)).toBe(true);
  });
});
