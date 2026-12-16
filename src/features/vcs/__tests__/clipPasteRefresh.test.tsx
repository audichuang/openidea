import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ClipPasteFile, ClipPastePreview, ClipPasteResult } from "@/bindings";

const notify = vi.fn();
vi.mock("@/workbench/contributions", async (importOriginal) => {
  const real = await importOriginal<typeof import("@/workbench/contributions")>();
  return { ...real, notifications: () => ({ notify: (n: unknown) => notify(n) }) };
});

import { commands } from "@/platform/ipc";
import { PastePreviewDialog } from "../clip";

const file = (path: string, action: string, index: number): ClipPasteFile => ({
  index,
  path,
  source: null,
  target: `/p/${path}`,
  action,
  reason: null,
  nonText: null,
});

const preview = (id: number): ClipPastePreview => ({
  id,
  mode: "files",
  destination: "/p",
  files: [file("a.ts", "create", 0)],
  commits: [],
  suggestion: null,
  adjusted: false,
});

const restored: ClipPasteResult = {
  created: 1,
  overwritten: 0,
  deleted: 0,
  skipped: 0,
  commits: [],
  errors: [],
  notCreated: [],
  unchanged: 0,
  corruptNonText: [],
};

describe("Paste and Restore after a target changed on disk", () => {
  beforeEach(() => {
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    notify.mockClear();
    vi.spyOn(commands, "clipPastePreviewFile").mockResolvedValue({
      status: "ok",
      data: { incoming: "new\n", current: null, note: null, nonText: null },
    });
  });
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("previews again from disk and restores with the new preview, keeping the dialog open", async () => {
    const stale = "stale destination in '/p': target file 'a.ts' was modified externally after preview";
    const apply = vi
      .spyOn(commands, "clipPasteApply")
      .mockResolvedValueOnce({ status: "error", error: { kind: "invalidInput", message: stale, data: null } })
      .mockResolvedValueOnce({ status: "ok", data: restored });
    const again = vi.spyOn(commands, "clipPastePreview").mockResolvedValue({ status: "ok", data: preview(8) });
    const onClose = vi.fn();
    render(
      <PastePreviewDialog text="payload" target={{ dest: "/p", repo: null }} initial={preview(7)} onClose={onClose} />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    await waitFor(() => expect(again).toHaveBeenCalledTimes(1));
    expect(again.mock.calls[0]![0]).toBe("payload");
    await waitFor(() => expect(screen.getByRole("button", { name: "Restore" }).hasAttribute("disabled")).toBe(false));
    expect(onClose).not.toHaveBeenCalled();
    expect(notify).toHaveBeenCalledWith(
      expect.objectContaining({
        group: "clipcode",
        level: "warning",
        title: "The target files changed on disk. The preview was refreshed.",
      }),
    );

    fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    await waitFor(() => expect(apply).toHaveBeenCalledTimes(2));
    expect(apply.mock.calls[0]![0].id).toBe(7);
    expect(apply.mock.calls[1]![0].id).toBe(8);
    await waitFor(() => expect(onClose).toHaveBeenCalled());
  });

  it("previews again after any other failure too: the backend dropped the old preview", async () => {
    vi.spyOn(commands, "clipPasteApply").mockResolvedValueOnce({
      status: "error",
      error: { kind: "invalidInput", message: "unsafe path", data: null },
    });
    const again = vi.spyOn(commands, "clipPastePreview").mockResolvedValue({ status: "ok", data: preview(9) });
    const onClose = vi.fn();
    render(
      <PastePreviewDialog text="payload" target={{ dest: "/p", repo: null }} initial={preview(7)} onClose={onClose} />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    await waitFor(() => expect(again).toHaveBeenCalledTimes(1));
    expect(notify).toHaveBeenCalledWith(
      expect.objectContaining({ group: "clipcode", level: "error", title: "Paste failed" }),
    );
    expect(onClose).not.toHaveBeenCalled();
  });

  it("closes when the payload can no longer be previewed", async () => {
    vi.spyOn(commands, "clipPasteApply").mockResolvedValueOnce({
      status: "error",
      error: { kind: "invalidInput", message: "stale destination in '/p': Git index changed", data: null },
    });
    vi.spyOn(commands, "clipPastePreview").mockResolvedValue({
      status: "error",
      error: { kind: "invalidInput", message: "nothing to paste", data: null },
    });
    const onClose = vi.fn();
    render(
      <PastePreviewDialog text="payload" target={{ dest: "/p", repo: null }} initial={preview(7)} onClose={onClose} />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    await waitFor(() => expect(onClose).toHaveBeenCalled());
  });
});
