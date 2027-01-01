/** Terminals another window of the project opened, shown here by attaching to them. */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { adoptCli, cliSession, disposeAllClis } from "./cliSessions";
import {
  adoptTerminal,
  closeTab,
  detachTab,
  getSession,
  newTab,
  syncTerminalProject,
  unbindTerminals,
  useTerminals,
  waitForTerminalRestore,
} from "./store";

let calls: { command: string; args: Record<string, unknown> }[] = [];
let attach: { resolve(): void; reject(): void };
/** What `term_list` answers. */
let live: { id: number; title: string; shown: boolean }[] = [];

const called = (command: string) => calls.filter((c) => c.command === command);
const tabs = () => useTerminals.getState().tabs;
const settle = () => new Promise((resolve) => setTimeout(resolve, 100));

beforeEach(() => {
  calls = [];
  live = [];
  let nextCallback = 1;
  const attached = new Promise<unknown>((resolve, reject) => {
    attach = {
      resolve: () => resolve({ session: { id: 7, title: "Build box" }, buffered: "" }),
      reject: () => reject({ kind: "notFound", message: "terminal session not found" }),
    };
  });
  attached.catch(() => {});
  vi.stubGlobal("__TAURI_INTERNALS__", {
    transformCallback: () => nextCallback++,
    async invoke(command: string, args: Record<string, unknown>) {
      calls.push({ command, args });
      if (command === "term_attach") return attached;
      if (command === "term_list") return live;
      if (command === "term_spawn") return { id: 11, title: "Local", pid: null };
      return null;
    },
  });
});

afterEach(() => {
  disposeAllClis(false);
  unbindTerminals();
  localStorage.clear();
  vi.unstubAllGlobals();
});

describe("a terminal another window opened", () => {
  it.each(["announced", "listed"])("leaves no tab and no other shell when it is gone by then (%s)", async (how) => {
    if (how === "listed") live = [{ id: 7, title: "Build box", shown: false }];
    syncTerminalProject("/repo");
    const own = newTab("/repo");
    if (how === "announced") adoptTerminal(7, "Build box");
    await vi.waitFor(() => expect(called("term_attach")).toHaveLength(1));
    const adopted = tabs().find((t) => t.id !== own.id)!;
    useTerminals.setState((s) => ({ activeTab: adopted.id, selected: { ...s.selected, [adopted.group]: adopted.id } }));
    const session = getSession(adopted.session)!;
    session.input("pwd\r");

    attach.reject();
    await vi.waitFor(() => expect(tabs().map((t) => t.id)).toEqual([own.id]));
    await settle();
    const { activeTab, selected, sessions } = useTerminals.getState();
    expect([activeTab, selected[own.group], Object.keys(sessions)]).toEqual([own.id, own.id, [own.session]]);
    expect(called("term_spawn")).toEqual([]);
    expect(called("term_write")).toEqual([]);
  });

  it("can be started again once it ended here", async () => {
    syncTerminalProject("/repo");
    adoptTerminal(7, "Build box");
    const session = getSession(tabs()[0]!.session)!;
    session.input("ls");
    attach.resolve();
    await vi.waitFor(() => expect(called("term_write").map((c) => c.args)).toMatchObject([{ id: 7, data: "ls" }]));
    expect(called("term_spawn")).toEqual([]);

    await session.exited(0);
    session.input("\r");
    await vi.waitFor(() => expect(session.terminalId).toBe(11));
    expect(called("term_spawn")).toHaveLength(1);
  });

  it("is left alone when its tab was closed meanwhile", async () => {
    syncTerminalProject("/repo");
    adoptTerminal(7, "Build box");
    closeTab(tabs()[0]!.id);
    attach.reject();
    await settle();
    expect(tabs()).toEqual([]);
    expect(called("term_spawn")).toEqual([]);
  });

  it("starts no other shell when it was moved to the editor meanwhile", async () => {
    syncTerminalProject("/repo");
    adoptTerminal(7, "Build box");
    const session = detachTab(tabs()[0]!.id)!;
    adoptCli("cli:1", session);
    session.input("pwd\r");
    attach.reject();
    await settle();
    expect(cliSession("cli:1")?.state.status).toBe("exited");
    expect(called("term_spawn")).toEqual([]);
    expect(called("term_write")).toEqual([]);
  });
});

it("opens a new shell for a restored tab whose terminal is gone", async () => {
  // Only a remote project's terminals outlive the page that showed them.
  syncTerminalProject("/repo", "phone:mac/repo");
  const tab = newTab("/repo");
  await getSession(tab.session)!.start();
  unbindTerminals();
  syncTerminalProject("/repo", "phone:mac/repo");
  await waitForTerminalRestore();
  await vi.waitFor(() => expect(called("term_attach")).toHaveLength(1));
  calls = [];
  attach.reject();
  await vi.waitFor(() => expect(called("term_spawn")).toHaveLength(1));
  expect(tabs()).toHaveLength(1);
});
