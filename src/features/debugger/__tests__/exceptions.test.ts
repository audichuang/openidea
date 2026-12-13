import { afterEach, describe, expect, it, vi } from "vitest";
import type { ExceptionFilter, SessionExceptionFilters } from "@/platform/ipc";

const { debugExceptionFilters, tauri } = vi.hoisted(() => ({
  debugExceptionFilters: vi.fn<() => Promise<{ status: "ok"; data: SessionExceptionFilters[] }>>(async () => ({
    status: "ok",
    data: [],
  })),
  tauri: { value: false },
}));
vi.mock("@/platform/ipc", async (importOriginal) => {
  const real = await importOriginal<typeof import("@/platform/ipc")>();
  return {
    ...real,
    isTauri: () => tauri.value,
    commands: { ...real.commands, debugExceptionFilters },
  };
});

import {
  anyException,
  clearUnsupportedExceptionClassAdapters,
  exceptionGroups,
  isFilterEnabled,
  mergeKnown,
  refreshExceptionFilters,
  sanitizeChoices,
  sanitizeConditions,
  sanitizeKnown,
  unsupportedExceptionClassAdapters,
  useExceptionBreakpoints,
} from "../breakpoints/exceptions";

const f = (filter: string, def = false): ExceptionFilter => ({
  filter,
  label: filter[0]!.toUpperCase() + filter.slice(1),
  description: null,
  default: def,
  supportsCondition: false,
});

const javaSupport = { family: "java", condition: false, classFilters: true, catchFilters: false };

describe("exception breakpoints", () => {
  afterEach(() => {
    tauri.value = false;
    debugExceptionFilters.mockReset();
    localStorage.clear();
    clearUnsupportedExceptionClassAdapters();
  });

  it("explicit choices win over adapter defaults", () => {
    expect(isFilterEnabled(f("uncaught", true), {})).toBe(true);
    expect(isFilterEnabled(f("uncaught", true), { uncaught: false })).toBe(false);
    expect(isFilterEnabled(f("raised"), { raised: true })).toBe(true);
  });

  it("groups filters by adapter with effective state", () => {
    const groups = exceptionGroups(
      { debugpy: [f("raised"), f("uncaught", true)], codelldb: [f("rust_panic")] },
      { raised: true },
    );
    expect(groups.map((g) => g.adapter)).toEqual(["codelldb", "debugpy"]);
    expect(groups[1]!.filters.map((x) => [x.filter, x.enabled])).toEqual([
      ["raised", true],
      ["uncaught", true],
    ]);
  });

  it("merges session filters into the cache without churn", () => {
    const known = { debugpy: [f("raised")] };
    expect(mergeKnown(known, [{ adapter: "debugpy", filters: [f("raised")] }])).toBe(known);
    expect(mergeKnown(known, [{ adapter: "debugpy", filters: [] }])).toBe(known);
    expect(mergeKnown(known, [{ adapter: "delve", filters: [f("panic")] }])).toEqual({ ...known, delve: [f("panic")] });
  });

  it("sanitizes persisted data", () => {
    expect(sanitizeChoices({ a: true, b: "x", c: false })).toEqual({ a: true, c: false });
    expect(sanitizeChoices([1])).toEqual({});
    expect(sanitizeKnown({ x: [f("a"), { nope: 1 }], y: "z" })).toEqual({ x: [f("a")] });
  });

  it("drops netcoredbg filters cached under their ids, so the named ones show", () => {
    const old = [{ ...f("all"), label: "all" }];
    expect(sanitizeKnown({ netcoredbg: old, debugpy: [f("raised")] })).toEqual({ debugpy: [f("raised")] });
    expect(sanitizeKnown({ netcoredbg: [f("all")] })).toEqual({ netcoredbg: [f("all")] });
  });

  it("sanitizes persisted conditions", () => {
    expect(sanitizeConditions({ "netcoredbg:all": "System.Exception", b: true })).toEqual({
      "netcoredbg:all": "System.Exception",
    });
    expect(sanitizeConditions("x")).toEqual({});
  });

  it("reads Any exception from the choices java-debug's filters were stored under", () => {
    const known = { "java-debug": [f("caught"), f("uncaught")] };
    expect(anyException(known, {})).toEqual({ caught: false, uncaught: false });
    expect(anyException(known, { "java-debug:caught": true, uncaught: true })).toEqual({
      caught: true,
      uncaught: true,
    });
    expect(anyException({}, { "java-debug:uncaught": true })).toEqual({ caught: false, uncaught: true });
  });

  it("derives unsupported exception-class adapters only from live JVM sessions without classes support", () => {
    expect(unsupportedExceptionClassAdapters([])).toEqual([]);
    expect(unsupportedExceptionClassAdapters([{ adapter: "java-debug", classes: javaSupport }])).toEqual([]);
    expect(unsupportedExceptionClassAdapters([{ adapter: "debugpy", classes: null }])).toEqual([]);
    expect(unsupportedExceptionClassAdapters([{ adapter: "java-analyzer", classes: null }])).toEqual(["java-analyzer"]);
    expect(
      unsupportedExceptionClassAdapters([
        { adapter: "kotlin-lsp", classes: null },
        { adapter: "java-debug", classes: javaSupport },
        { adapter: "java-analyzer", classes: null },
        { adapter: "java-analyzer", classes: null },
        { adapter: "js-debug", classes: null },
      ]),
    ).toEqual(["java-analyzer", "kotlin-lsp"]);
  });

  it("tracks unsupported adapters in memory during live sessions and clears them when sessions end", async () => {
    tauri.value = true;
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    debugExceptionFilters.mockResolvedValueOnce({
      status: "ok",
      data: [{ session: 1, adapter: "java-analyzer", filters: [], classes: null }],
    });

    await refreshExceptionFilters(() => true);
    expect(useExceptionBreakpoints.getState().unsupportedClassAdapters).toEqual(["java-analyzer"]);
    expect(setItem).not.toHaveBeenCalled();

    debugExceptionFilters.mockResolvedValueOnce({ status: "ok", data: [] });
    await refreshExceptionFilters(() => true);
    expect(useExceptionBreakpoints.getState().unsupportedClassAdapters).toEqual([]);
    setItem.mockRestore();
  });

  it("ignores a session the backend still lists after the frontend saw it terminate", async () => {
    tauri.value = true;
    debugExceptionFilters.mockResolvedValueOnce({
      status: "ok",
      data: [
        { session: 1, adapter: "java-analyzer", filters: [], classes: null },
        { session: 2, adapter: "java-debug", filters: [], classes: javaSupport },
      ],
    });

    await refreshExceptionFilters((id) => id === 2);
    expect(useExceptionBreakpoints.getState().unsupportedClassAdapters).toEqual([]);
  });
});
