/* oxlint-disable no-await-in-loop -- each step follows the one before */
/**
 * A terminal from one page to the next, with what the user, the shell and the backend do in a random order
 * (fixed seeds). The shells are simulated; xterm and the DOM events are real.
 */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { getContext } from "@/platform/context";
import { usePlatform } from "@/platform/platformInfo";
import { disableRemote, enableRemote } from "@/platform/remote";
import { endWokenTab, setWokenTab } from "@/platform/wokenTab";
import { provideToolWindowService, type ToolWindowService } from "@/workbench/contributions";
import { adoptCli, allCliSessions, disposeAllClis } from "./cliSessions";
import type { TerminalSession } from "./session";
import {
  allSessions,
  closeTab,
  detachTab,
  newTab,
  syncTerminalProject,
  terminalsForHibernate,
  unbindTerminals,
  useTerminals,
} from "./store";

type Args = Record<string, unknown>;
type Page = NonNullable<Awaited<ReturnType<typeof terminalsForHibernate>>>;

interface Shell {
  id: number;
  alive: boolean;
  input: string;
  /** Lines printed, numbered from 1. */
  printed: number;
  writes: number;
  cols: number;
  rows: number;
  /** Output the page was sent, or since it hibernated. */
  sent: number;
  since: string;
  show: ((chunk: string) => void) | null;
}

const SEEDS = Array.from({ length: 150 }, (_, i) => i + 1);
const STEPS = 120;

function random(seed: number) {
  return () => {
    seed = (seed + 0x6d2b79f5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/** The shell a terminal shows, also while it is on its way there: as the store tells. */
const shellId = (session: TerminalSession) => session.persistedTerminalId ?? session.state.terminalId;

class World {
  shells = new Map<number, Shell>();
  /** Answers on their way to the page. */
  replies: { command: string; deliver: () => void }[] = [];
  parked: { page: Page; ids: number[] } | null = null;
  /** The shells the page is being given: nobody else has them. */
  given: number[] = [];
  pageOpen = true;
  remote = false;
  wrong: string[] = [];
  /** What was typed, by the shell it was typed for. */
  typed = new Map<number, string[]>();
  closing = new Set<number>();
  panes = new Map<TerminalSession, HTMLElement>();
  /** The shell each terminal showed last. */
  shellOf = new Map<TerminalSession, number>();
  asked: { page: Page; writes: Map<number, number> } | null = null;
  composing: { session: TerminalSession; text: string } | null = null;
  size = { cols: 80, rows: 24 };
  private serial = 0;
  private next = 20;

  constructor(private readonly rand: () => number) {}

  pick<T>(from: readonly T[]): T | undefined {
    return from[Math.floor(this.rand() * from.length)];
  }

  invoke(command: string, args: Args): unknown {
    if (!this.pageOpen) return new Promise(() => {});
    if (command === "remote_invoke") {
      if (/^term_/.test(String(args.cmd)) && args.cmd !== "term_list")
        this.wrong.push("to the host: " + String(args.cmd));
      return args.cmd === "term_list" ? "[]" : "null";
    }
    const shell = this.shells.get(args.id as number);
    const hold = (value: unknown, refused = false) =>
      new Promise((resolve, reject) =>
        this.replies.push({ command, deliver: () => (refused ? reject(value as Error) : resolve(value)) }),
      );
    switch (command) {
      case "term_spawn": {
        const id = ++this.next;
        const channel = args.onOutput as { onmessage: (chunk: string) => void };
        const options = { cols: 80, rows: 24, ...(args as { cols?: number; rows?: number }) };
        const created: Shell = {
          id,
          alive: true,
          input: "",
          printed: 0,
          writes: 0,
          cols: options.cols,
          rows: options.rows,
          sent: 0,
          since: "",
          show: (chunk) => channel.onmessage(chunk),
        };
        this.shells.set(id, created);
        return { id, title: "zsh", pid: null };
      }
      case "term_list":
        return [...this.shells.values()].filter((s) => s.alive).map((s) => ({ id: s.id, title: "zsh", shown: true }));
      case "window_group_parked": {
        const { parked } = this;
        if (!parked) return hold(null);
        this.parked = null;
        this.given = parked.ids;
        return hold(parked.page);
      }
      case "term_attach": {
        if (!shell) return hold({ kind: "notFound", message: "Terminal not found" }, true);
        const buffered = shell.since;
        shell.since = "";
        shell.sent = 0;
        const channel = args.onOutput as { onmessage: (chunk: string) => void };
        shell.show = (chunk) => channel.onmessage(chunk);
        const session = { id: shell.id, title: "zsh", cwd: "/repo", commandRunning: false };
        return hold({ session, buffered, exited: !shell.alive, code: shell.alive ? null : 0 });
      }
      case "term_write":
        if (!shell?.alive) {
          this.wrong.push("input for a shell that is gone: " + JSON.stringify(args.data));
          return hold({ kind: "notFound", message: "Terminal not found" }, true);
        }
        shell.input += String(args.data);
        shell.writes++;
        return hold(null);
      case "term_resize":
        if (shell) Object.assign(shell, { cols: args.cols, rows: args.rows, writes: shell.writes + 1 });
        return null;
      case "term_kill":
      case "term_release":
        if (shell?.alive && !this.closing.has(shell.id)) this.wrong.push("ended shell " + shell.id);
        if (shell) shell.alive = false;
        return null;
      default:
        return null;
    }
  }

  sessions(): TerminalSession[] {
    return [...new Set([...allSessions(), ...allCliSessions()])];
  }

  /** A terminal that takes what the user types: one that is not drawn again yet has no field. */
  private target() {
    const shown = this.sessions().filter((s) => this.panes.has(s) && s.term.textarea && s.state.status !== "exited");
    return this.pick(shown.filter((s) => shellId(s) !== null));
  }

  private token(session: TerminalSession, kind: string) {
    const token = kind + ++this.serial + "z";
    const id = shellId(session)!;
    this.typed.set(id, [...(this.typed.get(id) ?? []), token]);
    return token;
  }

  private compose(session: TerminalSession, type: string, data: string) {
    const textarea = session.term.textarea!;
    if (type === "compositionend") textarea.value += data;
    textarea.dispatchEvent(new CompositionEvent(type, { data, bubbles: true }));
  }

  endComposition() {
    const { composing } = this;
    this.composing = null;
    if (!composing || composing.session.state.status === "exited") return;
    this.compose(composing.session, "compositionend", composing.text);
  }

  closePage() {
    // The window is destroyed: nothing of the page reaches the backend any more.
    this.pageOpen = false;
    this.replies = [];
    this.given = [];
    this.asked = null;
    this.composing = null;
    this.panes.clear();
    this.shellOf.clear();
    disposeAllClis();
    unbindTerminals();
    document.body.replaceChildren();
  }

  private readonly actions: [string, number, () => void | Promise<void>][] = [
    [
      "type",
      8,
      () => {
        const session = this.composing ? undefined : this.target();
        if (!session) return;
        for (const key of this.token(session, "k")) {
          const init = { key, keyCode: key.toUpperCase().charCodeAt(0), bubbles: true, cancelable: true };
          session.term.textarea!.dispatchEvent(new KeyboardEvent("keydown", init));
          session.term.textarea!.dispatchEvent(new KeyboardEvent("keyup", init));
        }
      },
    ],
    [
      "paste",
      5,
      () => {
        const session = this.composing ? undefined : this.target();
        if (!session) return;
        const text = (this.rand() < 0.5 ? "\x1b[A" : "") + this.token(session, "p");
        const event = new Event("paste", { bubbles: true, cancelable: true });
        const getData = (type: string) => (type === "text/plain" ? text : "");
        Object.defineProperty(event, "clipboardData", { value: { getData, files: [], types: ["text/plain"] } });
        session.term.textarea!.dispatchEvent(event);
      },
    ],
    [
      "send too early",
      5,
      () => {
        // Neither a menu's paste nor the IDE reaches a shell whose terminal is not drawn again.
        const session = this.pick(this.sessions().filter((s) => this.woken && s.state.status === "starting"));
        if (this.rand() < 0.5) session?.paste("early");
        else session?.send("early");
      },
    ],
    [
      "start composing",
      3,
      () => {
        const session = this.composing ? undefined : this.target();
        if (!session) return;
        // The tab has to be selected for that, and a selected one does not hibernate.
        this.asked = null;
        this.composing = { session, text: this.token(session, "c") };
        this.compose(session, "compositionstart", "");
        this.compose(session, "compositionupdate", this.composing.text);
      },
    ],
    [
      "commit",
      5,
      async () => {
        this.endComposition();
        // No key comes before xterm has read the text.
        await vi.advanceTimersByTimeAsync(5);
      },
    ],
    [
      "resize",
      3,
      () => {
        this.size = { cols: 70 + Math.floor(this.rand() * 50), rows: 20 + Math.floor(this.rand() * 15) };
        for (const session of this.panes.keys()) session.refit();
      },
    ],
    [
      "print",
      10,
      () => {
        const shell = this.pick([...this.shells.values()].filter((s) => s.alive));
        if (!shell) return;
        const chunk = "\r\n<" + shell.id + ":" + ++shell.printed + ">" + (this.rand() < 0.2 ? "\x1b[6n" : "");
        if (this.parked?.ids.includes(shell.id) || this.given.includes(shell.id)) shell.since += chunk;
        else if (shell.show) {
          shell.sent++;
          shell.show(chunk);
        }
      },
    ],
    [
      "shell ends",
      1,
      () => {
        // One that ends just before its page hears that it is attached is missed on main too.
        if (this.replies.some((r) => r.command === "term_attach")) return;
        const shell = this.pick([...this.shells.values()].filter((s) => s.alive && !this.given.includes(s.id)));
        if (!shell) return;
        shell.alive = false;
        if (this.parked?.ids.includes(shell.id)) return;
        // As the page's listener for the event does.
        for (const s of this.sessions()) if (s.state.terminalId === shell.id) void s.exited(0);
      },
    ],
    [
      "show or hide",
      4,
      () => {
        const session = this.pick(this.sessions());
        if (!session || this.composing) return;
        const pane = this.panes.get(session);
        if (pane) {
          session.detach(pane);
          this.panes.delete(session);
        } else this.show(session);
      },
    ],
    [
      "to the editor",
      1,
      () => {
        const tab = this.pick(useTerminals.getState().tabs);
        const session = tab && !this.composing && this.rand() < 0.4 ? detachTab(tab.id) : undefined;
        if (session) adoptCli("cli-" + ++this.serial, session);
      },
    ],
    [
      "close a tab",
      1,
      () => {
        const { tabs } = useTerminals.getState();
        const tab = this.pick(tabs);
        if (!tab || tabs.length < 2 || this.composing) return;
        const session = allSessions().find((s) => s.key === tab.session);
        const id = session && shellId(session);
        if (id) this.closing.add(id);
        if (session) this.panes.delete(session);
        closeTab(tab.id);
      },
    ],
    [
      "host",
      3,
      () => {
        // Only the shells of a hibernated tab stay here then; what main does with others is not changed.
        if (this.woken && this.pageOpen) this.toggleHost();
      },
    ],
    [
      "ask to hibernate",
      14,
      async () => {
        if (!this.pageOpen || this.asked || getContext().endedTerminal) return;
        const writes = new Map([...this.shells.values()].map((s) => [s.id, s.writes]));
        const page = await Promise.race([terminalsForHibernate(), vi.advanceTimersByTimeAsync(20).then(() => null)]);
        if (page && this.composing && this.composing.session.state.status !== "exited")
          this.wrong.push("hibernates while text is composed");
        if (page) this.asked = { page, writes };
      },
    ],
    [
      "hibernate",
      18,
      () => {
        const { asked } = this;
        this.asked = null;
        if (!asked || this.remote || getContext().endedTerminal) return;
        const shells = [...this.shells.values()].filter((s) => s.alive);
        const asDrawn = (s: Shell) => {
          const screen = asked.page.screens.find((drawn) => drawn.id === s.id);
          if (!screen || asked.writes.get(s.id) !== s.writes || screen.chunks !== s.sent) return false;
          if (screen.cols !== s.cols || screen.rows !== s.rows) this.wrong.push("drawn at another size");
          return true;
        };
        if (!shells.length || shells.length !== asked.page.screens.length || !shells.every(asDrawn)) return;
        this.parked = { page: asked.page, ids: shells.map((s) => s.id) };
        for (const shell of shells) shell.show = null;
        this.closePage();
      },
    ],
    ["wake", 25, () => void (!this.pageOpen && this.wake())],
    ["answer", 25, () => this.answer()],
    [
      "quiet",
      12,
      async () => {
        // All is answered, as before a tab has been idle for long enough.
        this.endComposition();
        if (this.remote) this.toggleHost();
        await this.arrive();
      },
    ],
    ["time", 12, async () => void (await vi.advanceTimersByTimeAsync(this.pick([1, 20, 60, 150, 1000])!))],
  ];

  woken = false;

  wake() {
    this.pageOpen = true;
    this.woken = true;
    this.hibernations++;
    setWokenTab("dormant-1");
    syncTerminalProject("/repo");
  }
  hibernations = 0;

  show(session: TerminalSession) {
    const pane = document.createElement("div");
    pane.tabIndex = -1;
    document.body.append(pane);
    session.term.options.scrollbar = { width: 0 };
    // jsdom measures no cell.
    (session as unknown as { fit: { proposeDimensions: () => unknown } }).fit.proposeDimensions = () => this.size;
    this.panes.set(session, pane);
    session.attach(pane);
  }

  answer() {
    const reply = this.pick(this.replies);
    if (!reply) return;
    this.replies.splice(this.replies.indexOf(reply), 1);
    reply.deliver();
  }

  async step(): Promise<string> {
    const total = this.actions.reduce((sum, [, weight]) => sum + weight, 0);
    let at = this.rand() * total;
    const [name, , run] = this.actions.find(([, weight]) => (at -= weight) < 0)!;
    await run();
    await this.settled();
    return name;
  }

  async settled() {
    for (let i = 0; i < 30; i++) await Promise.resolve();
    if (this.given.length && !this.replies.some((r) => r.command === "window_group_parked")) this.given = [];
  }

  /** What holds after every step. */
  check() {
    const problems = [...this.wrong];
    const sessions = this.pageOpen ? this.sessions() : [];
    for (const session of sessions) {
      const id = shellId(session);
      if (id != null) this.shellOf.set(session, id);
      const shell = this.shells.get(this.shellOf.get(session) ?? -1);
      if (session.state.status === "exited" && shell?.alive)
        problems.push("live shell " + shell.id + " shown as ended");
    }
    for (const shell of this.shells.values()) {
      const inOrder = (shell.input.match(/[kpc]\d+z/g) ?? []).join();
      if (!(this.typed.get(shell.id) ?? []).join().startsWith(inOrder)) problems.push("wrong input " + inOrder);
      if (!shell.alive || this.closing.has(shell.id)) continue;
      const shown = sessions.filter((s) => shellId(s) === shell.id).length;
      const asleep = [...(this.parked?.ids ?? []), ...this.given].filter((id) => id === shell.id).length;
      if (shown + asleep !== 1) problems.push("shell " + shell.id + " has " + (shown + asleep) + " owners");
    }
    return problems;
  }

  private toggleHost() {
    this.remote = !this.remote;
    const host = { commands: ["term_list", "term_attach", "term_write", "term_release"], target: { kind: "ssh" } };
    if (this.remote) enableRemote(host as unknown as Parameters<typeof enableRemote>[0]);
    else disableRemote();
  }

  /** Everything on its way arrives. */
  private async arrive() {
    for (let i = 0; i < 12; i++) {
      while (this.replies.length) {
        this.answer();
        await this.settled();
      }
      await vi.advanceTimersByTimeAsync(100);
      await this.settled();
    }
  }

  async finish() {
    if (!this.pageOpen) this.wake();
    this.endComposition();
    await this.arrive();
    const problems = this.check();
    for (const session of this.sessions()) {
      const shell = this.shells.get(this.shellOf.get(session) ?? -1);
      if (!shell) continue;
      if (session.state.status !== (shell.alive ? "running" : "exited")) problems.push("is " + session.state.status);
      const buffer = session.term.buffer.active;
      let text = "";
      for (let i = 0; i < buffer.length; i++) text += buffer.getLine(i)!.translateToString(true);
      const numbers = [...text.matchAll(/<(\d+):(\d+)>/g)].map((m) => m[1] + ":" + m[2]).join();
      const expected = Array.from({ length: shell.printed }, (_, i) => shell.id + ":" + (i + 1)).join();
      if (numbers !== expected) problems.push("shows " + numbers + " of " + expected);
    }
    for (const shell of this.shells.values()) {
      if (!shell.alive || this.closing.has(shell.id)) continue;
      // Without what a paste adds, and the answers to the questions printed.
      // eslint-disable-next-line no-control-regex
      const input = shell.input.replace(/\x1b\[(\d+;\d+R|A|20[01]~)/g, "");
      const typed = (this.typed.get(shell.id) ?? []).join("");
      if (input !== typed) problems.push("shell " + shell.id + " read " + input + " of " + typed);
    }
    return problems;
  }
}

let world: World;
const { os: platform } = usePlatform.getState();

beforeEach(() => {
  vi.useFakeTimers();
  provideToolWindowService({ hide: () => {} } as unknown as ToolWindowService);
});

afterEach(() => {
  world.pageOpen = false;
  disableRemote();
  endWokenTab();
  disposeAllClis();
  unbindTerminals();
  localStorage.clear();
  document.body.replaceChildren();
  usePlatform.setState({ os: platform });
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

let hibernations = 0;

it.each(SEEDS)("keeps every shell, its input and its output (seed %i)", async (seed) => {
  const rand = random(seed);
  const os = ["macos", "windows", "linux"][seed % 3]!;
  usePlatform.setState({ os });
  world = new World(rand);
  let callback = 1;
  vi.stubGlobal("__TAURI_INTERNALS__", {
    transformCallback: () => callback++,
    invoke: async (command: string, args: Args) => world.invoke(command, args),
  });
  syncTerminalProject("/repo");
  await world.settled();
  for (let i = 0; i < 2; i++) {
    newTab("/repo");
    const session = allSessions().at(-1)!;
    void session.start();
    await world.settled();
    world.show(session);
  }
  await vi.advanceTimersByTimeAsync(200);
  const steps: string[] = [];
  for (let i = 0; i < STEPS; i++) {
    steps.push(await world.step());
    for (const session of world.pageOpen ? world.sessions() : [])
      if (!world.panes.has(session) && !steps.includes("show or hide")) world.show(session);
    expect(world.check(), steps.join(", ")).toEqual([]);
  }
  expect(await world.finish(), steps.join(", ")).toEqual([]);
  hibernations += world.hibernations;
});

it("hibernated often enough to mean something", () => {
  expect(hibernations).toBeGreaterThan(SEEDS.length);
});
