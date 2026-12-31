import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const notify = vi.fn();
const call = vi.fn();
const cancelRequest = vi.fn(async (_request: number) => undefined);
const copyText = vi.fn(async (_text: string) => undefined);
const discardHeld = vi.fn(async (_held: number[]) => undefined);
const readClipboardText = vi.fn(async () => "");
const openDialog = vi.fn();
let activePath: string | null = null;
let openPaths: string[] = [];

vi.mock("@/workbench/contributions", async (importOriginal) => {
  const real = await importOriginal<typeof import("@/workbench/contributions")>();
  return {
    ...real,
    notifications: () => ({ notify: (n: unknown) => notify(n) }),
    editorService: () => ({ activePath: () => activePath, openPaths: () => openPaths }),
  };
});

vi.mock("../dialogs", async (importOriginal) => {
  const real = await importOriginal<typeof import("../dialogs")>();
  return { ...real, openDialog: (render: unknown) => openDialog(render) };
});

vi.mock("@/ui/selectableText", async (importOriginal) => {
  const real = await importOriginal<typeof import("@/ui/selectableText")>();
  return { ...real, copyText: (t: string) => copyText(t) };
});

vi.mock("@/platform/clipboard", async (importOriginal) => {
  const real = await importOriginal<typeof import("@/platform/clipboard")>();
  return { ...real, readClipboardText: () => readClipboardText() };
});

vi.mock("@/platform/ipc", async (importOriginal) => {
  const real = await importOriginal<typeof import("@/platform/ipc")>();
  return {
    ...real,
    call: (p: unknown) => call(p),
    commands: {
      ...real.commands,
      clipboardWriteClip: (parts: unknown) => ({ parts }),
      clipCopy: (_request: number, source: unknown) => ({ source }),
      clipCopyBranchSeries: (...series: unknown[]) => ({ series }),
      clipCopyCommitsLog: (_request: number, repo: string, revs: string[], over: number | null) => ({
        log: [repo, revs],
        over,
      }),
      clipCopyDiscard: (held: number[]) => discardHeld(held),
      clipCopyRangeLog: (_request: number, ...log: unknown[]) => ({ log: log.slice(0, 3) }),
      clipPastePreview: (...preview: unknown[]) => ({ preview }),
      clipPasteDiscard: (discard: number) => ({ discard }),
      cancelRequest: (request: number) => cancelRequest(request),
      fsEntryKind: (entryKind: string) => ({ entryKind }),
    },
  };
});

import { executeAction, getAction, isActionEnabled } from "@/platform/actions";
import { useProject } from "@/platform/project";
import { setInvokeRoute } from "@/platform/tauriCore";
import { menuGroupItems } from "@/workbench/contributions";
import { branchRestoreNotes, copyBranchSeries, copyClip, copyCommitsLog, copyRangesLog, isBranchSeries } from "../clip";
import { registerClipActions } from "../clipActions";
import { useVcs } from "../store";

it("keeps file actions available when Git is disabled, even with a repository still selected", () => {
  const unregister = registerClipActions();
  try {
    const ctx = { vcsAvailable: true, gitDisabled: true };
    for (const id of ["clip.copyFiles", "clip.paste", "clip.copyOpenTabs"]) {
      expect(isActionEnabled(getAction(id)!, ctx), id).toBe(true);
    }
    for (const id of [
      "clip.copyChanges",
      "clip.copyCommitFiles",
      "clip.copyLogChanges",
      "clip.copyCommits",
      "clip.copyCommitsLog",
      "clip.copyBranchSeries",
      "clip.copyBranchSeriesFull",
      "clip.copyBranchBundle",
      "clip.copyBranchBundleFull",
    ]) {
      expect(isActionEnabled(getAction(id)!, ctx), id).toBe(false);
    }
  } finally {
    unregister();
  }
});

it("copies the selected commits oldest first, one git show per repository", async () => {
  vi.clearAllMocks();
  call.mockImplementation(async (p: { log: [string, string[]] }) => `show ${p.log[0]} ${p.log[1].join()}\n`);
  const commit = (id: string, repo: string) => ({ id, repo }) as never;
  await copyCommitsLog([commit("c3", "/r"), commit("x1", "/other"), commit("a1", "/r")]);
  expect(copyText.mock.calls[0]![0]).toBe("show /r a1,c3\n\nshow /other x1\n");
});

it("has the backend write what it holds, in order with what it returned", async () => {
  vi.clearAllMocks();
  const answers = [{ held: 3 }, "small\n"];
  call.mockImplementation(async (p: object) => ("log" in p ? answers.shift() : null));
  const commit = (id: string, repo: string) => ({ id, repo }) as never;
  await copyCommitsLog([commit("x1", "/other"), commit("a1", "/r")]);
  expect(call.mock.calls.at(-1)![0]).toEqual({
    parts: [
      { text: "", held: 3 },
      { text: "\n", held: null },
      { text: "small\n", held: null },
    ],
  });
  expect(copyText).not.toHaveBeenCalled();
  expect(discardHeld).toHaveBeenCalledWith([3]);
});

it("says when the held text cannot reach the clipboard, and frees it", async () => {
  vi.clearAllMocks();
  const copied = { text: "", held: 5, files: 2, mode: "commits", nonText: { count: 0 }, notify: true };
  call.mockImplementation(async (p: object) => {
    if ("source" in p) return copied;
    throw new Error("OpenClipboard failed");
  });
  expect(await copyClip({ kind: "commits", repo: "/r", tip: "b", selected: ["b"] })).toBe(false);
  expect(notify).toHaveBeenCalledTimes(1);
  expect(notify).toHaveBeenCalledWith(expect.objectContaining({ title: "Cannot access the clipboard" }));
  expect(discardHeld).toHaveBeenCalledWith([5]);
});

it("lets only this computer's own backend hold a text", async () => {
  vi.clearAllMocks();
  const log = async () => {
    call.mockResolvedValue("x");
    await copyCommitsLog([{ id: "a1", repo: "/r" } as never]);
    return call.mock.calls.at(-1)![0].over;
  };
  // A browser has no backend that reaches the clipboard.
  expect(await log()).toBeNull();
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  try {
    expect(await log()).toBe(1024 * 1024);
    setInvokeRoute(() => null);
    expect(await log()).toBeNull();
  } finally {
    setInvokeRoute(null);
    vi.unstubAllGlobals();
  }
});

it("names each repository of a log and diff that spans several", async () => {
  vi.clearAllMocks();
  call.mockImplementation(async (p: { log: string[] }) => `log ${p.log.join()}\n`);
  const range = (repo: string) => ({
    repo,
    base: "refs/heads/develop",
    head: "refs/remotes/origin/release",
    tip: "t1",
  });
  expect(await copyRangesLog([range("/w/api"), range("/w/web")])).toBe(true);
  expect(copyText.mock.calls[0]![0]).toBe(
    "===== api (origin/release -> develop) =====\n\nlog /w/api,refs/heads/develop,t1\n\n" +
      "===== web (origin/release -> develop) =====\n\nlog /w/web,refs/heads/develop,t1\n",
  );
  await copyRangesLog([range("/w/api")]);
  expect(copyText.mock.calls[1]![0]).toBe("log /w/api,refs/heads/develop,t1\n");
});

it("stops a discarded log copy before the next repository and leaves the clipboard alone", async () => {
  vi.clearAllMocks();
  vi.useFakeTimers();
  try {
    let finish = (_: unknown) => {};
    call.mockImplementation(() => new Promise((resolve) => (finish = resolve)));
    const commit = (id: string, repo: string) => ({ id, repo }) as never;
    const copy = copyCommitsLog([commit("c1", "/r"), commit("x1", "/other")]);
    await vi.advanceTimersByTimeAsync(300);
    const dialog = openDialog.mock.calls.at(-1)![0](() => {});
    dialog.props.onClose();
    expect(cancelRequest).toHaveBeenCalledTimes(1);
    finish({ held: 7 });
    await copy;
    // The text the backend holds is freed.
    expect(discardHeld).toHaveBeenCalledWith([7]);
    expect(call).toHaveBeenCalledTimes(1);
    expect(copyText).not.toHaveBeenCalled();
    expect(notify).not.toHaveBeenCalled();
  } finally {
    vi.useRealTimers();
  }
});

describe("ClipCode: Copy to Clipboard without an argument", () => {
  let unregister: () => void;
  beforeEach(() => {
    vi.clearAllMocks();
    activePath = null;
    call.mockResolvedValue({
      text: "x",
      mode: "files",
      files: 1,
      chars: 1,
      lines: 1,
      words: 1,
      tokens: 1,
      notify: false,
      nonText: { count: 0, files: [], overLimitCount: 0, exceedsPayloadCap: false },
      skippedUnreadablePaths: [],
      skippedUnportablePaths: [],
      skippedSymlinkDirPaths: [],
    });
    unregister = registerClipActions();
  });
  afterEach(() => unregister());

  it("copies the focused editor's file", async () => {
    activePath = "/p/a.txt";
    await executeAction("clip.copyFiles");
    // One file copies at once; only a folder or several paths open the picker first.
    await vi.waitFor(() => expect(call).toHaveBeenCalledWith({ entryKind: "/p/a.txt" }));
    await vi.waitFor(() => expect(call).toHaveBeenCalledWith({ source: { kind: "files", paths: ["/p/a.txt"] } }));
  });

  it("prefers the paths it was given", async () => {
    activePath = "/p/a.txt";
    await executeAction("clip.copyFiles", ["/p/b.txt"]);
    await vi.waitFor(() => expect(call).toHaveBeenCalledWith({ source: { kind: "files", paths: ["/p/b.txt"] } }));
  });

  it("says so when there is no file either", async () => {
    await executeAction("clip.copyFiles");
    expect(call).not.toHaveBeenCalled();
    expect(notify).toHaveBeenCalledWith(
      expect.objectContaining({ group: "clipcode", level: "info", title: "No files selected." }),
    );
  });
});

describe("ClipCode in the editor context menu", () => {
  let unregister: () => void;
  beforeEach(() => {
    unregister = registerClipActions();
  });
  afterEach(() => unregister());

  it("offers Copy to Clipboard for the current file and Paste and Restore Files", () => {
    const items = menuGroupItems("editor", { paths: ["/p/a.txt"] });
    expect(items).toEqual([
      { kind: "action", action: "clip.copyFiles", arg: ["/p/a.txt"] },
      { kind: "action", action: "clip.paste" },
      { kind: "separator" },
    ]);
  });

  it("offers nothing for a virtual document", () => {
    expect(menuGroupItems("editor", { paths: ["jar:file:///x.jar!/A.class"] })).toEqual([]);
  });
});

describe("ClipCode: Paste and Restore Files destination", () => {
  let unregister: () => void;
  beforeEach(() => {
    vi.clearAllMocks();
    readClipboardText.mockResolvedValue("// file: repo/src/a.ts\na\n");
    call.mockResolvedValue(null);
    useProject.setState({ project: { name: "m", root: "/m", trusted: true, isGit: false, settings: {} } as never });
    useVcs.setState({ root: "/m/repo", roots: ["/m/repo", "/m/other"], repo: "/m/other" });
    unregister = registerClipActions();
  });
  afterEach(() => {
    unregister();
    useProject.setState({ project: null });
    useVcs.setState({ root: null, roots: [], repo: null });
  });

  it("restores files under the project root and replays commits into the selected repository", async () => {
    await executeAction("clip.paste");
    await vi.waitFor(() =>
      expect(call).toHaveBeenCalledWith({
        preview: ["// file: repo/src/a.ts\na\n", "/m", "/m/other", false, ["/m/repo", "/m/other"], []],
      }),
    );
  });

  it("reads the clipboard at once, while a browser still counts the click", async () => {
    const done = executeAction("clip.paste");
    expect(readClipboardText).toHaveBeenCalledOnce();
    await done;
    await vi.waitFor(() => expect(call).toHaveBeenCalled());
    expect(readClipboardText).toHaveBeenCalledOnce();
  });

  it("starts from the folder it was invoked on, keeping the project root as the destination", async () => {
    const file = { index: 0, path: "repo/src/a.ts", source: "repo/src/a.ts", action: "create", reason: null };
    call.mockResolvedValue({ mode: "files", files: [file] });
    await executeAction("clip.paste", "/m/demo");
    const remaps = [{ from: "repo/src/a.ts", to: "demo/repo/src/a.ts" }];
    await vi.waitFor(() =>
      expect(call).toHaveBeenLastCalledWith({
        preview: [expect.any(String), "/m", "/m/other", false, ["/m/repo", "/m/other"], remaps],
      }),
    );
  });

  it("releases the first preview when planning it in the folder fails", async () => {
    const file = { index: 0, path: "repo/src/a.ts", source: "repo/src/a.ts", action: "create", reason: null };
    call.mockResolvedValueOnce({ id: 3, mode: "files", files: [file] }).mockRejectedValueOnce(new Error("refused"));
    await executeAction("clip.paste", "/m/demo");
    await vi.waitFor(() => expect(call).toHaveBeenLastCalledWith({ discard: 3 }));
    expect(openDialog).not.toHaveBeenCalled();
  });

  it.each(["/m", "/elsewhere/x", "/m/repo"])("previews once, at the root, for %s", async (folder) => {
    const file = { index: 0, path: "repo/src/a.ts", source: "repo/src/a.ts", action: "create", reason: null };
    call.mockResolvedValue({ mode: "files", files: [file] });
    await executeAction("clip.paste", folder);
    await vi.waitFor(() => expect(openDialog).toHaveBeenCalled());
    expect(call.mock.calls.filter(([p]) => p.preview)).toEqual([
      [{ preview: [expect.any(String), "/m", "/m/other", false, ["/m/repo", "/m/other"], []] }],
    ]);
  });
});

describe("ClipCode: Copy to Clipboard from a non-filesystem editor", () => {
  let unregister: () => void;
  beforeEach(() => {
    vi.clearAllMocks();
    call.mockResolvedValue({
      text: "x",
      mode: "files",
      files: 1,
      chars: 1,
      lines: 1,
      words: 1,
      tokens: 1,
      notify: false,
      nonText: { count: 0, files: [], overLimitCount: 0, exceedsPayloadCap: false },
      skippedUnreadablePaths: [],
      skippedUnportablePaths: [],
      skippedSymlinkDirPaths: [],
    });
    unregister = registerClipActions();
  });
  afterEach(() => unregister());

  it("says no files selected instead of copying a virtual document path", async () => {
    activePath = "jdt://contents/rt.jar/java.lang/String.class";
    await executeAction("clip.copyFiles");
    expect(call).not.toHaveBeenCalled();
    expect(notify).toHaveBeenCalledWith(
      expect.objectContaining({ group: "clipcode", level: "info", title: "No files selected." }),
    );
  });

  it("copies only filesystem paths among the open tabs", async () => {
    openPaths = ["/p/a.txt", "jdt://contents/String.class"];
    await executeAction("clip.copyOpenTabs");
    await vi.waitFor(() => expect(call).toHaveBeenCalledWith({ source: { kind: "files", paths: ["/p/a.txt"] } }));
    openPaths = [];
  });
});

describe("ClipCode: Copy to Clipboard with unreadable entries", () => {
  beforeEach(() => vi.clearAllMocks());

  it("counts and names the unreadable paths in the notice", async () => {
    call.mockResolvedValue({
      text: "x",
      mode: "files",
      files: 1,
      chars: 1,
      lines: 1,
      words: 1,
      tokens: 1,
      notify: true,
      skippedUnreadable: 3,
      nonText: { count: 0, files: [], overLimitCount: 0, exceedsPayloadCap: false },
      skippedUnreadablePaths: ["mix/dangling", "mix/locked.txt", "mix/locked_dir"],
      skippedUnportablePaths: [],
      skippedSymlinkDirPaths: [],
    });
    await expect(copyClip({ kind: "files", paths: ["/p/mix"] })).resolves.toBe(true);
    expect(notify).toHaveBeenCalledWith(
      expect.objectContaining({
        title: expect.stringContaining("Skipped (non-text file or unreadable): 3."),
        body: expect.stringContaining("Unreadable: mix/dangling, mix/locked.txt, mix/locked_dir"),
      }),
    );
  });
});

it("takes only git format-patch text for branch commits", () => {
  const id = "0123456789abcdef0123456789abcdef01234567";
  expect(isBranchSeries(`From ${id} Mon Sep 17 00:00:00 2001\nFrom: A <a@b.c>`)).toBe(true);
  expect(isBranchSeries(`From ${id} Mon Sep 17 00:00:00 2001\r\nFrom: A <a@b.c>`)).toBe(true);
  expect(isBranchSeries("From abcdef0 here is what I found")).toBe(false);
});

it("says what copied branch commits do not carry", async () => {
  const series = { text: "x", commits: 2, base: null, cut: [], lossy: [], flattened: false, squashed: false };
  notify.mockClear();
  call.mockResolvedValueOnce(series);
  await copyBranchSeries("topic", true);
  expect(notify.mock.calls[0]![0].body).toBeUndefined();
  call.mockResolvedValueOnce({ ...series, flattened: true });
  await copyBranchSeries("topic", true);
  expect(notify.mock.calls[1]![0].body).toBe(
    "Merges become a straight line of commits when restored; the final files are the same.",
  );
  call.mockResolvedValueOnce({ ...series, cut: ["1234abcd"], lossy: ["5678abcd"], squashed: true });
  await copyBranchSeries("topic", true);
  const { body } = notify.mock.calls[2]![0];
  for (const said of ["each merge", "1234abcd", "5678abcd"]) expect(body).toContain(said);
});

it("says what a restored text leaves open", () => {
  const whole = { branch: "b", commits: 3, maybeMissing: 0, openEnd: false, unnumbered: false };
  expect(branchRestoreNotes(whole)).toEqual([]);
  const notes = branchRestoreNotes({ ...whole, maybeMissing: 2, openEnd: true, unnumbered: true });
  expect(notes).toHaveLength(3);
  expect(notes[0]).toContain("from 3");
  expect(notes[0]).toContain("the 2 commits before");
});
