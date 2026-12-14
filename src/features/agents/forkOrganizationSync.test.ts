import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { forkOrganizationSync } from "./forkOrganizationSync";
import { changeOrganize, receiveOrganization, startOrganizationSync, stopOrganizationSync } from "./organizationSync";
import { EMPTY_ORGANIZE, loadOrganize } from "./organize";
import type { AgentTask } from "@/bindings";
import { useAgents } from "./storeState";

const organize = vi.hoisted(() => vi.fn());
vi.mock("@/platform/ipc", async (original) => ({
  ...(await original<typeof import("@/platform/ipc")>()),
  commands: { agentOrganize: organize },
}));

const ROOT = "/project-a";

beforeEach(() => {
  localStorage.clear();
  organize.mockReset();
  const task = { id: "t1", cwd: ROOT } as AgentTask;
  useAgents.setState({ organizeRoot: ROOT, organize: EMPTY_ORGANIZE, tasks: new Map([["t1", task]]) });
});
afterEach(() => {
  stopOrganizationSync();
  forkOrganizationSync.upstream = false;
});

it("keeps the task list on this desktop by default (fork #1123)", async () => {
  expect(startOrganizationSync(ROOT)).toBeUndefined();
  changeOrganize((list) => ({ ...list, pinned: ["t1"] }));
  receiveOrganization(1, { groups: [], groupOf: {}, pinned: [], order: {} });
  await Promise.resolve();
  expect(organize).not.toHaveBeenCalled();
  expect(useAgents.getState().organize.pinned).toEqual(["t1"]);
  expect(loadOrganize(ROOT).pinned).toEqual(["t1"]);
});

it("syncs through the host with upstream's behaviour switched on", async () => {
  forkOrganizationSync.upstream = true;
  organize.mockResolvedValue({ status: "ok", data: [false, 0, { groups: [], groupOf: {}, pinned: [], order: {} }] });
  await startOrganizationSync(ROOT);
  expect(organize).toHaveBeenCalledWith(ROOT, 0, null);
});
