import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ClipPasteFile, ClipPastePreview } from "@/bindings";
import { commands } from "@/platform/ipc";
import { folderRemaps, PastePreviewDialog, remapsAll } from "../clip";
import { DestinationDialog } from "../ClipDestinationDialog";
import { VcsDialogHost } from "../dialogs";

const file = (path: string, action = "create", index = 0, source: string | null = path): ClipPasteFile => ({
  index,
  path,
  source,
  target: `/p/${path}`,
  action,
  reason: null,
  nonText: null,
});

const preview = (id: number, files: ClipPasteFile[], more: Partial<ClipPastePreview> = {}): ClipPastePreview => ({
  id,
  mode: "files",
  destination: "/p",
  files,
  commits: [],
  suggestion: null,
  suggestionFolder: null,
  adjusted: false,
  ...more,
});

beforeEach(() => {
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  vi.spyOn(commands, "clipPastePreviewFile").mockResolvedValue({
    status: "ok",
    data: { incoming: "new\n", current: null, note: null, nonText: null },
  });
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("folderRemaps", () => {
  it("puts the payload under the clicked folder, deletions aside", () => {
    expect(folderRemaps([file("web/src/a.ts"), file("web/old.ts", "delete", 0, null)], "demo", "/p")).toEqual([
      ["web/src/a.ts", "demo/web/src/a.ts"],
    ]);
  });

  it("does not wrap a payload that is already inside the folder", () => {
    const absent = { ...file("docs/gone.md", "skip"), reason: "ALREADY_ABSENT" };
    const dotted = file("web/c.ts", "create", 2, "./web/c.ts");
    expect(folderRemaps([file("web/src/a.ts"), file("web/b.ts", "overwrite"), dotted, absent], "web", "/p")).toEqual(
      [],
    );
    expect(folderRemaps([file("web/a.ts"), file("webapp/b.ts")], "web", "/p")).toEqual([
      ["web/a.ts", "web/web/a.ts"],
      ["webapp/b.ts", "web/webapp/b.ts"],
    ]);
  });

  it("compares a Windows folder without case", () => {
    const upper = { ...file("web/a.ts"), target: "C:\\p\\web\\a.ts" };
    expect(folderRemaps([upper], "Web", "C:\\p")).toEqual([]);
  });

  it("keeps the label of a file that belongs to another project root", () => {
    const ext = { ...file("src/a.ts", "create", 0, "ext/src/a.ts"), target: "/other/ext/src/a.ts" };
    const back = { ...file("src/b.ts", "create", 1, "ext\\src\\b.ts"), target: "/other/ext/src/b.ts" };
    expect(folderRemaps([ext, back], "src", "/p")).toEqual([
      ["ext/src/a.ts", "src/ext/src/a.ts"],
      ["ext\\src\\b.ts", "src/ext/src/b.ts"],
    ]);
  });

  it("does not let an ambiguous deletion wrap files that are inside already", () => {
    const ambiguous = { ...file("old.ts", "skip"), target: null, reason: "AMBIGUOUS_PATH" };
    expect(folderRemaps([file("demo/a.ts"), ambiguous], "demo", "/p")).toEqual([]);
  });

  it("brings a file that resolved into the same folder of another root to the clicked one", () => {
    const elsewhere = { ...file("demo/a.ts"), target: "/other/demo/a.ts" };
    expect(folderRemaps([elsewhere, file("demo/b.ts", "create", 1)], "demo", "/p")).toEqual([
      ["demo/a.ts", "demo/a.ts"],
      ["demo/b.ts", "demo/b.ts"],
    ]);
    // One spelling of the folder, so a later Move All To strips it from every file.
    const windows = [
      { ...file("web/a.ts"), target: "D:\\other\\web\\a.ts" },
      { ...file("web/b.ts", "create", 1), target: "C:\\p\\web\\b.ts" },
    ];
    expect(folderRemaps(windows, "Web", "C:\\p").map(([, to]) => to)).toEqual(["Web/a.ts", "Web/b.ts"]);
  });

  it("moves a file two roots hold to the clicked folder", () => {
    const both = (path: string) => ({ ...file(path, "skip"), target: null, reason: "AMBIGUOUS_PATH" });
    expect(folderRemaps([both("src/x.ts")], "demo", "/p")).toEqual([["src/x.ts", "demo/src/x.ts"]]);
    expect(folderRemaps([both("demo/x.ts")], "demo", "/p")).toEqual([["demo/x.ts", "demo/x.ts"]]);
  });

  it("leaves out a path that climbs, which would refuse the whole paste", () => {
    const climbing = { ...file("../x.ts", "skip"), reason: "UNRESOLVED_PATH" };
    expect(remapsAll([climbing, file("a.ts")], "", "demo")).toEqual([["a.ts", "demo/a.ts"]]);
  });
});

describe("Paste and Restore on a folder", () => {
  const moved = preview(7, [file("demo/web/src/a.ts", "create", 0, "web/src/a.ts"), file("old.ts", "delete", 0, null)]);
  const start = { folder: "demo", remaps: [["web/src/a.ts", "demo/web/src/a.ts"]] as [string, string][] };
  const show = (initial: ClipPastePreview) =>
    render(
      <PastePreviewDialog
        text="payload"
        target={{ dest: "/p", repo: null }}
        initial={initial}
        start={start}
        onClose={() => {}}
      />,
    );

  it("starts there with deletions off, and Reset Destinations goes back to the root", async () => {
    const again = vi
      .spyOn(commands, "clipPastePreview")
      .mockResolvedValue({ status: "ok", data: preview(8, [file("web/src/a.ts")]) });
    show(moved);
    expect(screen.getByText("/p/demo")).toBeTruthy();
    expect(screen.getByRole("checkbox", { name: "Restore old.ts" }).getAttribute("aria-checked")).toBe("false");
    fireEvent.click(screen.getByRole("button", { name: "Reset Destinations" }));
    await waitFor(() => expect(screen.getByText("/p")).toBeTruthy());
    expect(again.mock.calls[0]!.slice(3)).toEqual([false, [], []]);
    expect(screen.queryByRole("button", { name: "Reset Destinations" })).toBeNull();
  });

  it("restores under the suggested folder instead of the clicked one, not below both", async () => {
    const suggestion = { suggestion: '"bbb/web/" instead of "web/"', suggestionFolder: "bbb/web" };
    const again = vi.spyOn(commands, "clipPastePreview").mockResolvedValue({
      status: "ok",
      data: preview(
        8,
        [file("bbb/web/src/a.ts", "create", 0, "web/src/a.ts"), file("bbb/web/old.ts", "delete", 0, null)],
        { ...suggestion, adjusted: true },
      ),
    });
    show({ ...moved, ...suggestion });
    fireEvent.click(screen.getByRole("checkbox", { name: /bbb\/web/ }));
    await waitFor(() => expect(screen.getByText("/p/bbb/web")).toBeTruthy());
    expect(again.mock.calls[0]!.slice(3)).toEqual([true, [], []]);
    // The file is on and the deletion is off.
    const folder = screen.getByRole("checkbox", { name: "Restore the files in bbb/web" });
    expect(folder.getAttribute("aria-checked")).toBe("mixed");
  });

  it("keeps deletions off when nothing had to move, also under the suggestion", async () => {
    const suggestion = { suggestion: 'place everything under "backup/"', suggestionFolder: null };
    vi.spyOn(commands, "clipPastePreview").mockResolvedValue({
      status: "ok",
      data: preview(8, [file("backup/old.ts", "delete", 0, null)], { ...suggestion, adjusted: true }),
    });
    render(
      <PastePreviewDialog
        text="payload"
        target={{ dest: "/p", repo: null }}
        initial={preview(7, [file("demo/a.ts"), file("old.ts", "delete", 0, null)], suggestion)}
        start={{ folder: "", remaps: [] }}
        onClose={() => {}}
      />,
    );
    expect(screen.getByText("/p")).toBeTruthy();
    expect(screen.getByRole("checkbox", { name: "Restore old.ts" }).getAttribute("aria-checked")).toBe("false");
    expect(screen.queryByRole("button", { name: "Reset Destinations" })).toBeNull();
    fireEvent.click(screen.getByRole("checkbox", { name: /place everything/ }));
    const under = await screen.findByRole("checkbox", { name: "Restore the files in backup" });
    expect(under.getAttribute("aria-checked")).toBe("false");
  });

  it("keeps what was unticked by hand off after every change of destination", async () => {
    const files = (at: string) => [
      file(`${at}a.ts`, "create", 0, "a.ts"),
      file(`${at}b.ts`, "create", 1, "b.ts"),
      file(`${at}c.ts`, at === "docs/" ? "overwrite" : "create", 2, "c.ts"),
    ];
    const again = vi.spyOn(commands, "clipPastePreview");
    vi.spyOn(commands, "pathCompletions").mockResolvedValue({ status: "ok", data: [] });
    vi.spyOn(commands, "fsEntryKind").mockResolvedValue({ status: "ok", data: "dir" });
    const apply = vi.spyOn(commands, "clipPasteApply").mockResolvedValue({ status: "ok", data: {} as never });
    render(<VcsDialogHost />);
    render(
      <PastePreviewDialog
        text="payload"
        target={{ dest: "/p", repo: null }}
        initial={preview(7, files("demo/"))}
        start={{ folder: "demo", remaps: ["a.ts", "b.ts", "c.ts"].map((f) => [f, `demo/${f}`]) }}
        onClose={() => {}}
      />,
    );
    fireEvent.mouseDown(screen.getByRole("checkbox", { name: "Restore demo/a.ts" }), { button: 0 });
    again.mockResolvedValue({ status: "ok", data: preview(8, files("docs/")) });
    fireEvent.click(screen.getByRole("button", { name: /Move All To/ }));
    const to = await screen.findByRole<HTMLInputElement>("combobox");
    fireEvent.change(to, { target: { value: "docs" } });
    fireEvent.submit(to.form!);
    await screen.findByText("/p/docs");
    // The new folder is open: what would be overwritten shows without a click.
    const overwritten = screen.getByRole("checkbox", { name: "Restore docs/c.ts" });
    expect(overwritten.getAttribute("aria-checked")).toBe("false");
    again.mockResolvedValue({ status: "ok", data: preview(9, files("")) });
    fireEvent.click(screen.getByRole("button", { name: "Reset Destinations" }));
    await screen.findByText("/p");
    fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    await waitFor(() => expect(apply).toHaveBeenCalled());
    // a.ts stays off; c.ts was off only because it would have overwritten docs/c.ts.
    expect(apply.mock.calls[0]![0]).toMatchObject({ id: 9, uncheckedCreates: [0], overwrite: [] });
  });

  it("keeps deletions off under the suggestion once one was unticked, whatever was ticked again", async () => {
    const suggestion = { suggestion: 'place everything under "backup/"', suggestionFolder: null };
    const deletions = (at: string) => [
      file("a.ts"),
      file(`${at}x.ts`, "delete", 0, null),
      file(`${at}y.ts`, "delete", 1, null),
    ];
    vi.spyOn(commands, "clipPastePreview").mockResolvedValue({
      status: "ok",
      data: preview(8, deletions("backup/"), { ...suggestion, adjusted: true }),
    });
    render(
      <PastePreviewDialog
        text="payload"
        target={{ dest: "/p", repo: null }}
        initial={preview(7, deletions(""), suggestion)}
        onClose={() => {}}
      />,
    );
    const press = (name: string) => fireEvent.mouseDown(screen.getByRole("checkbox", { name }), { button: 0 });
    press("Restore x.ts");
    press("Restore y.ts");
    press("Restore y.ts");
    fireEvent.click(screen.getByRole("checkbox", { name: /place everything/ }));
    const under = await screen.findByRole("checkbox", { name: "Restore the files in backup" });
    expect(under.getAttribute("aria-checked")).toBe("false");
  });

  it("releases the preview when the dialog is cancelled", () => {
    const discard = vi.spyOn(commands, "clipPasteDiscard").mockResolvedValue({ status: "ok", data: null });
    show(moved);
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(discard).toHaveBeenCalledWith(7);
  });

  it("keeps showing the old destination when moving there is refused", async () => {
    const again = vi
      .spyOn(commands, "clipPastePreview")
      .mockResolvedValue({ status: "error", error: { kind: "invalidInput", message: "no", data: null } });
    vi.spyOn(commands, "pathCompletions").mockResolvedValue({ status: "ok", data: [] });
    vi.spyOn(commands, "fsEntryKind").mockResolvedValue({ status: "ok", data: "dir" });
    show(moved);
    render(<VcsDialogHost />);
    fireEvent.click(screen.getByRole("button", { name: /Move All To/ }));
    const to = await screen.findByRole("combobox");
    fireEvent.change(to, { target: { value: "docs" } });
    fireEvent.submit((to as HTMLInputElement).form!);
    await waitFor(() => expect(again).toHaveBeenCalled());
    await waitFor(() =>
      expect(screen.getByRole<HTMLButtonElement>("button", { name: "Restore" }).disabled).toBe(false),
    );
    expect(screen.getByText("/p/demo")).toBeTruthy();
  });
});

describe("Change Destination folder list", () => {
  const FOLDERS: Record<string, { name: string; dir: boolean }[]> = {
    "./": [
      { name: "docs", dir: true },
      { name: "web", dir: true },
      { name: "100%", dir: true },
      { name: "README.md", dir: false },
      { name: " web", dir: true },
      { name: "9:00", dir: true },
      { name: "a\\b", dir: true },
    ],
    "./.": [
      { name: ".git", dir: true },
      { name: ".github", dir: true },
    ],
    "./web/": [{ name: "src", dir: true }],
    "./100%25/": [{ name: "deep", dir: true }],
  };
  let listed: ReturnType<typeof vi.spyOn>;
  const onDone = vi.fn();
  const field = () => screen.getByRole<HTMLInputElement>("combobox");
  const options = () => screen.queryAllByRole("option").map((o) => o.textContent);
  const type = (value: string) => fireEvent.change(field(), { target: { value } });
  const open = async (current = "") => {
    render(<DestinationDialog root="/p" current={current} onDone={onDone} />);
    await waitFor(() => expect(options()).toHaveLength(3));
  };

  beforeEach(() => {
    onDone.mockClear();
    listed = vi
      .spyOn(commands, "pathCompletions")
      .mockImplementation(async (_from, prefix) => ({ status: "ok", data: FOLDERS[prefix] ?? [] }) as never);
    vi.spyOn(commands, "fsEntryKind").mockImplementation(async (path) =>
      ["/p/web", "/p/docs", "/p/web/src"].includes(path)
        ? ({ status: "ok", data: "dir" } as never)
        : ({ status: "error", error: { kind: "notFound", message: "", data: null } } as never),
    );
    vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(240);
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(400);
  });

  it("opens with the first-level folders of the root, whatever folder is set now", async () => {
    await open("web");
    expect(options()).toEqual(["docs", "web", "100%"]);
  });

  it("filters while typing without reading the folder again, and goes one level down on a choice", async () => {
    await open();
    type("w");
    expect(options()).toEqual(["web"]);
    expect(listed).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole("option"));
    expect(field().value).toBe("web/");
    await waitFor(() => expect(options()).toEqual(["src"]));
    expect(onDone).not.toHaveBeenCalled();
  });

  it("chooses with the arrows and Enter, then Enter confirms the path", async () => {
    await open();
    type("we");
    fireEvent.keyDown(field(), { key: "ArrowDown" });
    fireEvent.keyDown(field(), { key: "Enter" });
    expect(field().value).toBe("web/");
    expect(onDone).not.toHaveBeenCalled();
    fireEvent.submit(field().form!);
    expect(onDone).toHaveBeenCalledWith("web");
  });

  it("closes the list on Escape before the dialog", async () => {
    await open();
    fireEvent.keyDown(field(), { key: "ArrowDown" });
    fireEvent.keyDown(field(), { key: "Escape" });
    await waitFor(() => expect(options()).toEqual([]));
    expect(onDone).not.toHaveBeenCalled();
    fireEvent.click(field());
    await waitFor(() => expect(options()).toHaveLength(3));
    // A list opened again has nothing chosen.
    expect(field().getAttribute("aria-activedescendant")).toBeNull();
    fireEvent.keyDown(field(), { key: "Escape" });
    await waitFor(() => expect(options()).toEqual([]));
    fireEvent.keyDown(field(), { key: "Escape" });
    expect(onDone).toHaveBeenCalledWith(null);
  });

  it("ignores the Enter that ends an input method composition", async () => {
    await open();
    fireEvent.keyDown(field(), { key: "ArrowDown" });
    fireEvent.keyDown(field(), { key: "Enter", keyCode: 229 });
    expect(field().value).toBe("");
    expect(onDone).not.toHaveBeenCalled();
  });

  it("says the folder will be created when none matches, and names the root when cleared", async () => {
    await open("web");
    type("nope");
    expect(options()).toEqual([]);
    expect(await screen.findByText("Will create the folder nope")).toBeTruthy();
    type("");
    expect(screen.getByText("Restores in the destination root /p")).toBeTruthy();
    fireEvent.submit(field().form!);
    expect(onDone).toHaveBeenCalledWith("");
  });

  it("lists hidden folders only when asked, never .git, and a name with a percent sign", async () => {
    await open();
    type(".");
    await waitFor(() => expect(options()).toEqual([".github"]));
    type("100%/");
    await waitFor(() => expect(options()).toEqual(["deep"]));
  });

  it("lists nothing for a path outside the destination", async () => {
    await open();
    await act(async () => type("../"));
    expect(options()).toEqual([]);
    expect(listed).toHaveBeenCalledTimes(1);
  });
});
