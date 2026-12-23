import { beforeEach, describe, expect, it, vi } from "vitest";

const notify = vi.fn();
const call = vi.fn();
const readClipboardText = vi.fn(async () => "");
const copyText = vi.fn(async (_text: string) => {});

vi.mock("@/workbench/contributions", async (importOriginal) => {
  const real = await importOriginal<typeof import("@/workbench/contributions")>();
  return { ...real, notifications: () => ({ notify: (n: unknown) => notify(n) }) };
});

vi.mock("@/platform/clipboard", async (importOriginal) => {
  const real = await importOriginal<typeof import("@/platform/clipboard")>();
  return { ...real, readClipboardText: () => readClipboardText() };
});

vi.mock("@/ui/selectableText", async (importOriginal) => {
  const real = await importOriginal<typeof import("@/ui/selectableText")>();
  return { ...real, copyText: (text: string) => copyText(text) };
});

vi.mock("@/platform/ipc", async (importOriginal) => {
  const real = await importOriginal<typeof import("@/platform/ipc")>();
  return {
    ...real,
    call: (p: unknown) => call(p),
    commands: { ...real.commands, clipCopy: (_request: number, source: unknown) => ({ source }) },
  };
});

import { IpcError } from "@/platform/ipc";
import { copyClip, pasteClip } from "../clip";

describe("ClipCode notifications use their own group", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    readClipboardText.mockResolvedValue("");
  });

  it("reports an empty clipboard under the clipcode group, not vcs", async () => {
    await pasteClip();
    expect(notify).toHaveBeenCalledWith(
      expect.objectContaining({ group: "clipcode", title: "The clipboard is empty" }),
    );
  });

  it("reports a failed ClipCode copy under the clipcode group", async () => {
    call.mockRejectedValue(new Error("boom"));
    await expect(copyClip({ kind: "files", paths: ["/p/a.txt"] })).resolves.toBe(false);
    expect(notify).toHaveBeenCalledWith(
      expect.objectContaining({ group: "clipcode", level: "warning", title: "ClipCode copy failed" }),
    );
    expect(notify.mock.calls.every(([n]) => (n as { group: string }).group === "clipcode")).toBe(true);
  });

  it("reports a commit without net changes as information, not a failure", async () => {
    const message = "Selected commit introduces no net file changes. Clipboard unchanged.";
    call.mockRejectedValue(new IpcError({ kind: "invalidInput", message, data: { type: "noNetChanges" } }));
    await expect(copyClip({ kind: "commitFiles", repo: "/p", rev: "a", paths: [] })).resolves.toBe(false);
    expect(notify).toHaveBeenCalledTimes(1);
    expect(notify).toHaveBeenCalledWith({ group: "clipcode", level: "info", title: message });
  });

  it("does not estimate the compression of a very large copy", async () => {
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    call.mockResolvedValue({
      text: "x".repeat(8 * 1024 * 1024 + 1),
      ...{ files: 1, mode: "files", nonText: { count: 0 }, notify: true, chars: 1, lines: 1, words: 1, tokens: 1 },
      ...{ skippedUnreadablePaths: [], skippedUnportablePaths: [], skippedSymlinkDirPaths: [] },
    });
    await expect(copyClip({ kind: "files", paths: ["/p/a.txt"] })).resolves.toBe(true);
    // Only the copy itself: the text is not sent back to be measured.
    expect(call).toHaveBeenCalledTimes(1);
    vi.unstubAllGlobals();
  });

  it("reports a clipboard that refuses the text instead of failing silently", async () => {
    const copied = { text: "// file: a.txt\nA\n", files: 1, mode: "files", nonText: { count: 0 }, notify: false };
    call.mockResolvedValue(copied);
    copyText.mockRejectedValueOnce(new Error("OpenClipboard failed"));
    await expect(copyClip({ kind: "files", paths: ["/p/a.txt"] })).resolves.toBe(false);
    expect(notify).toHaveBeenCalledTimes(1);
    expect(notify).toHaveBeenCalledWith(
      expect.objectContaining({ group: "clipcode", level: "warning", title: "Cannot access the clipboard" }),
    );
  });
});
