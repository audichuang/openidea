// fork: upstream's repository-scoped refresh (upstream PR 9325) asks the backend about a repository's
// root, and the backend gives a nested repository's root to the enclosing one.
import { afterEach, describe, expect, it, vi } from "vitest";
import type { FileStatus } from "@/bindings";
import { commands } from "@/platform/ipc";
import { schedulePathsRefresh, scheduleRepoRefresh, useVcs } from "../store";

const file = (path: string, relPath: string, unstaged: FileStatus["unstaged"] = "modified"): FileStatus => ({
  path,
  relPath,
  staged: null,
  unstaged,
  renamedFrom: null,
});

const roots = ["/ws/parent", "/ws/parent/nested", "/ws/other"];

describe("refresh of a repository nested in another", () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("reads the full status, so the nested repository keeps its rows", async () => {
    vi.useFakeTimers();
    const statusPathsSpy = vi.spyOn(commands, "vcsStatusPaths").mockResolvedValue({ status: "ok", data: [] });
    const all = [file("/ws/parent/a.ts", "a.ts"), file("/ws/parent/nested/n.txt", "n.txt")];
    const fullStatusSpy = vi.spyOn(commands, "vcsStatus").mockResolvedValue({ status: "ok", data: all });
    vi.spyOn(commands, "vcsRoots").mockResolvedValue({
      status: "ok",
      data: roots.map((r) => ({
        root: r,
        kind: "git" as const,
        head: "main",
        headCommit: "abc",
        operation: null,
        hasRemotes: false,
        unavailable: false,
        shallow: false,
        interactiveRebase: false,
        lfs: false,
        uninitializedSubmodules: [],
        resolvedConflicts: [],
        branchRoot: r,
      })),
    });
    vi.spyOn(commands, "vcsBranchInfo").mockResolvedValue({
      status: "ok",
      data: { head: "main", headCommit: "abc", upstream: null, ahead: 0, behind: 0, operation: null },
    });
    useVcs.setState({
      available: true,
      statusLoaded: true,
      roots,
      repo: "/ws/parent",
      unavailableRoots: [],
      status: [file("/ws/parent/a.ts", "a.ts"), file("/ws/parent/nested/n.txt", "n.txt")],
      byPath: new Map(),
      branchesLoaded: false,
      stashesLoaded: false,
    });

    scheduleRepoRefresh("/ws/parent/nested", 10);
    await vi.advanceTimersByTimeAsync(20);

    expect(fullStatusSpy).toHaveBeenCalled();
    expect(statusPathsSpy).not.toHaveBeenCalled();
    expect(useVcs.getState().status.map((f) => f.path)).toEqual(["/ws/parent/a.ts", "/ws/parent/nested/n.txt"]);

    // The enclosing repository still takes the scoped read.
    scheduleRepoRefresh("/ws/parent", 10);
    await vi.advanceTimersByTimeAsync(20);
    expect(statusPathsSpy).toHaveBeenCalledWith(["/ws/parent"]);

    // Another repository's event batched with a file of the nested one: its root joins the scope.
    statusPathsSpy.mockClear();
    fullStatusSpy.mockClear();
    scheduleRepoRefresh("/ws/other", 10);
    schedulePathsRefresh(["/ws/parent/nested/n.txt"], 10);
    await vi.advanceTimersByTimeAsync(20);
    expect(fullStatusSpy).toHaveBeenCalled();
    expect(statusPathsSpy).not.toHaveBeenCalled();
  });
});
