import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { ClipScanNode } from "@/bindings";
import { commands } from "@/platform/ipc";
import { openCopyPicker } from "../ClipCopyPicker";
import { VcsDialogHost } from "../dialogs";

const node = (path: string, children?: ClipScanNode[]): ClipScanNode => ({
  path,
  name: path.slice(path.lastIndexOf("/") + 1),
  dir: !!children,
  size: 10,
  files: children ? children.length : 1,
  tokens: 1,
  excluded: null,
  flag: null,
  collapsed: false,
  children: children ?? [],
});

const roots = [
  node("/p/a", [node("/p/a/sub", [node("/p/a/sub/x.ts")]), node("/p/a/y.ts")]),
  node("/p/b", [node("/p/b/x.ts")]),
];

/** aria-expanded of every folder row shown. */
const folderRows = () =>
  screen
    .getAllByRole("treeitem")
    .map((row) => row.getAttribute("aria-expanded"))
    .filter((v) => v !== null);

async function openPicker() {
  vi.spyOn(commands, "clipCopyScan").mockResolvedValue({ status: "ok", data: roots });
  render(<VcsDialogHost />);
  void openCopyPicker(["/p/a", "/p/b"]);
  await screen.findByText("sub");
}

afterEach(() => {
  // The dialog stack outlives a render: close the picker so the next test opens the only one.
  fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  cleanup();
  vi.restoreAllMocks();
});

describe("copy picker Expand all / Collapse all", () => {
  it("opens every folder, then closes every folder", async () => {
    await openPicker();
    expect(folderRows()).toEqual(["true", "false", "true"]);
    fireEvent.click(screen.getByRole("button", { name: "Expand all" }));
    expect(folderRows()).toEqual(["true", "true", "true"]);
    fireEvent.click(screen.getByRole("button", { name: "Collapse all" }));
    expect(folderRows()).toEqual(["false", "false"]);
    expect(screen.queryByText("y.ts")).toBeNull();
  });

  it("closes the folders a filter opened", async () => {
    await openPicker();
    fireEvent.change(screen.getByLabelText("Filter files to copy"), { target: { value: "x.ts" } });
    expect(folderRows()).toEqual(["true", "true", "true"]);
    fireEvent.click(screen.getByRole("button", { name: "Collapse all" }));
    expect(folderRows()).toEqual(["false", "false"]);
    fireEvent.click(screen.getByRole("button", { name: "Expand all" }));
    expect(folderRows()).toEqual(["true", "true", "true"]);
  });
});
