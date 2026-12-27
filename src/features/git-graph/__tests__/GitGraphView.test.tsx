import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { Branch, ChangedFile, Commit } from "@/bindings";
import type { EditorInput } from "@/workbench/contributions";
import type { MenuItem } from "@/ui";

const { scrollToIndex } = vi.hoisted(() => ({ scrollToIndex: vi.fn() }));
vi.mock("@tanstack/react-virtual", () => ({
  useVirtualizer: ({ count }: { count: number }) => ({
    getTotalSize: () => count * 24,
    getVirtualItems: () => Array.from({ length: count }, (_, index) => ({ index, start: index * 24, key: index })),
    scrollToIndex,
    measure: () => {},
    measureElement: () => {},
  }),
}));

const vcsLog = vi.fn();
const vcsBranches = vi.fn();
const vcsTags = vi.fn();
const vcsCommitFiles = vi.fn();
const graphTree = vi.fn();
const vcsMergeBase = vi.fn();
const vcsDiffRevisions = vi.fn();
const graphRevCounts = vi.fn();
const graphStashes = vi.fn();
const graphWorkingState = vi.fn();
const graphReflog = vi.fn();
const graphAuthorStats = vi.fn();
const popStash = vi.fn();
vi.mock("@/platform/ipc", async (importOriginal) => {
  const real = await importOriginal<typeof import("@/platform/ipc")>();
  return {
    ...real,
    commands: {
      ...real.commands,
      vcsLog: (repo: string, q: unknown) => vcsLog(repo, q),
      vcsBranches: (repo: string) => vcsBranches(repo),
      vcsTags: (repo: string) => vcsTags(repo),
      vcsCommitFiles: (repo: string, id: string) => vcsCommitFiles(repo, id),
      graphTree: (repo: string, rev: string) => graphTree(repo, rev),
      vcsMergeBase: (repo: string, a: string, b: string) => vcsMergeBase(repo, a, b),
      vcsDiffRevisions: (repo: string, from: string, to: string) => vcsDiffRevisions(repo, from, to),
      graphRevCounts: (repo: string, base: string, head: string) => graphRevCounts(repo, base, head),
      vcsRemotes: () => Promise.resolve({ status: "ok", data: [] }),
      graphStashes: (repo: string) => graphStashes(repo),
      graphWorkingState: (repo: string) => graphWorkingState(repo),
      graphReflog: (repo: string) => graphReflog(repo),
      graphAuthorStats: (repo: string) => graphAuthorStats(repo),
      graphBisectState: () =>
        Promise.resolve({ status: "ok", data: { active: false, current: null, culprit: null, output: "" } }),
    },
  };
});

const showContextMenu = vi.fn();
vi.mock("@/ui", async (importOriginal) => {
  const real = await importOriginal<typeof import("@/ui")>();
  return { ...real, showContextMenu: (at: unknown, items: MenuItem[]) => showContextMenu(at, items) };
});

import {
  provideGitGraphBridge,
  type GitGraphBridge,
  type GitGraphRepoState,
  type GraphBranchFilterProps,
  type GraphDiffNavigation,
  type GraphLaneRow,
  type GraphRevisionSide,
} from "@/workbench/gitGraphBridge";
import { GitGraphEditor } from "../GitGraphView";
import { findMatches, logBranches } from "../data";
import { defaultPrRefs } from "../PrView";
import { registerActions } from "@/platform/actions";
import { provideNotificationService, useContributions } from "@/workbench/contributions";
import { initialGraphView, useGraphView } from "../viewState";
import { SELECTION_DELAY } from "../panels";

const REPO = "/repo";
const ok = <T,>(data: T) => Promise.resolve({ status: "ok" as const, data });

const commit = (id: string, parents: string[], opts: Partial<Commit> = {}): Commit => ({
  id: id.padEnd(40, "0"),
  shortId: id.padEnd(8, "0"),
  parents: parents.map((p) => p.padEnd(40, "0")),
  author: "Ann",
  email: "ann@example.com",
  timeMs: 1_700_000_000_000,
  summary: `subject ${id}`,
  message: `subject ${id}\n\nbody ${id}`,
  refs: [],
  ...opts,
});

const branch = (name: string, opts: Partial<Branch> = {}): Branch => ({
  name,
  remote: false,
  current: false,
  upstream: null,
  ahead: 0,
  behind: 0,
  lastCommitMs: 0,
  ...opts,
});

let state: GitGraphRepoState;
const listeners = new Set<() => void>();
const bridge = {
  state: () => state,
  subscribe: (fn: () => void) => {
    listeners.add(fn);
    return () => listeners.delete(fn);
  },
  layout: (commits: readonly { id: string }[]) => ({
    rows: commits.map(() => ({ lane: 0, color: 0, up: [], down: [], width: 1 })),
    state: { _layout: null },
  }),
  present: <T,>(rows: readonly T[]) => [...rows],
  // Through `layout`, which tests spy on to count layouts.
  presenter:
    () =>
    (commits: readonly { id: string }[]): GraphLaneRow[] =>
      bridge.layout(commits).rows,
  laneColor: () => "var(--accent)",
  repoColor: () => null,
  refLabels: (refs: readonly string[]) =>
    refs.map((r) =>
      r === "HEAD"
        ? { kind: "head" as const, name: "HEAD" }
        : r.startsWith("tag: ")
          ? { kind: "tag" as const, name: r.slice(5) }
          : { kind: (r.includes("/") ? "remote" : "local") as "remote" | "local", name: r },
    ),
  commitMenu: vi.fn(async () => [{ label: "Commit Item" }] as MenuItem[]),
  branchMenu: vi.fn(async () => [{ label: "Branch Item" }] as MenuItem[]),
  tagMenu: vi.fn(async () => [{ label: "Tag Item" }] as MenuItem[]),
  BranchFilterPopup: vi.fn((p: GraphBranchFilterProps) => (
    <div role="dialog" aria-label="Branch filter">
      {p.branches.map((b) => (
        <button key={b.name} type="button" onClick={() => p.onSelect(b.name)}>
          {`pick ${b.name}`}
        </button>
      ))}
      <button type="button" onClick={() => p.onSelectMany(["HEAD", "origin/main"])}>
        pick many
      </button>
    </div>
  )),
  filesMenu: vi.fn(async () => [{ label: "File Item" }] as MenuItem[]),
  openDiff: vi.fn(async () => {}),
  openRevisionFile: vi.fn(async () => {}),
  revisionDiffInput: vi.fn(
    (
      _repo: string,
      from: GraphRevisionSide,
      to: GraphRevisionSide,
      file: ChangedFile,
      _nav?: GraphDiffNavigation,
    ): EditorInput => ({
      kind: "diff",
      key: `${from.rev}:${to.rev}:${file.path}`,
      data: { from, to, file },
    }),
  ),
  openRevisionDiff: vi.fn(async () => {}),
  copyRange: vi.fn(async () => true),
  copyRanges: vi.fn(async (_ranges: unknown[]) => true),
  copyRangesLog: vi.fn(async (_ranges: unknown[]) => true),
  stashMenu: vi.fn(() => [{ label: "Apply" }, { label: "Pop", run: popStash }] as MenuItem[]),
  controlOperation: vi.fn(async () => {}),
  resolveConflicts: vi.fn(async () => {}),
  stashChanges: vi.fn(),
  rollback: vi.fn(),
  showLog: vi.fn(async () => {}),
  mergeIntoCurrent: vi.fn(async () => {}),
  rebaseCurrentOnto: vi.fn(async () => {}),
  runOp: <T,>(_title: string, fn: () => Promise<T>): Promise<T | undefined> => fn(),
  confirm: vi.fn(async () => true),
  prompt: vi.fn(async () => null),
} satisfies GitGraphBridge;

let withdraw: () => void;

beforeEach(() => {
  localStorage.clear();
  state = {
    roots: [REPO],
    repo: REPO,
    heads: { [REPO]: { head: "main", headCommit: "a".padEnd(40, "0") } },
    operations: {},
    version: 0,
  };
  vcsLog.mockImplementation(() =>
    ok([
      commit("a", ["b"], { refs: ["HEAD", "main", "origin/main"] }),
      commit("b", ["c"], { refs: ["tag: v1"] }),
      commit("c", [], { author: "Bob", summary: "initial import", message: "initial import" }),
    ]),
  );
  vcsBranches.mockImplementation(() =>
    ok([branch("main", { current: true }), branch("origin/main", { remote: true })]),
  );
  vcsTags.mockImplementation(() => ok(["v1"]));
  vcsCommitFiles.mockImplementation(() => ok([{ path: "src/app.ts", kind: "modified", oldPath: null }]));
  graphTree.mockImplementation(() => ok([{ path: "src/app.ts", kind: "blob", size: 12 }]));
  graphStashes.mockImplementation(() => ok([]));
  graphReflog.mockImplementation(() =>
    ok([{ selector: "HEAD@{0}", id: "a".padEnd(40, "0"), action: "commit: subject a", timeMs: 1 }]),
  );
  graphAuthorStats.mockImplementation(() => ok([{ name: "Ann", email: "ann@example.com", commits: 3 }]));
  graphWorkingState.mockImplementation(() => ok({ staged: 0, unstaged: 0, untracked: 0, conflicted: 0, files: 0 }));
  withdraw = provideGitGraphBridge(bridge);
  useGraphView.setState(initialGraphView());
});

afterEach(() => {
  withdraw();
  vi.clearAllMocks();
  listeners.clear();
});

const rowOf = (text: string) =>
  within(screen.getByRole("grid", { name: "Commits" }))
    .getByText(text)
    .closest('[role="row"]') as HTMLElement;

describe("Git Graph view", () => {
  it("shows every commit with its references, date, author and hash", async () => {
    render(<GitGraphEditor />);
    await screen.findByText("subject a");
    expect(screen.getByText("initial import")).toBeTruthy();
    expect(screen.getByRole("button", { name: "main" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "origin/main" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "v1" })).toBeTruthy();
    expect(screen.getByText("Bob")).toBeTruthy();
    expect(screen.getByText("c0000000")).toBeTruthy();
    // Every branch: no branch list sent to the log.
    expect(vcsLog).toHaveBeenCalledWith(REPO, expect.objectContaining({ branches: [], order: "topo", skip: 0 }));
  });

  it("shows the selected commit's message and files and opens a diff", async () => {
    render(<GitGraphEditor />);
    await screen.findByText("subject a");
    fireEvent.click(rowOf("subject a"));
    expect(await screen.findByText("body a")).toBeTruthy();
    const file = await screen.findByText("app.ts");
    expect(vcsCommitFiles).toHaveBeenCalledWith(REPO, "a".padEnd(40, "0"));
    fireEvent.click(file);
    expect(bridge.openDiff).toHaveBeenCalledWith(
      expect.objectContaining({ id: "a".padEnd(40, "0"), repo: REPO }),
      expect.any(Array),
      0,
      true,
    );
    fireEvent.contextMenu(file);
    await waitFor(() => expect(showContextMenu).toHaveBeenCalledWith(expect.anything(), [{ label: "File Item" }]));
  });

  it("keeps the selection when the tab is hidden and shown again", async () => {
    const first = render(<GitGraphEditor />);
    await screen.findByText("subject a");
    fireEvent.click(rowOf("subject b"));
    first.unmount();
    render(<GitGraphEditor />);
    await screen.findByText("subject a");
    expect(rowOf("subject b").getAttribute("aria-selected")).toBe("true");
    expect(await screen.findByText("body b")).toBeTruthy();
  });

  const selectedRows = () =>
    screen.getAllByRole("row", { selected: true }).map((r) => r.dataset.entry!.replace(/0+$/, ""));

  it("extends a Shift selection from the row still selected after a visit to the PR view", async () => {
    render(<GitGraphEditor />);
    await screen.findByText("subject a");
    const visitPr = async () => {
      fireEvent.click(screen.getByRole("tab", { name: "PR" }));
      expect(screen.queryByRole("grid", { name: "Commits" })).toBeNull();
      fireEvent.click(screen.getByRole("tab", { name: "Graph" }));
      expect(await screen.findByRole("grid", { name: "Commits" })).toBeTruthy();
    };
    fireEvent.click(rowOf("subject a"));
    await visitPr();
    fireEvent.click(rowOf("initial import"), { shiftKey: true });
    expect(selectedRows()).toEqual(["a", "b", "c"]);

    // The range still starts at the row first clicked, not at its last one.
    await visitPr();
    fireEvent.click(rowOf("subject b"), { shiftKey: true });
    expect(selectedRows()).toEqual(["a", "b"]);

    // Chosen elsewhere (a parent link, a search match): the row shown selected is where Shift starts.
    act(() => useGraphView.setState({ selection: { repo: REPO, ids: ["b".padEnd(40, "0")] } }));
    fireEvent.keyDown(screen.getByRole("grid", { name: "Commits" }), { key: "ArrowDown", shiftKey: true });
    expect(selectedRows()).toEqual(["b", "c"]);

    // Upwards the range keeps growing too: the keys go on from its moving end, not its last row.
    act(() => useGraphView.setState({ selection: { repo: REPO, ids: ["c".padEnd(40, "0")] } }));
    const grid = screen.getByRole("grid", { name: "Commits" });
    fireEvent.keyDown(grid, { key: "ArrowUp", shiftKey: true });
    fireEvent.keyDown(grid, { key: "ArrowUp", shiftKey: true });
    expect(selectedRows()).toEqual(["a", "b", "c"]);
  });

  it("moves the keys on from a row still selected when the last one reached was deselected or filtered out", async () => {
    render(<GitGraphEditor />);
    await screen.findByText("subject a");
    const grid = screen.getByRole("grid", { name: "Commits" });
    fireEvent.click(rowOf("subject b"));
    fireEvent.click(rowOf("subject a"), { metaKey: true });
    fireEvent.click(rowOf("subject a"), { metaKey: true });
    fireEvent.keyDown(grid, { key: "ArrowDown" });
    expect(selectedRows()).toEqual(["c"]);

    fireEvent.click(rowOf("subject b"), { shiftKey: true });
    vcsLog.mockImplementation(() => ok([commit("d", ["a"]), commit("a", ["c"]), commit("c", [])]));
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await screen.findByText("subject d");
    fireEvent.keyDown(grid, { key: "ArrowUp", shiftKey: true });
    expect(selectedRows()).toEqual(["a", "c"]);

    // The range's last row is filtered out: the keys go on from the one still listed.
    fireEvent.click(rowOf("subject d"));
    fireEvent.click(rowOf("subject a"), { shiftKey: true });
    vcsLog.mockImplementation(() => ok([commit("e", ["d"]), commit("d", ["c"]), commit("c", [])]));
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await screen.findByText("subject e");
    fireEvent.keyDown(grid, { key: "ArrowDown", shiftKey: true });
    expect(selectedRows()).toEqual(["d", "c"]);
  });

  it("does not start a Shift selection at a deselected row", async () => {
    render(<GitGraphEditor />);
    await screen.findByText("subject a");
    fireEvent.click(rowOf("initial import"));
    fireEvent.click(rowOf("initial import"), { metaKey: true });
    fireEvent.click(rowOf("subject a"), { shiftKey: true });
    expect(selectedRows()).toEqual(["a"]);
  });

  it("selects one row on Shift+click when a reload dropped the row the range would start at", async () => {
    render(<GitGraphEditor />);
    await screen.findByText("subject a");
    fireEvent.click(rowOf("subject a"));
    vcsLog.mockImplementation(() =>
      ok([commit("d", ["b"], { refs: ["HEAD", "main"] }), commit("b", ["c"]), commit("c", [])]),
    );
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await screen.findByText("subject d");
    fireEvent.click(rowOf("subject c"), { shiftKey: true });
    expect(selectedRows()).toEqual(["c"]);
  });

  it("re-renders neither the toolbar nor the graph cells when the selection changes", async () => {
    // The toolbar paints the repository swatch (shown with two roots) and every graph cell its lane colours on each render.
    state = { ...state, roots: [REPO, "/other"] };
    const repoColor = vi.spyOn(bridge, "repoColor");
    const laneColor = vi.spyOn(bridge, "laneColor");
    render(<GitGraphEditor />);
    await screen.findByText("subject a");
    fireEvent.click(rowOf("subject a"));
    expect(await screen.findByText("body a")).toBeTruthy();
    expect(repoColor).toHaveBeenCalled();
    expect(laneColor).toHaveBeenCalled();
    repoColor.mockClear();
    laneColor.mockClear();
    fireEvent.click(rowOf("subject b"));
    expect(await screen.findByText("body b")).toBeTruthy();
    expect(rowOf("subject b").getAttribute("aria-selected")).toBe("true");
    expect(repoColor).not.toHaveBeenCalled();
    expect(laneColor).not.toHaveBeenCalled();
  });

  it("opens the commit menu for the selection", async () => {
    render(<GitGraphEditor />);
    await screen.findByText("subject a");
    fireEvent.click(rowOf("subject a"));
    fireEvent.click(rowOf("subject b"), { metaKey: true });
    fireEvent.contextMenu(rowOf("subject b"));
    await waitFor(() => expect(bridge.commitMenu).toHaveBeenCalled());
    const [target, selection] = bridge.commitMenu.mock.calls[0] as unknown as [Commit, Commit[]];
    expect(target.summary).toBe("subject b");
    expect(selection.map((c) => c.summary)).toEqual(["subject a", "subject b"]);
    expect(screen.getByText("2 commits selected")).toBeTruthy();
  });

  it("opens branch and tag menus from the reference labels", async () => {
    render(<GitGraphEditor />);
    fireEvent.click(await screen.findByRole("button", { name: "origin/main" }));
    await waitFor(() =>
      expect(bridge.branchMenu).toHaveBeenCalledWith(
        expect.objectContaining({ name: "origin/main", remote: true }),
        REPO,
      ),
    );
    fireEvent.click(screen.getByRole("button", { name: "v1" }));
    await waitFor(() => expect(bridge.tagMenu).toHaveBeenCalledWith("v1", REPO));
  });

  it("filters branches through the vcs feature's branch filter popup", async () => {
    render(<GitGraphEditor />);
    await screen.findByText("subject a");
    const button = screen.getByRole("button", { name: "Branches" });
    expect(screen.queryByRole("dialog", { name: "Branch filter" })).toBeNull();
    fireEvent.click(button);
    await screen.findByRole("dialog", { name: "Branch filter" });
    // A second click closes it, as the Git Log's filter button does.
    fireEvent.click(button);
    expect(screen.queryByRole("dialog", { name: "Branch filter" })).toBeNull();
    fireEvent.click(button);
    await screen.findByRole("dialog", { name: "Branch filter" });
    expect(bridge.BranchFilterPopup).toHaveBeenLastCalledWith(
      expect.objectContaining({ repo: REPO, selected: [], anchor: button }),
      undefined,
    );
    fireEvent.click(screen.getByRole("button", { name: "pick main" }));
    expect(useGraphView.getState().branchFilter).toEqual({ [REPO]: ["main"] });
    expect(screen.queryByRole("dialog", { name: "Branch filter" })).toBeNull();
    // Picking a selected branch again takes it out of the filter.
    fireEvent.click(button);
    fireEvent.click(await screen.findByRole("button", { name: "pick main" }));
    expect(useGraphView.getState().branchFilter[REPO]).toEqual([]);
    fireEvent.click(button);
    fireEvent.click(await screen.findByRole("button", { name: "pick many" }));
    expect(useGraphView.getState().branchFilter[REPO]).toEqual(["HEAD", "origin/main"]);
    fireEvent.click(screen.getByRole("button", { name: "Show All Branches" }));
    expect(useGraphView.getState().branchFilter[REPO]).toEqual([]);
    const remotes = screen.getByRole("button", { name: "Show Remote Branches" });
    expect(remotes.getAttribute("aria-pressed")).toBe("true");
    fireEvent.click(remotes);
    expect(useGraphView.getState().showRemotes).toBe(false);
  });

  it("keeps each repository's branch filter apart (#379)", async () => {
    const [app, lib] = ["/work/app", "/work/lib"];
    const head = state.heads[REPO]!;
    state = { ...state, roots: [app, lib], repo: app, heads: { [app]: head, [lib]: head } };
    const lastLog = () => vcsLog.mock.calls.at(-1) as [string, { branches: string[] }];
    render(<GitGraphEditor />);
    await screen.findByText("subject a");
    fireEvent.click(screen.getByRole("button", { name: "Branches" }));
    fireEvent.click(await screen.findByRole("button", { name: "pick main" }));
    await waitFor(() => expect(lastLog()).toEqual([app, expect.objectContaining({ branches: ["refs/heads/main"] })]));
    // The other repository starts unfiltered.
    act(() => useGraphView.setState({ repo: lib }));
    await waitFor(() => expect(lastLog()).toEqual([lib, expect.objectContaining({ branches: [] })]));
    expect(screen.getByRole("button", { name: "Branches" }).textContent).toBe("All branches");
    // Back on the first one, its filter is as it was left.
    act(() => useGraphView.setState({ repo: app }));
    await waitFor(() => expect(lastLog()).toEqual([app, expect.objectContaining({ branches: ["refs/heads/main"] })]));
    expect(screen.getByRole("button", { name: "Branches" }).textContent).toBe("main");
  });

  it("keeps each repository's File Tree revision apart (#379)", async () => {
    const [app, lib] = ["/work/app", "/work/lib"];
    const head = state.heads[REPO]!;
    state = { ...state, roots: [app, lib], repo: app, heads: { [app]: head, [lib]: head } };
    const rev = "b".padEnd(40, "0");
    render(<GitGraphEditor />);
    await screen.findByText("subject a");
    fireEvent.contextMenu(rowOf("subject b"));
    await waitFor(() => expect(showContextMenu).toHaveBeenCalled());
    const items = showContextMenu.mock.calls.at(-1)![1] as MenuItem[];
    const showFiles = items.find((i) => "label" in i && i.label === "Show Files at Revision");
    act(() => (showFiles as { run: () => void }).run());
    await waitFor(() => expect(graphTree).toHaveBeenCalledWith(app, rev));
    // The other repository lists no revision of the first one.
    act(() => useGraphView.setState({ repo: lib }));
    expect(await screen.findByText("Select a commit")).toBeTruthy();
    // Past the selection delay, so a delayed load would have been sent.
    await act(() => new Promise((r) => setTimeout(r, SELECTION_DELAY + 50)));
    expect(graphTree).not.toHaveBeenCalledWith(lib, expect.anything());
    act(() => useGraphView.setState({ repo: app }));
    expect(await screen.findByText("1 files")).toBeTruthy();
  });

  it("finds commits and steps through the matches", async () => {
    render(<GitGraphEditor />);
    await screen.findByText("subject a");
    fireEvent.change(screen.getByRole("textbox", { name: "Find commit" }), { target: { value: "subject" } });
    expect(screen.getByText("1/2")).toBeTruthy();
    fireEvent.keyDown(screen.getByRole("textbox", { name: "Find commit" }), { key: "Enter" });
    expect(screen.getByText("2/2")).toBeTruthy();
    expect(rowOf("subject b").getAttribute("aria-selected")).toBe("true");
  });

  it("reloads after a vcs refresh only when references moved", async () => {
    render(<GitGraphEditor />);
    await screen.findByText("subject a");
    expect(vcsLog).toHaveBeenCalledTimes(1);
    await act(async () => {
      state = { ...state, version: 1 };
      listeners.forEach((fn) => fn());
    });
    await waitFor(() => expect(vcsBranches).toHaveBeenCalledTimes(2));
    expect(vcsLog).toHaveBeenCalledTimes(1);
    vcsTags.mockImplementation(() => ok(["v1", "v2"]));
    await act(async () => {
      state = { ...state, version: 2 };
      listeners.forEach((fn) => fn());
    });
    await waitFor(() => expect(vcsLog).toHaveBeenCalledTimes(2));
    // The old graph stays while the new one loads.
    expect(screen.getByText("subject a")).toBeTruthy();
  });

  it("reveals the selection again when the list is replaced, not when a vcs refresh reloads it in place", async () => {
    render(<GitGraphEditor />);
    await screen.findByText("subject a");
    fireEvent.click(rowOf("initial import"));
    expect(scrollToIndex).toHaveBeenCalledTimes(1);
    const reloaded = async (logs: number) => {
      await waitFor(() => expect(vcsLog).toHaveBeenCalledTimes(logs));
      await waitFor(() => rowOf("initial import"));
      await act(async () => {});
    };

    vcsTags.mockImplementation(() => ok(["v1", "v2"]));
    await act(async () => {
      state = { ...state, version: 1 };
      listeners.forEach((fn) => fn());
    });
    await reloaded(2);
    expect(scrollToIndex).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: "Show Remote Branches" }));
    await reloaded(3);
    expect(scrollToIndex).toHaveBeenCalledTimes(2);
    expect(scrollToIndex).toHaveBeenLastCalledWith(2, { align: "auto" });

    // A reload: nothing is revealed while the old rows are still shown, once when the new list has the row.
    let branches!: (v: unknown) => void;
    const result = vcsBranches.getMockImplementation()!();
    vcsBranches.mockImplementationOnce(() => new Promise((resolve) => (branches = resolve)));
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await act(async () => {});
    expect(rowOf("initial import")).toBeTruthy();
    expect(scrollToIndex).toHaveBeenCalledTimes(2);
    await act(async () => branches(await result));
    await reloaded(4);
    expect(scrollToIndex).toHaveBeenCalledTimes(3);
  });
});

describe("Git Graph pseudo rows and panels", () => {
  it("shows uncommitted changes above HEAD and opens its menu", async () => {
    // Two files, one of them both staged and unstaged: the row counts files, not sides (#98).
    graphWorkingState.mockImplementation(() => ok({ staged: 1, unstaged: 2, untracked: 0, conflicted: 0, files: 2 }));
    render(<GitGraphEditor />);
    await screen.findByText("Uncommitted Changes");
    const row = document.querySelector<HTMLElement>('[data-entry="*working*"]')!;
    expect(row.textContent).toContain("(2)");
    fireEvent.click(row);
    expect(await screen.findByText("Staged")).toBeTruthy();
    fireEvent.contextMenu(row);
    await waitFor(() =>
      expect(showContextMenu).toHaveBeenCalledWith(
        expect.anything(),
        expect.arrayContaining([expect.objectContaining({ kind: "action", action: "vcs.commit" })]),
      ),
    );
  });

  it("shows a stash above its base with apply and pop", async () => {
    graphStashes.mockImplementation(() =>
      ok([{ index: 0, id: "s".padEnd(40, "0"), base: "b".padEnd(40, "0"), message: "On main: wip", timeMs: 1 }]),
    );
    render(<GitGraphEditor />);
    await screen.findByText("On main: wip");
    const rows = within(screen.getByRole("grid", { name: "Commits" })).getAllByRole("row");
    expect(rows.map((r) => r.textContent).findIndex((t) => t?.includes("On main: wip"))).toBe(1);
    fireEvent.click(rowOf("On main: wip"));
    fireEvent.click(await screen.findByRole("button", { name: "Pop" }));
    // The bridge takes the stash itself (upstream v0.1.51 acts on the stash, not its index).
    expect(bridge.stashMenu).toHaveBeenCalledWith(expect.objectContaining({ index: 0, message: "On main: wip" }), REPO);
    expect(popStash).toHaveBeenCalled();
  });

  it("switches the bottom pane to statistics", async () => {
    render(<GitGraphEditor />);
    await screen.findByText("subject a");
    fireEvent.click(screen.getByRole("tab", { name: "Statistics" }));
    expect(await screen.findByText("Commits: 3, authors: 1")).toBeTruthy();
  });

  it("keeps Reflog and Statistics shown while a vcs refresh reloads them (#375)", async () => {
    const refresh = () =>
      act(async () => {
        state = { ...state, version: state.version + 1 };
        listeners.forEach((fn) => fn());
      });
    render(<GitGraphEditor />);
    await screen.findByText("subject a");
    const tabs = [
      ["Statistics", graphAuthorStats, "Commits: 3, authors: 1"],
      ["Reflog", graphReflog, "commit: subject a"],
    ] as const;
    // One tab after the other: each tab's reload must settle before the next tab opens.
    await tabs.reduce(async (previous, [tab, load, shown]) => {
      await previous;
      fireEvent.click(screen.getByRole("tab", { name: tab }));
      const row = await screen.findByText(shown);
      // The reload is still running: the list stays instead of a spinner.
      let finish!: (v: unknown) => void;
      const result = load.getMockImplementation()!();
      load.mockImplementationOnce(() => new Promise((resolve) => (finish = resolve)));
      await refresh();
      expect(load).toHaveBeenCalledTimes(2);
      expect(screen.getByText(shown)).toBe(row);
      await act(async () => finish(await result));
      expect(screen.getByText(shown)).toBe(row);
    }, Promise.resolve());
    // A refresh that changed the result still updates the panel.
    graphReflog.mockImplementation(() =>
      ok([{ selector: "HEAD@{0}", id: "d".padEnd(40, "0"), action: "reset", timeMs: 2 }]),
    );
    await refresh();
    expect(await screen.findByText("reset")).toBeTruthy();
  });

  it("does not lay the graph out again after a vcs refresh that changed nothing (#375)", async () => {
    const layout = vi.spyOn(bridge, "layout");
    try {
      render(<GitGraphEditor />);
      await screen.findByText("subject a");
      const refresh = () =>
        act(async () => {
          state = { ...state, version: state.version + 1 };
          listeners.forEach((fn) => fn());
        });
      await act(async () => {});
      const before = layout.mock.calls.length;
      await refresh();
      await waitFor(() => expect(graphWorkingState).toHaveBeenCalledTimes(2));
      await act(async () => {});
      expect(layout).toHaveBeenCalledTimes(before);
      // New uncommitted changes add their row.
      graphWorkingState.mockImplementation(() => ok({ staged: 0, unstaged: 1, untracked: 0, conflicted: 0, files: 1 }));
      await refresh();
      await screen.findByText("Uncommitted Changes");
      expect(layout.mock.calls.length).toBeGreaterThan(before);
    } finally {
      layout.mockRestore();
    }
  });

  it("filters the repository dropdown by typing and picks with Enter", async () => {
    const roots = ["/work/app", "/work/billing-api", "/work/billing-web"];
    state = { ...state, roots, repo: roots[0]!, heads: { [roots[0]!]: state.heads[REPO]! } };
    render(<GitGraphEditor />);
    await screen.findByText("subject a");
    fireEvent.click(screen.getByRole("button", { name: "Repository" }));
    const search = await screen.findByRole("textbox", { name: "Search repositories" });
    const list = screen.getByRole("listbox", { name: "Repositories" });
    expect(
      within(list)
        .getAllByRole("option")
        .map((o) => o.textContent),
    ).toEqual(["app", "billing-api", "billing-web"]);
    fireEvent.change(search, { target: { value: "bweb" } });
    expect(
      within(list)
        .getAllByRole("option")
        .map((o) => o.textContent),
    ).toEqual(["billing-web"]);
    fireEvent.keyDown(search, { key: "Enter" });
    await waitFor(() => expect(useGraphView.getState().repo).toBe("/work/billing-web"));
    expect(screen.queryByRole("listbox", { name: "Repositories" })).toBeNull();
  });

  it("pulls and pushes the repository picked in the toolbar, not the primary one (#361)", async () => {
    const roots = ["/work/app", "/work/lib"];
    state = { ...state, roots, repo: roots[0]!, heads: { [roots[1]!]: state.heads[REPO]! } };
    useGraphView.setState({ repo: roots[1]! });
    const run = vi.fn();
    const off = registerActions(
      ["vcs.fetch", "vcs.pull", "vcs.push"].map((id) => ({
        id,
        title: id,
        run: ({ arg }: { arg?: unknown }) => run(id, arg),
      })),
    );
    try {
      render(<GitGraphEditor />);
      await screen.findByText("subject a");
      fireEvent.click(screen.getByRole("button", { name: "Fetch" }));
      fireEvent.click(screen.getByRole("button", { name: "Pull…" }));
      fireEvent.click(screen.getByRole("button", { name: "Push…" }));
      await waitFor(() => expect(run).toHaveBeenCalledTimes(3));
      expect(run).toHaveBeenCalledWith("vcs.fetch", { repo: "/work/lib" });
      expect(run).toHaveBeenCalledWith("vcs.pull", { repo: "/work/lib" });
      expect(run).toHaveBeenCalledWith("vcs.push", { repo: "/work/lib" });
    } finally {
      off();
    }
  });

  it("continues, aborts, stashes, rolls back and shows the log of the toolbar's repository (#367)", async () => {
    const roots = ["/work/app", "/work/lib"];
    const lib = roots[1]!;
    state = { ...state, roots, repo: roots[0]!, heads: { [lib]: state.heads[REPO]! }, operations: { [lib]: "rebase" } };
    useGraphView.setState({ repo: lib });
    graphWorkingState.mockImplementation(() => ok({ staged: 0, unstaged: 1, untracked: 0, conflicted: 0, files: 1 }));
    render(<GitGraphEditor />);
    await screen.findByText("Uncommitted Changes");
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    expect(bridge.controlOperation).toHaveBeenLastCalledWith(lib, "continue", "rebase");
    fireEvent.click(screen.getByRole("button", { name: "Abort" }));
    expect(bridge.controlOperation).toHaveBeenLastCalledWith(lib, "abort", "rebase");
    fireEvent.click(screen.getByRole("button", { name: "Show Git Log" }));
    expect(bridge.showLog).toHaveBeenCalledWith(lib);
    fireEvent.click(document.querySelector<HTMLElement>('[data-entry="*working*"]')!);
    fireEvent.click(await screen.findByRole("button", { name: "Stash Changes…" }));
    expect(bridge.stashChanges).toHaveBeenCalledWith(lib);
    fireEvent.click(screen.getByRole("button", { name: "Rollback…" }));
    expect(bridge.rollback).toHaveBeenCalledWith(lib);
    // The row's own menu does the same.
    fireEvent.contextMenu(document.querySelector<HTMLElement>('[data-entry="*working*"]')!);
    await waitFor(() => expect(showContextMenu).toHaveBeenCalled());
    const items = showContextMenu.mock.calls.at(-1)![1] as Array<{ label?: string; run?: () => void }>;
    items.find((i) => i.label === "Stash Changes…")!.run!();
    items.find((i) => i.label === "Rollback…")!.run!();
    expect(bridge.stashChanges).toHaveBeenCalledTimes(2);
    expect(bridge.rollback).toHaveBeenCalledTimes(2);

    state = { ...state, operations: { [lib]: "merge" } };
    await act(async () => listeners.forEach((fn) => fn()));
    fireEvent.click(screen.getByRole("button", { name: "Resolve Conflicts…" }));
    expect(bridge.resolveConflicts).toHaveBeenCalledWith(lib);
  });
});

describe("Git Graph PR view", () => {
  const MB = "m".padEnd(40, "0");
  const showDiff = vi.fn(({ input }: { input: EditorInput }) => <div data-testid="embedded-diff">{input.key}</div>);

  beforeEach(() => {
    state = { ...state, heads: { [REPO]: { head: "feature", headCommit: "a".padEnd(40, "0") } } };
    vcsBranches.mockImplementation(() =>
      ok([
        branch("feature", { current: true }),
        branch("main"),
        branch("origin/HEAD", { remote: true }),
        branch("origin/main", { remote: true }),
      ]),
    );
    vcsMergeBase.mockImplementation(() => ok(MB));
    graphRevCounts.mockImplementation((_repo: string, base: string, head: string) =>
      base === "refs/heads/main" && head === "refs/heads/feature"
        ? ok({ ahead: 2, behind: 1 })
        : base === "refs/heads/feature" && head === "refs/heads/main"
          ? ok({ ahead: 1, behind: 2 })
          : ok({ ahead: 0, behind: 0 }),
    );
    vcsDiffRevisions.mockImplementation(() =>
      ok([
        { path: "src/app.ts", kind: "modified", oldPath: null },
        { path: "src/new.ts", kind: "renamed", oldPath: "src/old.ts" },
      ]),
    );
    vcsLog.mockImplementation((_repo: string, q: { range?: string | null }) =>
      q.range === "refs/heads/main..refs/heads/feature"
        ? ok([commit("f2", ["f1"], { summary: "second change" }), commit("f1", [MB], { summary: "first change" })])
        : q.range === "refs/heads/feature..refs/heads/main"
          ? ok([commit("x", [MB])])
          : ok([commit("a", ["b"], { refs: ["HEAD", "feature"] }), commit("b", [])]),
    );
    useContributions.setState({
      editorKinds: new Map([["diff", { kind: "diff", component: showDiff, title: () => "diff" }]]),
    });
  });

  afterEach(() => {
    useContributions.setState({ editorKinds: new Map() });
  });

  const openPr = async () => {
    render(<GitGraphEditor />);
    fireEvent.click(screen.getByRole("tab", { name: "PR" }));
    return screen.findByText(/ ahead, /);
  };

  it("switches between the graph and the PR view, keeping the shared toolbar actions", async () => {
    render(<GitGraphEditor />);
    await screen.findByText("subject a");
    expect(screen.getByRole("tab", { name: "Graph" }).getAttribute("aria-selected")).toBe("true");
    fireEvent.click(screen.getByRole("tab", { name: "PR" }));
    expect(useGraphView.getState().mode).toBe("pr");
    expect(screen.queryByRole("grid", { name: "Commits" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Branches" })).toBeNull();
    expect(screen.queryByRole("textbox", { name: "Find commit" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Show Remote Branches" })).toBeNull();
    for (const name of ["Refresh", "Fetch", "Pull…", "Push…", "Commit…", "Show Git Log"])
      expect(screen.getByRole("button", { name })).toBeTruthy();
    fireEvent.click(screen.getByRole("tab", { name: "Graph" }));
    expect(await screen.findByRole("grid", { name: "Commits" })).toBeTruthy();
  });

  it("compares the current branch into main by default, three-dot from the merge base", async () => {
    const summary = await openPr();
    expect(summary.textContent).toBe("Commits: 2 ahead, 1 behind main");
    expect(screen.getByRole("button", { name: "Base Branch" }).textContent).toBe("main");
    expect(screen.getByRole("button", { name: "Head Branch" }).textContent).toBe("feature");
    expect(vcsMergeBase).toHaveBeenCalledWith(REPO, "refs/heads/main", "refs/heads/feature");
    expect(vcsDiffRevisions).toHaveBeenCalledWith(REPO, MB, "refs/heads/feature");
    // Grouped by directory (#226): the folder, then its files with the rename's source.
    const files = screen.getByRole("tree", { name: "Changed Files" });
    expect(
      within(files)
        .getAllByRole("treeitem")
        .map((f) => f.textContent),
    ).toEqual(["src2 files", "app.ts", "new.tsrenamed from old.ts"]);
    // The first file's diff is embedded: merge base on the left, head on the right.
    expect(screen.getByTestId("embedded-diff").textContent).toBe(`${MB}:refs/heads/feature:src/app.ts`);
    expect(bridge.revisionDiffInput).toHaveBeenLastCalledWith(
      REPO,
      { rev: MB, label: "merge-base (main)" },
      { rev: "refs/heads/feature", label: "feature" },
      expect.objectContaining({ path: "src/app.ts" }),
      // The tree's files are the chain, so F7 past the last difference moves along the tree.
      expect.objectContaining({
        files: [expect.objectContaining({ path: "src/app.ts" }), expect.objectContaining({ path: "src/new.ts" })],
      }),
    );
    // F7 past the last difference: the host moves the tree's selection to the next file.
    const nav = bridge.revisionDiffInput.mock.lastCall![4]!;
    act(() => nav.onNeighbour(nav.files[1]!, "first"));
    expect(screen.getByTestId("embedded-diff").textContent).toBe(`${MB}:refs/heads/feature:src/new.ts`);
    expect(within(files).getByText("new.ts").closest("[role=treeitem]")).toHaveAttribute("aria-selected", "true");
    expect(bridge.revisionDiffInput.mock.lastCall![4]!.reveal).toBe("first");
    // Picking files in the tree drops the pending reveal: back on new.ts, nothing is selected or focused.
    fireEvent.mouseDown(within(files).getByText("app.ts"));
    fireEvent.mouseDown(within(files).getByText("new.ts"));
    expect(bridge.revisionDiffInput.mock.lastCall![4]!.reveal).toBeUndefined();
    act(() => nav.onNeighbour(nav.files[0]!, "last"));
    // A directory row takes the selection; the diff keeps showing the last file.
    fireEvent.mouseDown(within(files).getByText("src"));
    expect(within(files).getByText("src").closest("[role=treeitem]")).toHaveAttribute("aria-selected", "true");
    expect(screen.getByTestId("embedded-diff").textContent).toBe(`${MB}:refs/heads/feature:src/app.ts`);
    fireEvent.mouseDown(within(files).getByText("app.ts"));
    const firstViewer = screen.getByTestId("embedded-diff");
    fireEvent.mouseDown(within(files).getByText("new.ts"));
    expect(screen.getByTestId("embedded-diff").textContent).toBe(`${MB}:refs/heads/feature:src/new.ts`);
    // Another file mounts a fresh viewer instead of rebuilding the previous one (#226).
    expect(screen.getByTestId("embedded-diff")).not.toBe(firstViewer);
    fireEvent.doubleClick(within(files).getByText("new.ts"));
    expect(bridge.openRevisionDiff).toHaveBeenCalledWith(
      REPO,
      { rev: MB, label: "merge-base (main)" },
      { rev: "refs/heads/feature", label: "feature" },
      expect.any(Array),
      1,
    );
  });

  it("keeps the embedded diff's input across a vcs refresh that changed nothing (#362)", async () => {
    await openPr();
    await screen.findByTestId("embedded-diff");
    const inputs = () => showDiff.mock.calls.map(([p]) => p.input);
    const before = inputs().at(-1);
    const loads = vcsDiffRevisions.mock.calls.length;
    await act(async () => {
      state = { ...state, version: state.version + 1 };
      listeners.forEach((fn) => fn());
    });
    await waitFor(() => expect(vcsDiffRevisions.mock.calls.length).toBeGreaterThan(loads));
    await act(async () => {});
    expect(new Set(inputs().slice(inputs().indexOf(before!)))).toEqual(new Set([before]));
    // A refresh that changed the pull request still updates the diff.
    vcsDiffRevisions.mockImplementation(() => ok([{ path: "src/app.ts", kind: "added", oldPath: null }]));
    await act(async () => {
      state = { ...state, version: state.version + 1 };
      listeners.forEach((fn) => fn());
    });
    await waitFor(() => expect(inputs().at(-1)).not.toBe(before));
  });

  it("copies the changed files from the merge base with ClipCode", async () => {
    await openPr();
    fireEvent.click(screen.getByRole("button", { name: "Copy Changed Files" }));
    expect(bridge.copyRange).toHaveBeenCalledWith(REPO, MB, "f2".padEnd(40, "0"));
  });

  it("filters the base picker by typing, grouped HEAD / Local / Remote / Tags", async () => {
    await openPr();
    fireEvent.click(screen.getByRole("button", { name: "Base Branch" }));
    const search = await screen.findByRole("textbox", { name: "Search branches and tags" });
    const list = screen.getByRole("listbox", { name: "Branches and Tags" });
    const options = () =>
      within(list)
        .getAllByRole("option")
        .map((o) => o.textContent);
    // origin/HEAD is an alias, not a branch to compare with.
    expect(options()).toEqual(["HEAD", "feature", "main", "origin/main", "v1"]);
    for (const section of ["Local", "Remote", "Tags"]) expect(within(list).getByText(section)).toBeTruthy();
    fireEvent.change(search, { target: { value: "v1" } });
    expect(options()).toEqual(["v1"]);
    fireEvent.keyDown(search, { key: "Enter" });
    await waitFor(() => expect(useGraphView.getState().pr[REPO]?.base).toBe("refs/tags/v1"));
    await waitFor(() => expect(vcsMergeBase).toHaveBeenLastCalledWith(REPO, "refs/tags/v1", "refs/heads/feature"));
  });

  it("keeps a local branch apart from a tag of the same name (#1011)", async () => {
    vcsBranches.mockImplementation(() => ok([branch("feature", { current: true }), branch("main"), branch("release")]));
    vcsTags.mockImplementation(() => ok(["release"]));
    await openPr();
    fireEvent.click(screen.getByRole("button", { name: "Head Branch" }));
    const list = await screen.findByRole("listbox", { name: "Branches and Tags" });
    const releases = within(list).getAllByText("release");
    expect(releases).toHaveLength(2);
    // The first one is under Local, the second under Tags.
    fireEvent.click(releases[0]!);
    await waitFor(() => expect(vcsMergeBase).toHaveBeenLastCalledWith(REPO, "refs/heads/main", "refs/heads/release"));
    expect(vcsDiffRevisions).toHaveBeenLastCalledWith(REPO, MB, "refs/heads/release");
    expect(screen.getByRole("button", { name: "Head Branch" }).textContent).toBe("release");
    fireEvent.click(screen.getByRole("button", { name: "Head Branch" }));
    const reopened = await screen.findByRole("listbox", { name: "Branches and Tags" });
    const checked = within(reopened)
      .getAllByRole("option")
      .filter((o) => o.querySelector("svg") && o.textContent === "release" && o.innerHTML.includes("check"));
    expect(checked).toHaveLength(1);
  });

  it("compares the branch whose tip the clicked label sits on when a local branch is named like a remote one", async () => {
    vcsLog.mockImplementation(() =>
      ok([
        commit("a", ["b"], { refs: ["HEAD", "main", "origin/topic"] }),
        commit("b", [], { refs: ["origin/topic"], summary: "remote tip" }),
      ]),
    );
    vcsBranches.mockImplementation(() =>
      ok([
        branch("main", { current: true, commit: "a".padEnd(40, "0") }),
        branch("origin/topic", { commit: "a".padEnd(40, "0") }),
        branch("origin/topic", { remote: true, commit: "b".padEnd(40, "0") }),
      ]),
    );
    state = { ...state, heads: { [REPO]: { head: "main", headCommit: "a".padEnd(40, "0") } } };
    render(<GitGraphEditor />);
    await screen.findByText("remote tip");
    const compare = async (row: string) => {
      showContextMenu.mockClear();
      fireEvent.contextMenu(within(rowOf(row)).getByRole("button", { name: "origin/topic" }));
      await waitFor(() => expect(showContextMenu).toHaveBeenCalled());
      const items = showContextMenu.mock.calls.at(-1)![1] as MenuItem[];
      const item = items.find((i) => "label" in i && i.label === "Compare in PR View") as { run: () => void };
      act(() => item.run());
      return useGraphView.getState().pr[REPO]?.head;
    };
    expect(await compare("subject a")).toBe("refs/heads/origin/topic");
    act(() => useGraphView.setState({ mode: "graph" }));
    expect(await compare("remote tip")).toBe("refs/remotes/origin/topic");
  });

  it("compares a label by name when the branch list failed to load", async () => {
    vcsLog.mockImplementation(() =>
      ok([
        commit("a", ["b"], { refs: ["HEAD", "main"] }),
        commit("b", [], { refs: ["origin/topic"], summary: "remote tip" }),
      ]),
    );
    vcsBranches.mockImplementation(() => ok([branch("origin/topic", { remote: true, commit: "b".padEnd(40, "0") })]));
    vcsTags.mockImplementation(() => Promise.resolve({ status: "error", error: { message: "tags failed" } }));
    render(<GitGraphEditor />);
    await screen.findByText("remote tip");
    fireEvent.contextMenu(within(rowOf("remote tip")).getByRole("button", { name: "origin/topic" }));
    await waitFor(() => expect(showContextMenu).toHaveBeenCalled());
    const items = showContextMenu.mock.calls.at(-1)![1] as MenuItem[];
    const item = items.find((i) => "label" in i && i.label === "Compare in PR View") as { run: () => void };
    act(() => item.run());
    expect(useGraphView.getState().pr[REPO]?.head).toBe("origin/topic");
  });

  it("swaps base and head", async () => {
    await openPr();
    fireEvent.click(screen.getByRole("button", { name: "Swap Base and Head" }));
    expect(useGraphView.getState().pr[REPO]).toMatchObject({ base: "refs/heads/feature", head: "refs/heads/main" });
    await waitFor(() => expect(vcsMergeBase).toHaveBeenLastCalledWith(REPO, "refs/heads/feature", "refs/heads/main"));
  });

  it("asks for a base when no default branch exists", async () => {
    vcsBranches.mockImplementation(() => ok([branch("feature", { current: true })]));
    render(<GitGraphEditor />);
    fireEvent.click(screen.getByRole("tab", { name: "PR" }));
    expect(await screen.findByText("Choose a base branch to compare")).toBeTruthy();
    expect(vcsMergeBase).not.toHaveBeenCalled();
  });

  it("says when the branches share no history instead of diffing them directly", async () => {
    vcsMergeBase.mockImplementation(() => ok(null));
    render(<GitGraphEditor />);
    fireEvent.click(screen.getByRole("tab", { name: "PR" }));
    expect(await screen.findByText("No common history")).toBeTruthy();
    expect(screen.getByText("main and feature have no common commit to compare from.")).toBeTruthy();
    expect(vcsDiffRevisions).not.toHaveBeenCalled();
    expect(screen.queryByRole("button", { name: "Fetch Full History" })).toBeNull();
  });

  it("blames a shallow clone for the missing common commit and offers the full history", async () => {
    const run = vi.fn();
    const unregister = registerActions([{ id: "vcs.unshallow", title: "Fetch Full History", run }]);
    state = { ...state, heads: { [REPO]: { ...state.heads[REPO]!, shallow: true } } };
    vcsMergeBase.mockImplementation(() => ok(null));
    render(<GitGraphEditor />);
    fireEvent.click(screen.getByRole("tab", { name: "PR" }));
    expect(await screen.findByText("This repository is a shallow clone.")).toBeTruthy();
    expect(
      screen.getByText(/^No common commit of main and feature was found, but the history here is incomplete/),
    ).toBeTruthy();
    expect(screen.queryByText("No common history")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Fetch Full History" }));
    await waitFor(() => expect(run).toHaveBeenCalledWith(expect.objectContaining({ arg: { repo: REPO } })));
    unregister();
  });

  it("compares and copies in a shallow clone that holds the common commit", async () => {
    state = { ...state, heads: { [REPO]: { ...state.heads[REPO]!, shallow: true } } };
    render(<GitGraphEditor />);
    fireEvent.click(screen.getByRole("tab", { name: "PR" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Copy Log and Diff" })).toBeEnabled());
    expect(screen.queryByText("This repository is a shallow clone.")).toBeNull();
  });

  it("shows an empty state for the same branch and an inline error on failure", async () => {
    useGraphView.setState({ pr: { [REPO]: { base: "refs/heads/feature", head: null, tab: "files", file: null } } });
    render(<GitGraphEditor />);
    fireEvent.click(screen.getByRole("tab", { name: "PR" }));
    expect(await screen.findByText("Base and head are the same")).toBeTruthy();
    vcsMergeBase.mockImplementation(() => Promise.resolve({ status: "error", error: { message: "bad revision" } }));
    act(() => useGraphView.setState({ pr: { [REPO]: { base: "nope", head: null, tab: "files", file: null } } }));
    expect((await screen.findByRole("alert")).textContent).toContain("bad revision");
  });

  it("lists the commits and shows one in the graph", async () => {
    await openPr();
    fireEvent.click(screen.getByRole("tab", { name: /Commits/ }));
    const list = screen.getByRole("listbox", { name: "Commits" });
    expect(
      within(list)
        .getAllByRole("option")
        .map((b) => b.textContent),
    ).toEqual([expect.stringContaining("second change"), expect.stringContaining("first change")]);
    fireEvent.click(within(list).getByText("first change"));
    expect(useGraphView.getState()).toMatchObject({
      mode: "graph",
      selection: { repo: REPO, ids: ["f1".padEnd(40, "0")] },
    });
  });

  it("keeps each repository's base and head apart", async () => {
    const OTHER = "/other";
    state = { ...state, roots: [REPO, OTHER], heads: { ...state.heads, [OTHER]: { head: "dev", headCommit: null } } };
    vcsBranches.mockImplementation((repo: string) =>
      repo === OTHER
        ? ok([branch("dev", { current: true }), branch("master")])
        : ok([branch("feature", { current: true }), branch("main")]),
    );
    useGraphView.setState({
      pr: { [REPO]: { base: "refs/tags/v1", head: "refs/heads/main", tab: "files", file: null } },
    });
    render(<GitGraphEditor />);
    fireEvent.click(screen.getByRole("tab", { name: "PR" }));
    await waitFor(() => expect(vcsMergeBase).toHaveBeenLastCalledWith(REPO, "refs/tags/v1", "refs/heads/main"));
    act(() => useGraphView.setState({ repo: OTHER }));
    await waitFor(() => expect(vcsMergeBase).toHaveBeenLastCalledWith(OTHER, "refs/heads/master", "refs/heads/dev"));
    expect(screen.getByRole("button", { name: "Base Branch" }).textContent).toBe("master");
    expect(useGraphView.getState().pr[REPO]).toMatchObject({ base: "refs/tags/v1", head: "refs/heads/main" });
    // Shown once, a default is what that repository compares from then on.
    expect(useGraphView.getState().pr[OTHER]).toMatchObject({ base: "refs/heads/master", head: "refs/heads/dev" });
  });

  const checkout = async (current: string) => {
    vcsBranches.mockImplementation(() =>
      ok(["feature", "main", "next"].map((n) => branch(n, { current: n === current }))),
    );
    await act(async () => {
      state = { ...state, version: state.version + 1, heads: { [REPO]: { head: current, headCommit: null } } };
      listeners.forEach((fn) => fn());
    });
  };
  const sides = () => ["Head Branch", "Base Branch"].map((name) => screen.getByRole("button", { name }).textContent);

  it("keeps comparing the same branches after a checkout and in a new window", async () => {
    await openPr();
    expect(sides()).toEqual(["feature", "main"]);
    await checkout("next");
    expect(sides()).toEqual(["feature", "main"]);
    cleanup();
    // A new window or run starts with an empty store.
    useGraphView.setState(initialGraphView());
    await openPr();
    expect(sides()).toEqual(["feature", "main"]);
  });

  it("goes into the branch last picked when moving to a repository that has it, else its default", async () => {
    const roots = [REPO, "/api", "/web", "/old", "/own"];
    const local: Record<string, Branch[]> = {
      [REPO]: [branch("feature", { current: true }), branch("main"), branch("develop")],
      "/api": [branch("feature", { current: true }), branch("master"), branch("develop")],
      "/web": [branch("feature", { current: true }), branch("master"), branch("origin/develop", { remote: true })],
      "/old": [branch("feature", { current: true }), branch("master")],
      "/own": [branch("feature", { current: true }), branch("master"), branch("develop")],
    };
    vcsBranches.mockImplementation((repo: string) => ok(local[repo]!));
    state = {
      ...state,
      roots,
      heads: Object.fromEntries(roots.map((r) => [r, { head: "feature", headCommit: null }])),
    };
    useGraphView.setState({
      pr: { "/own": { base: "refs/heads/master", head: null, tab: "files", file: null } },
    });
    await openPr();
    const go = async (repo: string, base: string) => {
      act(() => useGraphView.setState({ repo }));
      await waitFor(() => expect(sides()).toEqual(["feature", base]));
    };
    // Seen before anything is picked: only a default, which the pick below replaces.
    await go("/api", "master");
    await go(REPO, "main");
    fireEvent.click(screen.getByRole("button", { name: "Base Branch" }));
    fireEvent.click(
      await within(await screen.findByRole("listbox", { name: "Branches and Tags" })).findByText("develop"),
    );
    await go("/api", "develop");
    await go("/web", "origin/develop");
    await go("/old", "master");
    // Picked for this repository itself.
    await go("/own", "master");
    await go("/api", "develop");
  });

  it("does not remember a head that is the base itself, so the next checkout is compared", async () => {
    vcsBranches.mockImplementation(() => ok([branch("feature"), branch("main"), branch("next", { current: true })]));
    state = { ...state, heads: { [REPO]: { head: "next", headCommit: null } } };
    useGraphView.setState({ prBase: "refs/heads/next" });
    render(<GitGraphEditor />);
    fireEvent.click(screen.getByRole("tab", { name: "PR" }));
    expect(await screen.findByText("Base and head are the same")).toBeTruthy();
    await checkout("feature");
    await waitFor(() => expect(sides()).toEqual(["feature", "next"]));
  });

  it("falls back to the default only for a remembered branch that is gone", async () => {
    useGraphView.setState({
      pr: { [REPO]: { base: "refs/heads/main", head: "refs/heads/merged", tab: "files", file: null } },
    });
    await openPr();
    await waitFor(() => expect(sides()).toEqual(["feature", "main"]));
  });

  it("copies the pull request's messages and diff as text", async () => {
    await openPr();
    fireEvent.click(screen.getByRole("button", { name: "Copy Log and Diff" }));
    expect(bridge.copyRangesLog).toHaveBeenCalledWith([
      { repo: REPO, base: "refs/heads/main", head: "refs/heads/feature", tip: "f2".padEnd(40, "0") },
    ]);
  });

  it("opens the Git Log's commit menu on a commit of the list", async () => {
    await openPr();
    fireEvent.click(screen.getByRole("tab", { name: /Commits/ }));
    fireEvent.contextMenu(screen.getByText("first change"));
    await waitFor(() => expect(showContextMenu).toHaveBeenCalledWith(expect.anything(), [{ label: "Commit Item" }]));
    const [target] = bridge.commitMenu.mock.calls.at(-1) as unknown as [Commit & { repo: string }];
    expect(target).toMatchObject({ id: "f1".padEnd(40, "0"), repo: REPO });
    expect(useGraphView.getState().mode).toBe("pr");
  });

  describe("several repositories", () => {
    const roots = ["/work/api", "/work/web", "/work/docs"];
    const has: Record<string, Branch[]> = {
      "/work/api": [branch("release", { current: true }), branch("main"), branch("develop")],
      // The release branch was never checked out here.
      "/work/web": [branch("main", { current: true }), branch("develop"), branch("origin/release", { remote: true })],
      "/work/docs": [branch("main", { current: true }), branch("develop")],
    };
    const tip = "a".padEnd(40, "0");
    const open = async () => {
      state = {
        ...state,
        roots,
        repo: roots[0]!,
        heads: Object.fromEntries(
          roots.map((r) => [r, { head: has[r]!.find((b) => b.current)!.name, headCommit: null }]),
        ),
      };
      vcsBranches.mockImplementation((repo: string) => ok(has[repo]!));
      vcsTags.mockImplementation(() => ok([]));
      render(<GitGraphEditor />);
      fireEvent.click(screen.getByRole("tab", { name: "PR" }));
      await screen.findAllByText(/ ahead, /);
    };
    const chooseAll = async () => {
      fireEvent.click(screen.getByRole("button", { name: "Repository" }));
      fireEvent.click(await screen.findByText("All repositories"));
      await waitFor(() => expect(screen.getAllByRole("listitem")).toHaveLength(3));
    };
    const pickForAll = async (side: string, text: string) => {
      fireEvent.click(screen.getByRole("button", { name: side }));
      const list = await screen.findByRole("listbox", { name: "Branches and Tags" });
      fireEvent.click(await within(list).findByText(text));
    };
    const row = (name: string) => screen.getByRole("button", { name });

    it("sets one branch for all, using origin's where it is not local, and copies them together", async () => {
      await open();
      await chooseAll();
      expect(screen.getByRole("button", { name: "Repository" }).textContent).toBe("3 repositories");
      await pickForAll("Base Branch", "develop");
      // docs has no release branch: the list says so, and docs keeps its own head.
      await pickForAll("Head Branch", "release (2/3)");
      const pr = () => useGraphView.getState().pr;
      expect(roots.map((r) => [pr()[r]?.head, pr()[r]?.base])).toEqual([
        ["refs/heads/release", "refs/heads/develop"],
        ["refs/remotes/origin/release", "refs/heads/develop"],
        ["refs/heads/main", "refs/heads/develop"],
      ]);
      await waitFor(() => expect(screen.getByRole("button", { name: "Copy Changed Files" })).toBeEnabled());
      fireEvent.click(screen.getByRole("button", { name: "Copy Changed Files" }));
      expect(bridge.copyRanges).toHaveBeenCalledWith(roots.map((repo) => ({ repo, base: MB, tip })));
      fireEvent.click(screen.getByRole("button", { name: "Copy Log and Diff" }));
      expect(bridge.copyRangesLog.mock.lastCall![0]).toHaveLength(3);
      expect(bridge.copyRangesLog.mock.lastCall![0]![1]).toEqual({
        repo: "/work/web",
        base: "refs/heads/develop",
        head: "refs/remotes/origin/release",
        tip,
      });
    });

    it("shows most repositories' branches at the top, and a row's own only where they differ", async () => {
      await open();
      await chooseAll();
      await pickForAll("Base Branch", "develop");
      await pickForAll("Head Branch", "release (2/3)");
      expect(screen.getByRole("button", { name: "Head Branch" }).textContent).toBe("release");
      await waitFor(() => expect(within(row("docs")).getByText("main → develop")).toBeTruthy());
      // origin's branch of the same name is not a difference.
      expect(within(row("web")).queryByText(/→/)).toBeNull();
      // Its own branches are set beside its files.
      fireEvent.click(row("docs"));
      await pickForAll("docs: Head Branch", "develop");
      await waitFor(() => expect(within(row("docs")).getByText("Base and head are the same")).toBeTruthy());
      expect(useGraphView.getState().pr[roots[0]!]?.head).toBe("refs/heads/release");
    });

    it("shows the clicked repository's files and remembers the set in a new window", async () => {
      await open();
      await chooseAll();
      fireEvent.click(row("web"));
      await waitFor(() => expect(bridge.revisionDiffInput.mock.lastCall![0]).toBe("/work/web"));
      expect(useGraphView.getState().repo).toBe("/work/web");
      cleanup();
      useGraphView.setState(initialGraphView());
      await open();
      expect(screen.getAllByRole("listitem")).toHaveLength(3);
    });

    it("shows a commit in its own repository's graph when the graph was on one not compared", async () => {
      await open();
      act(() => useGraphView.setState({ prRepos: { [roots[0]!]: roots.slice(0, 2) }, repo: roots[2]! }));
      fireEvent.click(await screen.findByRole("tab", { name: /Commits/ }));
      const list = await screen.findByRole("listbox", { name: "Commits" });
      fireEvent.click(within(list).getAllByRole("option")[0]!);
      expect(useGraphView.getState()).toMatchObject({ mode: "graph", repo: roots[0], selection: { repo: roots[0] } });
    });

    it("adds and removes with the checkbox, and takes one alone with a click on its name", async () => {
      await open();
      fireEvent.click(screen.getByRole("button", { name: "Repository" }));
      fireEvent.click(await screen.findByRole("checkbox", { name: "web" }));
      expect(screen.getAllByRole("listitem")).toHaveLength(2);
      expect(screen.getByRole("checkbox", { name: "api" })).toBeChecked();
      const list = screen.getByRole("listbox", { name: "Repositories" });
      fireEvent.click(within(list).getByText("docs"));
      await waitFor(() => expect(screen.queryAllByRole("listitem")).toHaveLength(0));
      expect(useGraphView.getState().repo).toBe("/work/docs");
    });

    it("names a repository left out of the copy because it could not be compared", async () => {
      const notify = vi.fn();
      provideNotificationService({ notify });
      vcsMergeBase.mockImplementation((repo: string) => ok(repo === "/work/docs" ? null : MB));
      await open();
      await chooseAll();
      await pickForAll("Base Branch", "develop");
      await waitFor(() => expect(within(row("docs")).getByText("No common history")).toBeTruthy());
      await waitFor(() => expect(screen.getByRole("button", { name: "Copy Changed Files" })).toBeEnabled());
      fireEvent.click(screen.getByRole("button", { name: "Copy Changed Files" }));
      await waitFor(() =>
        expect(notify).toHaveBeenCalledWith(expect.objectContaining({ level: "warning", body: "docs" })),
      );
      expect(bridge.copyRanges.mock.lastCall![0]).toHaveLength(2);
      act(() => {
        const docs = { ...state.heads["/work/docs"]!, shallow: true };
        state = { ...state, heads: { ...state.heads, "/work/docs": docs } };
        useGraphView.setState({ query: "x" });
      });
      expect(within(row("docs")).getByText("This repository is a shallow clone.")).toBeTruthy();
    });
  });
});

describe("PR view defaults", () => {
  it("heads from the current branch into main, master or develop, else a remote one, else none", () => {
    expect(defaultPrRefs([branch("feature"), branch("master"), branch("develop")], "feature")).toEqual({
      base: "refs/heads/master",
      head: "refs/heads/feature",
    });
    expect(defaultPrRefs([branch("main"), branch("develop")], "main")).toEqual({
      base: "refs/heads/develop",
      head: "refs/heads/main",
    });
    expect(defaultPrRefs([branch("x"), branch("origin/main", { remote: true })], null)).toEqual({
      base: "refs/remotes/origin/main",
      head: "HEAD",
    });
    expect(defaultPrRefs([branch("x")], "x")).toEqual({ base: null, head: "refs/heads/x" });
  });
});

describe("graph data helpers", () => {
  it("walks local branches only when remotes are hidden", () => {
    const branches = [branch("main"), branch("origin/main", { remote: true })];
    expect(logBranches({ branches: [], showRemotes: true }, branches)).toEqual([]);
    expect(logBranches({ branches: [], showRemotes: false }, branches)).toEqual(["HEAD", "refs/heads/main"]);
    expect(logBranches({ branches: ["dev"], showRemotes: false }, branches)).toEqual(["dev"]);
  });

  it("filters by full refs, so a tag of the same name is not walked instead", () => {
    // A local branch may be named like a remote one: git resolves the short name to the local one too.
    const branches = [
      branch("origin/x", { remote: true }),
      branch("origin/x"),
      branch("main"),
      branch("origin/main", { remote: true }),
    ];
    const picked = ["main", "origin/main", "origin/x", "HEAD", "v1..main"];
    expect(logBranches({ branches: picked, showRemotes: true }, branches)).toEqual([
      "refs/heads/main",
      "refs/remotes/origin/main",
      "refs/heads/origin/x",
      "HEAD",
      "v1..main",
    ]);
    // An exclusion only matches short names, so the picked ones stay short beside it.
    expect(logBranches({ branches: ["main", "-main"], showRemotes: true }, branches)).toEqual(["main", "-main"]);
  });

  it("matches message, author and hash prefix", () => {
    const commits = [commit("abc", []), commit("def", [], { author: "Zed" })].map((c) => ({ ...c, repo: REPO }));
    expect(findMatches(commits, "zed")).toEqual([1]);
    expect(findMatches(commits, "abc")).toEqual([0]);
    expect(findMatches(commits, "  ")).toEqual([]);
  });
});
