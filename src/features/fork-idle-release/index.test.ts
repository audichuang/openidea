import { beforeEach, describe, expect, it, vi } from "vitest";

const state = vi.hoisted(() => ({
  project: { root: "/p" } as object | null,
  lightEdit: false,
  remote: false,
  dirty: [] as number[],
  untitled: [] as number[],
  processes: [] as { name: string }[],
  agents: [] as { id: string; title: string }[],
  terminals: [] as { id: number }[] | null,
  busy: new Set<number>(),
}));

vi.mock("@tauri-apps/api/window", () => ({ getCurrentWindow: vi.fn() }));
vi.mock("@/platform/ipc", () => ({
  call: (p: Promise<unknown>) => p,
  isTauri: () => false,
  onIdeEvent: vi.fn(),
  commands: {
    termList: () => (state.terminals ? Promise.resolve(state.terminals) : Promise.reject(new Error("down"))),
    termIsBusy: (id: number) => Promise.resolve(state.busy.has(id)),
  },
}));
vi.mock("@/platform/project", () => ({
  startupLaunchHandled: () => Promise.resolve(),
  useProject: { getState: () => ({ project: state.project, lightEdit: state.lightEdit }) },
}));
vi.mock("@/platform/remote", () => ({ isRemoteWindow: () => state.remote }));
vi.mock("@/workbench/contributions", () => ({
  maybeEditorService: () => ({ dirtyDocumentIds: () => state.dirty, untitledDirtyDocumentIds: () => state.untitled }),
  runningProcesses: () => Promise.resolve(state.processes),
  runningAgentTasks: () => Promise.resolve(state.agents),
}));

const { canRelease, idleReleaseMinutes } = await import("./index");

beforeEach(() => {
  Object.assign(state, {
    project: { root: "/p" },
    lightEdit: false,
    remote: false,
    dirty: [],
    untitled: [],
    processes: [],
    agents: [],
    terminals: [],
    busy: new Set(),
  });
});

describe("canRelease", () => {
  it("releases an idle local project window", async () => {
    state.terminals = [{ id: 1 }];
    expect(await canRelease()).toBe(true);
  });

  it.each([
    ["no project", () => (state.project = null)],
    ["LightEdit", () => (state.lightEdit = true)],
    ["a remote window", () => (state.remote = true)],
    ["unsaved changes", () => (state.dirty = [3])],
    ["an unsaved new file", () => (state.untitled = [4])],
    ["a running process", () => (state.processes = [{ name: "App" }])],
    ["a running agent task", () => (state.agents = [{ id: "a", title: "Task" }])],
    ["a terminal running a command", () => ((state.terminals = [{ id: 1 }, { id: 2 }]), state.busy.add(2))],
    ["terminals that cannot be listed", () => (state.terminals = null)],
  ])("keeps the window with %s", async (_, arrange) => {
    arrange();
    expect(await canRelease()).toBe(false);
  });
});

describe("idleReleaseMinutes", () => {
  it("defaults to 30 and keeps 0 as off", () => {
    expect(idleReleaseMinutes(null)).toBe(30);
    expect(idleReleaseMinutes({ general: {} })).toBe(30);
    expect(idleReleaseMinutes({ general: { releaseIdleWindowMinutes: 0 } })).toBe(0);
    expect(idleReleaseMinutes({ general: { releaseIdleWindowMinutes: 5 } })).toBe(5);
  });
});
