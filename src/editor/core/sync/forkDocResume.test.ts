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

type Lost = "lostReply" | "failedSend" | "none";

// A phone deletes "b" from "abc" and loses the connection. `lostReply`: the backend commits it and
// the reply is lost. `failedSend`: the backend commits it, the send fails and so does the snapshot
// after it, so the delete is folded back into the buffer. `none`: nothing was being sent. Fork #1122.
async function disconnect(lost: Lost) {
  const server = { text: "abc", version: 0, edits: [] as Array<{ base: number; changes: TextChange[] }> };
  const sent: number[] = [];
  let failSnapshots = lost === "failedSend" ? 1 : 0;
  const queue: Array<() => void> = [];
  const transport = {
    edit: (base: number, changes: TextChange[]) => {
      sent.push(base);
      return new Promise<number>((resolve, reject) => {
        queue.push(() => {
          server.edits.push({ base, changes });
          if (base !== server.version) return reject({ kind: "outOfSync", message: "base" });
          server.text = apply(server.text, changes);
          server.version++;
          if (lost === "failedSend" && server.edits.length === 1) reject({ kind: "unavailable", message: "lost" });
          else resolve(server.version);
        });
      });
    },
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
  if (lost !== "none") local(ChangeSet.of([{ from: 1, to: 2 }], 3));
  if (lost === "lostReply") sync.pause();
  if (lost !== "none") queue.shift()!();
  await new Promise((r) => setTimeout(r, 0));
  if (lost !== "lostReply") sync.pause();
  if (lost === "failedSend") expect(sync.inflight).toBeNull();
  const desktop = (text: string, version: number) => {
    server.text = text;
    server.version = version;
  };
  const resume = async () => {
    const snap = await transport.snapshot();
    if (!sync.canResume(snap, true)) return false;
    sync.resume(snap);
    sync.flush();
    queue.splice(0).forEach((f) => f());
    await Promise.resolve();
    return true;
  };
  return { sync, server, sent, queue, local, desktop, resume };
}

afterEach(() => {
  forkDocResume.upstream = false;
});

// The desktop restored "b" (version 2), or the host restarted after the desktop restored and saved
// it and reopened the document from disk at version 0; `typedBack`: the phone also typed "b" back
// while offline, so its text equals the backend's.
const restores = [
  ["lostReply", 2, false],
  ["failedSend", 2, false],
  ["lostReply", 0, false],
  ["lostReply", 0, true],
] as const;

describe("fork #1122: phone resume with edits the disconnect left unacknowledged", () => {
  it.each(restores)("refuses by default (%s, restored at version %i, typed back %s)", async (lost, version, back) => {
    const { server, sent, queue, local, desktop, resume } = await disconnect(lost);
    expect(server).toMatchObject({ text: "ac", version: 1 });
    if (back) local(ChangeSet.of([{ from: 1, insert: "b" }], 2));
    desktop("abc", version);
    expect(await resume()).toBe(false);
    expect(sent).toEqual([0]);
    expect(queue).toEqual([]);
    expect(server).toMatchObject({ text: "abc", version });
  });

  it.each(restores)(
    "with upstream's behaviour switched on, deletes the restored text again (%s, restored at version %i, typed back %s)",
    async (lost, version, back) => {
      forkDocResume.upstream = true;
      const { server, local, desktop, resume } = await disconnect(lost);
      if (back) local(ChangeSet.of([{ from: 1, insert: "b" }], 2));
      desktop("abc", version);
      expect(await resume()).toBe(true);
      expect(server.edits[1]).toEqual({ base: version, changes: [{ from: 1, to: 2, insert: "" }] });
      if (!back) expect(server).toMatchObject({ text: "ac", version: version + 1 });
    },
  );

  it("refuses typing made while offline", async () => {
    const { sent, local, desktop, resume } = await disconnect("none");
    local(ChangeSet.of([{ from: 0, insert: "X" }], 3));
    desktop("abcZ", 1);
    expect(await resume()).toBe(false);
    expect(sent).toEqual([]);
  });

  it.each([
    ["unchanged", "abc", 0],
    ["changed", "abcZ", 1],
  ] as const)(
    "resumes after typing undone while offline, backend %s, without sending anything",
    async (_, text, version) => {
      const { sync, server, sent, local, desktop, resume } = await disconnect("none");
      local(ChangeSet.of([{ from: 1, insert: "X" }], 3));
      local(ChangeSet.of([{ from: 1, to: 2 }], 4));
      expect(sync.buffer?.empty).toBe(true);
      desktop(text, version);
      expect(await resume()).toBe(true);
      expect(sent).toEqual([]);
      expect(server).toMatchObject({ text, version });
      expect(sync.localText.toString()).toBe(text);
      expect(sync.buffer).toBeNull();
      expect(sync.idle).toBe(true);
    },
  );

  it("resumes a document with nothing unacknowledged and takes the desktop's edits", async () => {
    const { sync, server, sent, desktop, resume } = await disconnect("none");
    desktop("abcZ", 1);
    expect(await resume()).toBe(true);
    expect(sent).toEqual([]);
    expect(server).toMatchObject({ text: "abcZ", version: 1 });
    expect(sync.localText.toString()).toBe("abcZ");
    expect(sync.idle).toBe(true);
  });
});
