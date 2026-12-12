import { beforeEach, expect, it, vi } from "vitest";
import type { BuildModel, MavenModel, ProjectInfo } from "@/platform/ipc";
import { IpcError } from "@/platform/ipc";
import { useProject } from "@/platform/project";
import { changedOutsideIde, loadModel, noteExternalBuildChange, noteIdeSave, syncTool, useBuild } from "./store";

const mocks = vi.hoisted(() => ({ model: vi.fn(), sync: vi.fn() }));
vi.mock("@/platform/ipc", async (original) => {
  const real = await original<typeof import("@/platform/ipc")>();
  return {
    ...real,
    isTauri: () => true,
    call: (value: unknown) => value,
    commands: {
      ...real.commands,
      buildModel: mocks.model,
      runConfigs: () => Promise.resolve([]),
      buildSync: mocks.sync,
      cancelRequest: () => Promise.resolve(),
    },
  };
});
vi.mock("@tauri-apps/api/core", async (original) => ({
  ...(await original<typeof import("@tauri-apps/api/core")>()),
  Channel: class {
    onmessage: unknown = null;
  },
}));

const maven = (stale: boolean) =>
  ({ syncedAt: 1, stale, syncError: null, profiles: [], projects: [] }) as unknown as MavenModel;
const model = (stale: boolean): BuildModel => ({ maven: maven(stale), gradle: [] });

beforeEach(() => {
  vi.clearAllMocks();
  mocks.sync.mockImplementation(() => new Promise(() => {}));
  useBuild.setState({ syncing: {} });
  useProject.setState({ project: { root: "/p", trusted: true } as ProjectInfo });
});

it("reloads a build made stale by a change outside the editor, not by an edit in it", async () => {
  mocks.model.mockResolvedValue(model(true));
  await loadModel();
  expect(mocks.sync).not.toHaveBeenCalled();

  noteExternalBuildChange();
  await loadModel();
  expect(mocks.sync).toHaveBeenCalledTimes(1);
  expect(mocks.sync.mock.calls[0]![0]).toBe("maven");
  expect(useBuild.getState().model?.maven?.stale).toBe(true);
});

it("leaves an up-to-date build alone after an external change", async () => {
  mocks.model.mockResolvedValue(model(false));
  noteExternalBuildChange();
  await loadModel();
  expect(mocks.sync).not.toHaveBeenCalled();
});

it("tells the IDE's own saves of a build file apart from changes made outside it", () => {
  noteIdeSave("/p/pom.xml", 1000);
  expect(changedOutsideIde(["/p/pom.xml"], 2000)).toBe(false);
  // A tool rewrites the same file later, while it is still open in a tab.
  expect(changedOutsideIde(["/p/pom.xml"], 10_000)).toBe(true);
  // Never saved by the IDE: a VCS update.
  expect(changedOutsideIde(["/p/core/pom.xml"], 2000)).toBe(true);
  noteIdeSave("/p/pom.xml", 20_000);
  expect(changedOutsideIde(["/p/pom.xml", "/p/core/pom.xml"], 20_500)).toBe(true);
});

it("reloads only stale workspace members on external changes and keeps Reload All explicit", async () => {
  const roots = Array.from({ length: 10 }, (_, i) => `/ws/member-${i}`);
  useProject.setState({
    project: { root: "/ws", trusted: true, workspace: { version: 1, name: "ws", projects: roots } } as ProjectInfo,
  });
  const build = {
    ...model(true),
    maven: {
      ...maven(true),
      staleRoots: [roots[3], roots[7]],
      projects: roots.flatMap((projectRoot) => [{ projectRoot }, { projectRoot }]),
    },
  };
  mocks.model.mockResolvedValue(build);
  mocks.sync.mockResolvedValue(model(false));
  noteExternalBuildChange();
  await loadModel();
  await vi.waitFor(() => expect(useBuild.getState().syncing.maven).toBeUndefined());
  expect(mocks.sync.mock.calls.map((args) => args[4])).toEqual([roots[3], roots[7]]);
  mocks.sync.mockClear();
  await loadModel();
  await syncTool("maven");
  expect(mocks.sync.mock.calls.map((args) => args[4])).toEqual(roots);
});

it("targets the attached primary explicitly and accepts older workspace models", async () => {
  const root = "/ws";
  const other = "/other";
  useProject.setState({
    project: { root, trusted: true, workspace: { version: 1, name: "ws", projects: [root, other] } } as ProjectInfo,
  });
  const build = {
    ...model(true),
    maven: { ...maven(true), projects: [{ projectRoot: null }, { projectRoot: other }] },
  };
  mocks.model
    .mockResolvedValueOnce({ ...build, maven: { ...build.maven, staleRoots: [root] } })
    .mockResolvedValue(build);
  mocks.sync.mockResolvedValue(model(false));
  const reload = async () => {
    mocks.sync.mockClear();
    noteExternalBuildChange();
    await loadModel();
    await vi.waitFor(() => expect(useBuild.getState().syncing.maven).toBeUndefined());
    return mocks.sync.mock.calls.map((args) => args[4]);
  };
  expect(await reload()).toEqual([root]);
  expect(await reload()).toEqual([null, other]);
});

it.each([false, true])(
  "reloads members an external change made stale during another reload (cancelled: %s)",
  async (cancelled) => {
    const [a, b] = ["/ws/a", "/ws/b"];
    useProject.setState({
      project: { root: "/ws", trusted: true, workspace: { version: 1, name: "ws", projects: [a, b] } } as ProjectInfo,
    });
    const stale = (staleRoots: string[]) => ({
      ...model(true),
      maven: { ...maven(true), staleRoots, projects: [{ projectRoot: a }, { projectRoot: b }] },
    });
    let finishA = (_: BuildModel) => {};
    let stopA = (_: Error) => {};
    mocks.sync
      .mockImplementationOnce(
        () =>
          new Promise((resolve, reject) => {
            finishA = resolve;
            stopA = reject;
          }),
      )
      .mockResolvedValue(model(false));
    mocks.model
      .mockResolvedValueOnce(stale([a]))
      .mockResolvedValueOnce(stale([a, b]))
      .mockResolvedValue(stale([b]));
    noteExternalBuildChange();
    await loadModel();
    // B changes outside the IDE while A is still reloading.
    noteExternalBuildChange();
    await loadModel();
    // Stop in the status bar cancels the request without clearing anything else.
    if (cancelled) stopA(new IpcError({ kind: "cancelled", message: "cancelled" } as never));
    else finishA(model(false));
    await vi.waitFor(() => expect(useBuild.getState().syncing.maven).toBeUndefined());
    await vi.waitFor(() => expect(mocks.sync.mock.calls.map((args) => args[4])).toEqual(cancelled ? [a] : [a, b]));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(mocks.sync).toHaveBeenCalledTimes(cancelled ? 1 : 2);
  },
);
