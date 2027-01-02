/** Which project the terminal binds to once its runtime is loaded, and when a new tab waits. */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const runtime = vi.hoisted(() => ({
  syncTerminalProject: vi.fn(),
  isWaking: vi.fn(() => false),
  waitForTerminalRestore: vi.fn(() => Promise.resolve()),
}));
vi.mock("./runtime", () => runtime);

let useProject: (typeof import("@/platform/project"))["useProject"];
let useRemote: (typeof import("@/platform/remote"))["useRemote"];
const show = (root: string) => useProject.setState({ project: { root } as never });
let loader: typeof import("./loader");
beforeEach(async () => {
  vi.resetModules();
  ({ useProject } = await import("@/platform/project"));
  ({ useRemote } = await import("@/platform/remote"));
  loader = await import("./loader");
  show("/repo");
});
afterEach(() => {
  vi.resetAllMocks();
  useProject.setState({ project: null });
  useRemote.setState({ session: null });
});

describe("the terminal runtime", () => {
  it("is not bound to a local project the window leaves for a host", async () => {
    useRemote.setState({ session: { root: "/srv", target: { kind: "ssh" } } as never });
    await loader.loadTerminalRuntime();
    expect(runtime.syncTerminalProject.mock.calls).toEqual([[null]]);
  });

  it("opens a new tab at once when no hibernated terminal comes back", async () => {
    runtime.waitForTerminalRestore.mockReturnValueOnce(new Promise(() => {}));
    expect(await loader.runtimeForNewTab()).not.toBeNull();
    expect(runtime.syncTerminalProject.mock.calls).toEqual([["/repo"]]);
  });

  it("opens no tab in a project or on a host the window went to meanwhile", async () => {
    runtime.isWaking.mockReturnValue(true);
    const leave = [
      () => show("/other"),
      () => useRemote.setState({ session: { root: "/srv", target: { kind: "ssh" } } as never }),
      () => {},
    ];
    const opened = [];
    for (const change of leave) {
      runtime.waitForTerminalRestore.mockImplementationOnce(async () => change());
      // oxlint-disable-next-line no-await-in-loop -- one after another
      opened.push((await loader.runtimeForNewTab()) !== null);
      show("/repo");
      useRemote.setState({ session: null });
    }
    runtime.isWaking.mockReturnValue(false);
    expect(opened).toEqual([false, false, true]);
  });
});
