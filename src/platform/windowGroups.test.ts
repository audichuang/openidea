import { beforeEach, describe, expect, it, vi } from "vitest";
import { reorderedTabs } from "./windowGroups";

const windowGroupRestore = vi.fn();
const windowGroupCurrent = vi.fn();

vi.mock("@/platform/ipc", async (orig) => {
  const real = await orig<typeof import("@/platform/ipc")>();
  return {
    ...real,
    isTauri: () => true,
    commands: {
      ...real.commands,
      windowGroupRestore: (...a: unknown[]) => windowGroupRestore(...a),
      windowGroupCurrent: (...a: unknown[]) => windowGroupCurrent(...a),
    },
  };
});
vi.mock("@tauri-apps/api/webviewWindow", () => ({
  getCurrentWebviewWindow: () => ({ listen: async () => () => {} }),
}));

const { installWindowGroups } = await import("./windowGroups");
const { startupProjectDecided } = await import("./forkStartupProject");
const {
  provideStartupLaunch,
  markStartupLaunchedProject,
  startupLaunchHandled,
  useProject,
  _resetStartupLaunchForTests,
} = await import("@/platform/project");

beforeEach(() => {
  windowGroupRestore.mockReset().mockResolvedValue({ status: "ok", data: null });
  windowGroupCurrent.mockReset().mockResolvedValue({ status: "ok", data: [] });
  _resetStartupLaunchForTests();
  provideStartupLaunch(Promise.resolve());
  useProject.setState({ project: null, lightEdit: false });
});

describe("project window order", () => {
  const tabs = ["a", "b", "c"].map((label) => ({ label, name: label, current: label === "b", root: `/${label}` }));
  it("moves a tab across its neighbours without changing the source or active window", () => {
    expect(reorderedTabs(tabs, "a", "c")).toEqual(["b", "c", "a"]);
    expect(reorderedTabs(tabs, "c", "a")).toEqual(["c", "a", "b"]);
    expect(tabs.map((t) => t.label)).toEqual(["a", "b", "c"]);
    expect(tabs.find((t) => t.current)?.label).toBe("b");
  });
  it("ignores external drags and missing targets", () => {
    expect(reorderedTabs(tabs, "outside", "b")).toEqual(["a", "b", "c"]);
    expect(reorderedTabs(tabs, "a", "outside")).toEqual(["a", "b", "c"]);
  });
});

describe("installWindowGroups", () => {
  it("waits for this window's startup project before restoring", async () => {
    const dispose = installWindowGroups();
    try {
      // Welcome may still be reopening the last project: restoring now would reopen it elsewhere.
      await new Promise((r) => setTimeout(r, 0));
      expect(windowGroupRestore).not.toHaveBeenCalled();
      startupProjectDecided();
      await vi.waitFor(() => expect(windowGroupRestore).toHaveBeenCalledOnce());
    } finally {
      dispose();
    }
  });

  it("restores the last session's windows once, when the project came from the session restore", async () => {
    useProject.setState({ project: { root: "/p/last" } as never });
    const dispose = installWindowGroups();
    try {
      startupProjectDecided();
      await startupLaunchHandled();
      await new Promise((r) => setTimeout(r, 0));
      expect(windowGroupRestore).toHaveBeenCalledOnce();
    } finally {
      dispose();
    }
  });

  it("does not restore the last session's windows when the startup launch opened the project", async () => {
    provideStartupLaunch(
      Promise.resolve().then(() => {
        useProject.setState({ project: { root: "/p/launch" } as never });
        markStartupLaunchedProject();
      }),
    );
    const dispose = installWindowGroups();
    try {
      startupProjectDecided();
      await startupLaunchHandled();
      await new Promise((r) => setTimeout(r, 0));
      expect(windowGroupRestore).not.toHaveBeenCalled();
    } finally {
      dispose();
    }
  });

  it("waits for a launch installed after welcome already settled the startup project", async () => {
    startupProjectDecided();
    let finish!: () => void;
    provideStartupLaunch(new Promise((resolve) => (finish = resolve)));
    const dispose = installWindowGroups();
    try {
      await new Promise((r) => setTimeout(r, 0));
      expect(windowGroupRestore).not.toHaveBeenCalled();
      markStartupLaunchedProject();
      finish();
      await new Promise((r) => setTimeout(r, 0));
      expect(windowGroupRestore).not.toHaveBeenCalled();
    } finally {
      dispose();
    }
  });

  // fork: restores while the window stays on welcome, once its startup project is known (FORK.md,
  // window groups, the user's call 2026-12-13), not when a project opens later as upstream does.
  it("restores them at startup also when the window stays on welcome", async () => {
    const dispose = installWindowGroups();
    try {
      startupProjectDecided();
      await startupLaunchHandled();
      await new Promise((r) => setTimeout(r, 0));
      expect(windowGroupRestore).toHaveBeenCalledOnce();
    } finally {
      dispose();
    }
  });
});
