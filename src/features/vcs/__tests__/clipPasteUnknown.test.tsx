import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ClipPastePreview } from "@/bindings";

const notify = vi.fn();
vi.mock("@/workbench/contributions", async (importOriginal) => {
  const real = await importOriginal<typeof import("@/workbench/contributions")>();
  return { ...real, notifications: () => ({ notify: (n: unknown) => notify(n) }) };
});

import { commands } from "@/platform/ipc";
import webBridge from "@/platform/webBridge.ts?raw";
import { PastePreviewDialog, wrappedInFence } from "../clip";

const commits: ClipPastePreview = {
  id: 7,
  mode: "commits",
  destination: "/p",
  files: [],
  commits: [
    { message: "change a", authorName: "t", authorEmail: "t@t", authorDate: "2026-12-16", files: [], refused: null },
  ],
  suggestion: null,
  suggestionFolder: null,
  adjusted: false,
};
const files: ClipPastePreview = {
  ...commits,
  mode: "files",
  files: [{ index: 0, path: "a.ts", source: null, target: "/p/a.ts", action: "create", reason: null, nonText: null }],
  commits: [],
};

const open = (initial: ClipPastePreview, text = "payload") => {
  const onClose = vi.fn();
  render(<PastePreviewDialog text={text} target={{ dest: "/p", repo: null }} initial={initial} onClose={onClose} />);
  return onClose;
};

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

describe("a paste whose answer was lost with the connection", () => {
  const LOST = ["Connection to OpenIDEA server closed", "Session opened in another browser tab"];
  const lost = (message: string) =>
    vi
      .spyOn(commands, "clipPasteApply")
      .mockResolvedValue({ status: "error", error: { kind: "io", message, data: null } });

  it("uses the messages the web bridge sends", () => {
    for (const message of LOST) expect(webBridge).toContain(`rejectAllPending("${message}")`);
  });

  it.each(LOST)("says the result is unknown: %s", async (message) => {
    lost(message);
    const again = vi.spyOn(commands, "clipPastePreview");
    const onClose = open(commits);
    fireEvent.click(screen.getByRole("button", { name: "Replay Commits" }));
    await waitFor(() => expect(onClose).toHaveBeenCalled());
    // No fresh preview: confirming it would create the same commits twice.
    expect(again).not.toHaveBeenCalled();
    expect(notify).toHaveBeenCalledTimes(1);
    expect(notify).toHaveBeenCalledWith(
      expect.objectContaining({
        level: "warning",
        title: "Paste result unknown",
        body: expect.stringContaining("Check the Git log"),
      }),
    );
  });

  it("points at the files after a file paste", async () => {
    lost(LOST[0]!);
    const onClose = open(files);
    fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    await waitFor(() => expect(onClose).toHaveBeenCalled());
    expect(notify.mock.calls[0]![0]).toMatchObject({ body: expect.stringContaining("Check the files") });
  });

  // The remote host's message also covers a request that was never sent.
  it.each(["Not connected to OpenIDEA server", "Lost the connection to box"])(
    "still reports as failed: %s",
    async (m) => {
      lost(m);
      vi.spyOn(commands, "clipPastePreview").mockResolvedValue({ status: "ok", data: commits });
      open(commits);
      fireEvent.click(screen.getByRole("button", { name: "Replay Commits" }));
      await waitFor(() => expect(notify).toHaveBeenCalledWith(expect.objectContaining({ title: "Paste failed" })));
    },
  );
});

describe("a payload wrapped in a Markdown code block", () => {
  const payload = "// file: a.ts\nlet a;\n";

  it.each([
    ["```\n" + payload + "```", true],
    ["\n```ts\r\n" + payload + "```\r\n", true],
    [payload, false],
    // A Markdown file at the end of the payload may close a block of its own.
    ["// file: a.md\n```\ncode\n```\n", false],
    ["```\n" + payload, false],
    ["```", false],
  ])("%j → %s", (text, wrapped) => expect(wrappedInFence(text)).toBe(wrapped));

  it("is pointed out in the preview, which stays as it is", () => {
    open(files, "```\n" + payload + "```");
    expect(screen.getByRole("note").textContent).toContain("Markdown code block");
    expect(screen.getByRole("button", { name: "Restore" }).hasAttribute("disabled")).toBe(false);
  });

  it("is not mentioned otherwise", () => {
    open(files, payload);
    expect(screen.queryByRole("note")).toBeNull();
  });
});
