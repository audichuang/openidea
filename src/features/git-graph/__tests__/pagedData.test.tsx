import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Branch, Commit } from "@/bindings";

const vcsLog = vi.fn();
let tags: string[] = [];
vi.mock("@/platform/ipc", async (importOriginal) => {
  const real = await importOriginal<typeof import("@/platform/ipc")>();
  const ok = (data: unknown) => Promise.resolve({ status: "ok", data });
  return {
    ...real,
    commands: {
      ...real.commands,
      vcsLog: (repo: string, q: unknown) => vcsLog(repo, q),
      vcsBranches: () => ok([{ name: "main", remote: false, commit: history[0] } as Branch]),
      vcsTags: () => ok(tags),
    },
  };
});

import { NEXT_PAGE, PAGE, useGraphData, type GraphFilters } from "../data";

interface Query {
  skip: number;
  limit: number;
  branches: string[];
  listOnly?: boolean;
}

let history: string[] = [];
const ids = (n: number, prefix = "c") => Array.from({ length: n }, (_, i) => `${prefix}${i}`);
const page = (q: Query) => ({
  status: "ok" as const,
  data: history.slice(q.skip, q.skip + q.limit).map((id) => ({ id, parents: [], refs: [] }) as unknown as Commit),
});
const queries = () => vcsLog.mock.calls.map(([, q]) => q as Query);
const ALL: GraphFilters = { branches: [], showRemotes: true };

const open = async () => {
  const hook = renderHook((p) => useGraphData("/repo", p.filters, p.version), {
    initialProps: { filters: ALL, version: 0 },
  });
  await waitFor(() => expect(hook.result.current.commits).toHaveLength(PAGE));
  const shown = () => hook.result.current.commits.map((c) => c.id);
  const more = () => act(async () => hook.result.current.loadMore());
  return { ...hook, shown, more };
};

beforeEach(() => {
  tags = [];
  history = ids(PAGE + NEXT_PAGE + 50);
  vcsLog.mockReset();
  vcsLog.mockImplementation(async (_repo: string, q: Query) => page(q));
});

describe("graph pages", () => {
  it("asks for many commits at once and adds them to the graph a page at a time", async () => {
    const { shown, more, result } = await open();
    await more();
    expect(shown()).toEqual(history.slice(0, 2 * PAGE));
    await more();
    expect(shown()).toEqual(history.slice(0, 3 * PAGE));
    expect(vcsLog).toHaveBeenCalledTimes(2);
    // oxlint-disable-next-line no-await-in-loop -- each page follows the previous one
    while (shown().length < PAGE + NEXT_PAGE) await more();
    expect(vcsLog).toHaveBeenCalledTimes(2);
    expect(result.current.done).toBe(false);
    await more();
    expect(queries().map((q) => [q.skip, q.limit])).toEqual([
      [0, PAGE],
      [PAGE, NEXT_PAGE],
      [PAGE + NEXT_PAGE, NEXT_PAGE],
    ]);
    expect(queries().every((q) => q.listOnly)).toBe(true);
    expect(shown()).toEqual(history);
    expect(result.current.done).toBe(true);
    await more();
    expect(vcsLog).toHaveBeenCalledTimes(3);
  });

  it("starts over at the first page when the filter changes or on Refresh", async () => {
    const { shown, more, rerender, result } = await open();
    // Commits of the old list are still waiting to be shown.
    await more();
    history = ids(PAGE + 10, "f");
    rerender({ filters: { ...ALL, branches: ["main"] }, version: 0 });
    await waitFor(() => expect(shown()).toEqual(history.slice(0, PAGE)));
    await more();
    expect(shown()).toEqual(history);
    act(() => result.current.reload());
    await waitFor(() => expect(shown()).toEqual(history.slice(0, PAGE)));
    await more();
    expect(shown()).toEqual(history);
  });

  it("drops the commits waiting to be shown when a refresh finds new ones", async () => {
    const { shown, more, rerender, result } = await open();
    await more();
    history = [...ids(3, "new"), ...history];
    rerender({ filters: ALL, version: 1 });
    await waitFor(() => expect(shown()).toEqual(history.slice(0, PAGE)));
    // oxlint-disable-next-line no-await-in-loop -- each page follows the previous one
    while (!result.current.done) await more();
    expect(shown()).toEqual(history);
  });

  it("asks again for the commits waiting to be shown after a refresh that moved no ref", async () => {
    const full = ids(PAGE + 1000);
    history = full.slice(0, PAGE + 450);
    const { shown, more, rerender, result } = await open();
    await more();
    // Fetch Full History: more commits below, the same branches and tags.
    history = full;
    rerender({ filters: ALL, version: 1 });
    await act(async () => {});
    expect(shown()).toEqual(full.slice(0, 2 * PAGE));
    // oxlint-disable-next-line no-await-in-loop -- each page follows the previous one
    while (!result.current.done) await more();
    expect(shown()).toEqual(full);
  });

  it("is not done while the last commits wait to be shown", async () => {
    history = ids(PAGE + PAGE + 1);
    const { shown, more, result } = await open();
    await more();
    expect(result.current.done).toBe(false);
    await more();
    expect(result.current.done).toBe(true);
    expect(shown()).toEqual(history);
  });

  it("neither repeats nor misses commits when new ones arrive while a page loads", async () => {
    const { shown, more, rerender, result } = await open();
    let deliver = () => {};
    vcsLog.mockImplementationOnce(
      (_repo: string, q: Query) => new Promise((resolve) => (deliver = () => resolve(page(q)))),
    );
    await more();
    // Three commits land: the page in flight now starts three commits early.
    history = [...ids(3, "new"), ...history];
    rerender({ filters: ALL, version: 1 });
    await waitFor(() => expect(shown()).toEqual(history.slice(0, PAGE)));
    await act(async () => deliver());
    expect(shown()).toEqual(history.slice(0, PAGE));
    // oxlint-disable-next-line no-await-in-loop -- each page follows the previous one
    while (!result.current.done) await more();
    expect(shown()).toEqual(history);
  });
});
