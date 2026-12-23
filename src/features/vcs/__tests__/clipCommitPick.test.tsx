import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { ClipCopySource, ClipScanNode } from "@/bindings";
import { commands } from "@/platform/ipc";
import { copyCommitsPicked } from "../clip";
import { VcsDialogHost } from "../dialogs";

vi.mock("@/ui/selectableText", async (importOriginal) => {
  const real = await importOriginal<typeof import("@/ui/selectableText")>();
  return { ...real, copyText: async () => undefined };
});

const node = (path: string, children?: ClipScanNode[]): ClipScanNode => ({
  path,
  name: path.slice(path.lastIndexOf("/") + 1),
  dir: !!children,
  size: 10,
  files: children ? children.reduce((n, c) => n + c.files, 0) : 1,
  tokens: 1,
  excluded: null,
  flag: null,
  collapsed: false,
  children: children ?? [],
});

const source: ClipCopySource = { kind: "commits", repo: "/r", tip: "b", selected: ["b", "a"] };
const copied = vi.fn<(source: ClipCopySource) => void>();
const scan = (tree: ClipScanNode) =>
  vi.spyOn(commands, "clipCopyScanCommits").mockResolvedValue({ status: "ok", data: tree });

beforeEach(() => {
  copied.mockClear();
  vi.spyOn(commands, "clipCopy").mockImplementation(async (_request, s) => {
    copied(s);
    return { status: "error", error: { kind: "internal", message: "stop here" } } as never;
  });
  render(<VcsDialogHost />);
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const two = () => node("/r", [node("/r/src", [node("/r/src/x.ts")]), node("/r/y.ts")]);

it("copies without a path filter when every file stays ticked", async () => {
  scan(two());
  const done = copyCommitsPicked(source);
  // Folders start open, so every file the commits touch is in view.
  await screen.findByText("x.ts");
  fireEvent.click(screen.getByRole("button", { name: /^Copy/ }));
  await done;
  expect(copied.mock.calls).toEqual([[{ ...source, paths: [] }]]);
});

it("copies only the ticked files", async () => {
  scan(two());
  const done = copyCommitsPicked(source);
  await screen.findByText("y.ts");
  fireEvent.mouseDown(screen.getByRole("checkbox", { name: /y\.ts/ }));
  fireEvent.click(screen.getByRole("button", { name: /^Copy/ }));
  await done;
  expect(copied.mock.calls).toEqual([[{ ...source, paths: ["/r/src"] }]]);
});

it("copies nothing when the picker is cancelled", async () => {
  scan(two());
  const done = copyCommitsPicked(source);
  await screen.findByText("y.ts");
  fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  expect(await done).toBe(false);
  expect(copied).not.toHaveBeenCalled();
});

it("stops a compression estimate when the picker closes", async () => {
  // The estimate is offered in the desktop app only.
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  vi.mocked(commands.clipCopy).mockReturnValue(new Promise(() => {}));
  const cancel = vi.spyOn(commands, "cancelRequest").mockResolvedValue(null as never);
  scan(two());
  const done = copyCommitsPicked(source);
  fireEvent.click(await screen.findByRole("button", { name: "Estimate compression" }));
  fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  await done;
  expect(cancel).toHaveBeenCalledWith(vi.mocked(commands.clipCopy).mock.calls[0]![0]);
});

it("copies one file at once, and opens nothing for a refused selection", async () => {
  scan(node("/r", [node("/r/y.ts")]));
  await copyCommitsPicked(source);
  expect(copied.mock.calls).toEqual([[source]]);
  copied.mockClear();
  vi.spyOn(commands, "clipCopyScanCommits").mockResolvedValue({
    status: "error",
    error: { kind: "invalid", message: "commits are not contiguous" },
  } as never);
  expect(await copyCommitsPicked(source)).toBe(false);
  expect(copied).not.toHaveBeenCalled();
  expect(screen.queryByRole("dialog")).toBeNull();
});
