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
  let failSnapshots = lost === "failedSend" ? 1 : 0;
  const queue: Array<() => void> = [];
  const transport = {
    edit: (base: number, changes: TextChange[]) =>
      new Promise<number>((resolve, reject) => {
        queue.push(() => {
          server.edits.push({ base, changes });
          if (base !== server.version) return reject({ kind: "outOfSync", message: "base" });
          server.text = apply(server.text, changes);
          server.version++;
          if (lost === "failedSend" && server.edits.length === 1) reject({ kind: "unavailable", message: "lost" });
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
  return { sync, server, local, desktop, resume };
}

afterEach(() => {
  forkDocResume.upstream = false;
});

// The desktop restored "b" (version 2), or the host restarted after the desktop restored and saved
// it, and reopened the document from disk at version 0.
const restores = [
  ["lostReply", 2],
  ["failedSend", 2],
  ["lostReply", 0],
] as const;

describe("fork #1122: phone resume with edits the disconnect left unacknowledged", () => {
  it.each(restores)("refuses by default (%s, restored at version %i)", async (lost, version) => {
    const { server, desktop, resume } = await disconnect(lost);
    expect(server).toMatchObject({ text: "ac", version: 1 });
    desktop("abc", version);
    expect(await resume()).toBe(false);
    expect(server.edits.map((e) => e.base)).toEqual([0]);
    expect(server.text).toBe("abc");
  });

  it.each(restores)(
    "with upstream's behaviour switched on, deletes the restored text again (%s, restored at version %i)",
    async (lost, version) => {
      forkDocResume.upstream = true;
      const { server, desktop, resume } = await disconnect(lost);
      desktop("abc", version);
      expect(await resume()).toBe(true);
      expect(server.edits).toEqual([
        { base: 0, changes: [{ from: 1, to: 2, insert: "" }] },
        { base: version, changes: [{ from: 1, to: 2, insert: "" }] },
      ]);
      expect(server.text).toBe("ac");
    },
  );

  it("refuses typing made while offline once the backend's text differs", async () => {
    const { server, local, desktop, resume } = await disconnect("none");
    local(ChangeSet.of([{ from: 0, insert: "X" }], 3));
    desktop("abcZ", 1);
    expect(await resume()).toBe(false);
    expect(server.edits).toEqual([]);
  });

  it("resumes when the phone already holds the backend's text, without sending anything", async () => {
    const { sync, server, local, desktop, resume } = await disconnect("lostReply");
    local(ChangeSet.of([{ from: 1, insert: "b" }], 2));
    desktop("abc", 2);
    expect(await resume()).toBe(true);
    expect(server.edits).toHaveLength(1);
    expect(server).toMatchObject({ text: "abc", version: 2 });
    expect(sync.idle).toBe(true);
  });

  it("resumes a document with nothing unacknowledged and takes the desktop's edits", async () => {
    const { sync, server, desktop, resume } = await disconnect("none");
    desktop("abcZ", 1);
    expect(await resume()).toBe(true);
    expect(server.edits).toEqual([]);
    expect(sync.localText.toString()).toBe("abcZ");
    expect(sync.idle).toBe(true);
  });
});
