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
  suggestionFolder: null,
  adjusted: false,
});

const commitsPreview = (id: number): ClipPastePreview => ({
  id,
  mode: "commits",
  destination: "/p",
  files: [],
  commits: [
    {
      message: "change a",
      authorName: "t",
      authorEmail: "t@t",
      authorDate: "2026-12-16T00:00:00Z",
      files: [
        {
          path: "a.ts",
          oldPath: null,
          change: "MODIFIED",
          action: "WRITE",
          overwrites: true,
          reason: null,
          nonTextSize: null,
        },
      ],
      refused: null,
    },
  ],
  suggestion: null,
  suggestionFolder: null,
  adjusted: false,
});

const stale = (reason: string) => ({
  status: "error" as const,
  error: { kind: "invalidInput" as const, message: `stale destination in '/p': ${reason}`, data: null },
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

describe("Paste and Restore under a suggested folder", () => {
  beforeEach(() => vi.stubGlobal("__TAURI_INTERNALS__", {}));
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("starts Move All To from the folder the suggestion put the paste in", async () => {
    const suggested = (adjusted: boolean): ClipPastePreview => ({
      ...preview(adjusted ? 8 : 7),
      suggestion: '"bbb/ddd/repo-1/" instead of "aaa/ccc/repo-1/"',
      suggestionFolder: "bbb/ddd/repo-1",
      adjusted,
    });
    const again = vi.spyOn(commands, "clipPastePreview").mockResolvedValue({ status: "ok", data: suggested(true) });
    render(
      <PastePreviewDialog
        text="payload"
        target={{ dest: "/p", repo: null }}
        initial={suggested(false)}
        onClose={() => {}}
      />,
    );

    expect(screen.getByText("/p")).toBeTruthy();
    fireEvent.click(screen.getByRole("checkbox", { name: /bbb\/ddd\/repo-1/ }));
    await waitFor(() => expect(again).toHaveBeenCalledTimes(1));
    expect(again.mock.calls[0]![3]).toBe(true);
    await waitFor(() => expect(screen.getByText("/p/bbb/ddd/repo-1")).toBeTruthy());
  });
});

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
        body: expect.stringContaining("was modified externally after preview"),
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
    expect(notify).toHaveBeenCalledTimes(1);
  });

  it("keeps deletions and the creates the user left out unchecked in the refreshed preview", async () => {
    const files = [
      file("a.ts", "create", 0),
      file("b.ts", "create", 1),
      file("c.ts", "overwrite", 2),
      file("local.txt", "delete", 0),
      file("old.txt", "delete", 1),
    ];
    const apply = vi
      .spyOn(commands, "clipPasteApply")
      .mockResolvedValueOnce(stale("target file 'local.txt' was modified externally after preview"))
      .mockResolvedValueOnce({ status: "ok", data: restored });
    vi.spyOn(commands, "clipPastePreview").mockResolvedValue({ status: "ok", data: { ...preview(8), files } });
    render(
      <PastePreviewDialog
        text="payload"
        target={{ dest: "/p", repo: null }}
        initial={{ ...preview(7), files }}
        onClose={() => {}}
      />,
    );
    fireEvent.mouseDown(screen.getByRole("checkbox", { name: "Restore b.ts" }), { button: 0 });
    fireEvent.mouseDown(screen.getByRole("checkbox", { name: "Restore local.txt" }), { button: 0 });
    fireEvent.mouseDown(screen.getByRole("checkbox", { name: "Restore c.ts" }), { button: 0 });
    fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    await waitFor(() => expect(apply).toHaveBeenCalledTimes(1));
    expect(apply.mock.calls[0]![0]).toMatchObject({ overwrite: [2], uncheckedCreates: [1], uncheckedDeletes: [0] });
    await waitFor(() => expect(screen.getByRole("button", { name: "Restore" }).hasAttribute("disabled")).toBe(false));
    expect(screen.getByRole("checkbox", { name: "Restore local.txt" }).getAttribute("aria-checked")).toBe("false");
    // A deletion the user had chosen is confirmed again against the disk, as overwrites are.
    expect(screen.getByRole("checkbox", { name: "Restore old.txt" }).getAttribute("aria-checked")).toBe("false");
    expect(screen.getByRole("checkbox", { name: "Restore a.ts" }).getAttribute("aria-checked")).toBe("true");
    // So is an overwrite the user had chosen: the file on disk is not what they saw.
    expect(screen.getByRole("checkbox", { name: "Restore c.ts" }).getAttribute("aria-checked")).toBe("false");

    fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    await waitFor(() => expect(apply).toHaveBeenCalledTimes(2));
    expect(apply.mock.calls[1]![0]).toMatchObject({
      id: 8,
      overwrite: [],
      uncheckedCreates: [1, 2],
      uncheckedDeletes: [0, 1],
    });
  });

  it("asks again before replaying commits over existing files", async () => {
    const apply = vi
      .spyOn(commands, "clipPasteApply")
      .mockResolvedValueOnce(stale("HEAD branch/ref changed from refs/heads/main to refs/heads/side"));
    vi.spyOn(commands, "clipPastePreview").mockResolvedValue({ status: "ok", data: commitsPreview(8) });
    render(
      <PastePreviewDialog
        text="payload"
        target={{ dest: "/p", repo: "/p" }}
        initial={commitsPreview(7)}
        onClose={() => {}}
      />,
    );
    fireEvent.click(screen.getByRole("checkbox", { name: "Overwrite 1 existing files" }));
    fireEvent.click(screen.getByRole("button", { name: "Replay Commits" }));
    await waitFor(() => expect(apply).toHaveBeenCalledTimes(1));
    expect(apply.mock.calls[0]![0].overwriteExisting).toBe(true);
    await waitFor(() =>
      expect(screen.getByRole("checkbox", { name: "Overwrite 1 existing files" }).getAttribute("aria-checked")).toBe(
        "false",
      ),
    );
    expect(screen.getByRole("button", { name: "Replay Commits" }).hasAttribute("disabled")).toBe(true);
    // The reason the backend gave (here a branch switch) is shown, not only "changed on disk".
    expect(notify).toHaveBeenCalledWith(
      expect.objectContaining({ body: expect.stringContaining("HEAD branch/ref changed") }),
    );
  });

  it("reports a failure once when the preview cannot be made again either", async () => {
    vi.spyOn(commands, "clipPasteApply").mockResolvedValueOnce({
      status: "error",
      error: { kind: "invalidInput", message: "Git integration is disabled", data: null },
    });
    vi.spyOn(commands, "clipPastePreview").mockResolvedValue({
      status: "error",
      error: { kind: "invalidInput", message: "Git integration is disabled", data: null },
    });
    const onClose = vi.fn();
    render(
      <PastePreviewDialog text="payload" target={{ dest: "/p", repo: null }} initial={preview(7)} onClose={onClose} />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    await waitFor(() => expect(onClose).toHaveBeenCalled());
    expect(notify).toHaveBeenCalledTimes(1);
    expect(notify).toHaveBeenCalledWith(
      expect.objectContaining({ group: "clipcode", level: "error", title: "Paste failed" }),
    );
  });

  it("keeps a left-out write out when it turns from an overwrite into a create, and tells same paths in two roots apart", async () => {
    const at = (path: string, action: string, index: number, target: string) => ({
      ...file(path, action, index),
      target,
    });
    const before = [
      file("a.ts", "create", 0),
      file("b.ts", "overwrite", 1),
      at("x.ts", "create", 2, "/one/x.ts"),
      at("x.ts", "create", 3, "/two/x.ts"),
    ];
    // The branch switched: b.ts is gone from the destination, so the refreshed preview creates it.
    const after = [
      file("a.ts", "create", 0),
      file("b.ts", "create", 1),
      at("x.ts", "create", 2, "/one/x.ts"),
      at("x.ts", "create", 3, "/two/x.ts"),
    ];
    const apply = vi
      .spyOn(commands, "clipPasteApply")
      .mockResolvedValueOnce(stale("HEAD branch/ref changed from refs/heads/main to refs/heads/side"))
      .mockResolvedValueOnce({ status: "ok", data: restored });
    vi.spyOn(commands, "clipPastePreview").mockResolvedValue({ status: "ok", data: { ...preview(8), files: after } });
    render(
      <PastePreviewDialog
        text="payload"
        target={{ dest: "/p", repo: null }}
        initial={{ ...preview(7), files: before }}
        onClose={() => {}}
      />,
    );
    // b.ts, an overwrite, starts unchecked: the user leaves it out.
    fireEvent.mouseDown(screen.getAllByRole("checkbox", { name: "Restore x.ts" })[0]!, { button: 0 });
    fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    await waitFor(() => expect(apply).toHaveBeenCalledTimes(1));
    expect(apply.mock.calls[0]![0]).toMatchObject({ uncheckedCreates: [1, 2] });
    await waitFor(() => expect(screen.getByRole("button", { name: "Restore" }).hasAttribute("disabled")).toBe(false));
    fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    await waitFor(() => expect(apply).toHaveBeenCalledTimes(2));
    expect(apply.mock.calls[1]![0]).toMatchObject({ id: 8, uncheckedCreates: [1, 2] });
  });

  it("asks again for a write the refresh sends to another root", async () => {
    const at = (path: string, action: string, index: number, target: string) => ({
      ...file(path, action, index),
      target,
    });
    // x.ts existed only in the second root /c; the branch switch removed it, so it now lands in /p.
    const before = [file("a.ts", "create", 0), at("x.ts", "overwrite", 1, "/c/x.ts")];
    const after = [file("a.ts", "create", 0), at("x.ts", "create", 1, "/p/x.ts")];
    const apply = vi
      .spyOn(commands, "clipPasteApply")
      .mockResolvedValueOnce(stale("HEAD branch/ref changed from refs/heads/main to refs/heads/side"))
      .mockResolvedValueOnce({ status: "ok", data: restored });
    vi.spyOn(commands, "clipPastePreview").mockResolvedValue({ status: "ok", data: { ...preview(8), files: after } });
    render(
      <PastePreviewDialog
        text="payload"
        target={{ dest: "/p", repo: null }}
        initial={{ ...preview(7), files: before }}
        onClose={() => {}}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    await waitFor(() => expect(apply).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(screen.getByRole("button", { name: "Restore" }).hasAttribute("disabled")).toBe(false));
    fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    await waitFor(() => expect(apply).toHaveBeenCalledTimes(2));
    expect(apply.mock.calls[1]![0]).toMatchObject({ id: 8, uncheckedCreates: [1] });
  });
  it("leaves a skipped row out of the refreshed checks even when a checked create shares its index", async () => {
    // A skipped absolute path keeps index 0, as the first create does: their row keys match.
    const before = [file("a.ts", "create", 0), { ...file("/abs/x.ts", "skip", 0), target: null }];
    const after = [file("a.ts", "create", 0), { ...file("x.ts", "create", 1), target: "/abs/x.ts" }];
    const apply = vi
      .spyOn(commands, "clipPasteApply")
      .mockResolvedValueOnce(stale("HEAD branch/ref changed from refs/heads/main to refs/heads/side"));
    vi.spyOn(commands, "clipPastePreview").mockResolvedValue({ status: "ok", data: { ...preview(8), files: after } });
    render(
      <PastePreviewDialog
        text="payload"
        target={{ dest: "/p", repo: null }}
        initial={{ ...preview(7), files: before }}
        onClose={() => {}}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    await waitFor(() => expect(apply).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(screen.getByRole("button", { name: "Restore" }).hasAttribute("disabled")).toBe(false));
    expect(screen.getByRole("checkbox", { name: "Restore a.ts" }).getAttribute("aria-checked")).toBe("true");
    expect(screen.getByRole("checkbox", { name: "Restore x.ts" }).getAttribute("aria-checked")).toBe("false");
  });
});
