/** A hibernated tab's terminals: what the page hands over, and how the next page shows them again. */
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { getContext, setContext } from "@/platform/context";
import { usePlatform } from "@/platform/platformInfo";
import { useProject } from "@/platform/project";
import { disableRemote, enableRemote, useRemote } from "@/platform/remote";
import { registerAction } from "@/platform/actions";
import { installKeyboardDispatcher } from "@/platform/keymap";
import { askForWokenTerminal, endWokenTab, setWokenTab, watchForWokenTab } from "@/platform/wokenTab";
import { provideNotificationService } from "@/workbench/contributions";
import { useToolWindowLayout } from "@/workbench/toolwindows/store";
import { adoptCli, disposeAllClis } from "./cliSessions";
import { installTerminalKeys } from "./keys";
import { runtimeForNewTab } from "./loader";
import { storageKey } from "./persist";
import {
  adoptTerminal,
  allSessions,
  closeTab,
  detachTab,
  getSession,
  isWaking,
  newTab,
  renameTab,
  selectTab,
  splitTab,
  syncTerminalProject,
  terminalsForHibernate,
  unbindTerminals,
  useTerminals,
  waitForTerminalRestore,
} from "./store";

type Args = Record<string, unknown>;
let calls: { command: string; args: Args }[] = [];
let answers: Record<string, (args: Args) => unknown> = {};
let next = 20;

const called = (command: string) => calls.filter((c) => c.command === command);
const tabs = () => useTerminals.getState().tabs;
const settle = () => new Promise((resolve) => setTimeout(resolve, 100));
const text = (key: string) => {
  const buffer = getSession(key)!.term.buffer.active;
  const lines = Array.from({ length: buffer.length }, (_, i) => buffer.getLine(i)!.translateToString(true));
  return lines.join("\n").trim();
};
/** Sends `chunks` to the page as the PTY does. */
const print = (args: Args, ...chunks: string[]) =>
  chunks.forEach((chunk) => (args.onOutput as { onmessage: (m: string) => void }).onmessage(chunk));
const shell = async (...chunks: string[]) => {
  const tab = newTab("/repo");
  await getSession(tab.session)!.start();
  print(called("term_spawn").at(-1)!.args as { onOutput: unknown } as Args, ...chunks);
  return tab;
};
const ime = () => (allSessions()[0] as unknown as { ime: { hasPendingInput: boolean } }).ime;
const attached = (id: number, more: Args = {}) => ({
  session: { id, title: "zsh", cwd: "/repo/src" },
  buffered: "",
  exited: false,
  code: null,
  ...more,
});
/** A page of the project that hibernated with one shell, and the next one opened for its tab. */
const hibernated = async () => {
  syncTerminalProject("/repo");
  const tab = await shell("one\r\n", "$ unsent");
  renameTab(tab.id, "build");
  await waitForTerminalRestore();
  const terminals = (await terminalsForHibernate())!;
  unbindTerminals();
  calls = [];
  answers.window_group_parked = () => terminals;
  setWokenTab("dormant-1");
  return terminals;
};

/** An element of the page to show a terminal in. */
const pane = () => {
  const el = document.createElement("div");
  el.tabIndex = -1;
  document.body.appendChild(el);
  return el;
};
const typeKey = (el: HTMLElement, key: string, keyCode: number) => {
  el.dispatchEvent(new KeyboardEvent("keydown", { key, keyCode, bubbles: true, cancelable: true, composed: true }));
  el.dispatchEvent(new KeyboardEvent("keyup", { key, keyCode, bubbles: true, composed: true }));
};
const pasteInto = (el: HTMLElement, text: string) => {
  const event = new Event("paste", { bubbles: true, cancelable: true, composed: true });
  Object.defineProperty(event, "clipboardData", {
    value: { getData: (t: string) => (t === "text/plain" ? text : ""), files: [], types: ["text/plain"] },
  });
  el.dispatchEvent(event);
};
const written = () =>
  called("term_write")
    .map((c) => c.args.data)
    .join("");
/** The page opened for the tab, with the answer to term_attach held back. `focused`: as it was left. */
const woken = async (screenTail = "", focused = false) => {
  syncTerminalProject("/repo");
  await shell("one\r\n", "$ unsent" + screenTail);
  await waitForTerminalRestore();
  const terminals = (await terminalsForHibernate())!;
  unbindTerminals();
  calls = [];
  answers.window_group_parked = () => terminals;
  setWokenTab("dormant-1", focused);
  let answer!: (value: unknown) => void;
  answers.term_attach = () => new Promise((resolve) => (answer = resolve));
  syncTerminalProject("/repo");
  await vi.waitFor(() => expect(called("term_attach")).toHaveLength(1));
  const session = allSessions()[0]!;
  session.term.options.scrollbar = { width: 0 };
  // jsdom measures no cell.
  (session as unknown as { fit: { proposeDimensions: () => unknown } }).fit.proposeDimensions = () => ({
    cols: 80,
    rows: 24,
  });
  const el = pane();
  // As the tool window and the pane have it.
  const window = document.createElement("section");
  window.dataset.toolwindow = "terminal";
  window.tabIndex = -1;
  window.append(el);
  document.body.append(window);
  el.addEventListener("focus", () => session.focus());
  session.attach(el);
  return {
    session,
    el,
    window,
    answer: (more: Args = {}) => answer(attached(21, more)),
    args: called("term_attach")[0]!.args,
  };
};

beforeEach(() => {
  calls = [];
  next = 20;
  answers = {
    term_list: () => [],
    term_spawn: () => ({ id: ++next, title: "Local", pid: null }),
  };
  let nextCallback = 1;
  vi.stubGlobal("__TAURI_INTERNALS__", {
    transformCallback: () => nextCallback++,
    async invoke(command: string, args: Args) {
      calls.push({ command, args });
      return (await answers[command]?.(args)) ?? null;
    },
  });
});

const { os } = usePlatform.getState();
afterEach(() => {
  usePlatform.setState({ os });
  disableRemote();
  unbindTerminals();
  endWokenTab();
  document.body.replaceChildren();
  localStorage.clear();
  vi.unstubAllGlobals();
});

describe("handing over the terminals", () => {
  beforeEach(async () => {
    syncTerminalProject("/repo");
    await waitForTerminalRestore();
  });

  it("gives each tab's screen and how much output it has in it", async () => {
    const first = await shell("$ ", "unsent");
    await shell("% ");
    const terminals = (await terminalsForHibernate())!;
    expect(terminals.screens.map((s) => [s.id, s.chunks])).toEqual([
      [21, 2],
      [22, 1],
    ]);
    expect(terminals.screens[0]!.content).toContain("$ unsent");
    expect(JSON.parse(terminals.layout).tabs.map((t: { terminalId: number }) => t.terminalId)).toEqual([21, 22]);
    // The page goes on as before.
    expect(getSession(first.session)!.state.status).toBe("running");
  });

  it("tells whether a terminal had the focus", async () => {
    const tab = await shell("$ ");
    const session = getSession(tab.session)!;
    session.term.options.scrollbar = { width: 0 };
    session.attach(pane());
    await vi.waitFor(() => expect(session.term.textarea).toBeTruthy());
    const focused = async () =>
      (await vi.waitFor(async () => (await terminalsForHibernate()) ?? Promise.reject(new Error("busy")))).focused;
    expect(await focused()).toBe(false);
    session.focus();
    expect(await focused()).toBe(true);
  });

  it("gives nothing while the clipboard is read for a paste", async () => {
    await shell("$ ");
    answers.clipboard_file_list = () => [];
    let read!: (text: string) => void;
    answers.clipboard_image = () => null;
    answers.clipboard_text = () => new Promise((resolve) => (read = resolve));
    const pasted = allSessions()[0]!.pasteClipboard();
    await vi.waitFor(() => expect(read).toBeDefined());
    expect(await terminalsForHibernate()).toBeNull();
    read("");
    await pasted;
    await settle();
    expect(await terminalsForHibernate()).not.toBeNull();
  });

  it("gives nothing while output arrives", async () => {
    await shell("$ ");
    const { term } = allSessions()[0]!;
    const write = term.write.bind(term);
    vi.spyOn(term, "write").mockImplementationOnce((data, done) => {
      print(called("term_spawn")[0]!.args, "more");
      write(data, done);
    });
    expect(await terminalsForHibernate()).toBeNull();
  });

  it.each([
    ["a shell still starts", () => void newTab("/repo")],
    ["a program runs in place of a shell", () => void newTab("/repo", "top", { program: "top", args: [] })],
    ["input is on its way", () => allSessions()[0]!.input("ls\r")],
    ["an input method has text to send", () => vi.spyOn(ime(), "hasPendingInput", "get").mockReturnValue(true)],
    ["a shell has ended", () => void allSessions()[0]!.exited(0)],
    ["a full-screen program is shown", () => print(called("term_spawn")[0]!.args, "\x1b[?1049h")],
  ])("gives nothing while %s", async (_, change) => {
    await shell("$ ");
    answers.term_write = () => new Promise(() => {});
    change();
    expect(await terminalsForHibernate()).toBeNull();
  });
});

describe("the page opened for a hibernated tab", () => {
  it("shows the terminal as it was, then what came since, and starts no shell", async () => {
    await hibernated();
    const since = "\r\nlate\x1b[6n\x1b[c";
    answers.term_attach = (args) => {
      print(args, "\r\nlast");
      return attached(21, { buffered: since });
    };
    syncTerminalProject("/repo");
    expect([isWaking(), tabs()]).toEqual([true, []]);
    await waitForTerminalRestore();
    const session = getSession(tabs()[0]!.session)!;
    await vi.waitFor(() => expect(session.state.status).toBe("running"));
    await vi.waitFor(() => expect(text(session.key)).toBe("one\n$ unsent\nlate\nlast"));
    expect(tabs().map((t) => t.customName)).toEqual(["build"]);
    expect(session.state).toMatchObject({ terminalId: 21, cwd: "/repo/src" });
    session.input("x");
    await vi.waitFor(() => expect(called("term_write")).toHaveLength(1));
    // Neither question of the output was answered a second time.
    expect(called("term_write")[0]!.args).toMatchObject({ id: 21, data: "x" });
    expect(called("term_spawn")).toEqual([]);
    expect(called("term_attach")).toHaveLength(1);
  });

  it("keeps the tab of a shell that ended meanwhile, with its output", async () => {
    await hibernated();
    answers.term_attach = () => attached(21, { buffered: "\r\nbye", exited: true, code: 3 });
    syncTerminalProject("/repo");
    await waitForTerminalRestore();
    await settle();
    const session = getSession(tabs()[0]!.session)!;
    expect(session.state).toMatchObject({ status: "exited", exitCode: 3 });
    expect(text(session.key)).toMatch(/^one\n\$ unsent\nbye\n\[Process completed \(exit code 3\)\]/);
    expect(called("term_spawn")).toEqual([]);
  });

  it("ends the shell of a tab closed while it is drawn", async () => {
    await hibernated();
    let attach!: (value: unknown) => void;
    answers.term_attach = () => new Promise((resolve) => (attach = resolve));
    syncTerminalProject("/repo");
    await vi.waitFor(() => expect(called("term_attach")).toHaveLength(1));
    closeTab(tabs()[0]!.id);
    attach(attached(21));
    await vi.waitFor(() => expect(called("term_kill").map((c) => c.args)).toEqual([{ id: 21 }]));
    expect(called("term_spawn")).toEqual([]);
  });

  it("opens a new tab only after the terminals are back", async () => {
    const terminals = await hibernated();
    const saved = localStorage.getItem(storageKey("/repo"));
    let claim!: (value: unknown) => void;
    answers.window_group_parked = () => new Promise((resolve) => (claim = resolve));
    answers.term_attach = () => attached(21);
    useProject.setState({ project: { root: "/repo" } as never });
    const opened = runtimeForNewTab().then((rt) => rt!.newTab("/repo"));
    await vi.waitFor(() => expect(called("window_group_parked")).toHaveLength(1), 20_000);
    await settle();
    expect(tabs()).toEqual([]);
    expect(localStorage.getItem(storageKey("/repo"))).toBe(saved);
    claim(terminals);
    const own = await opened;
    expect(tabs().map((t) => t.customName ?? t.id)).toEqual(["build", own.id]);
    expect(useTerminals.getState().activeTab).toBe(own.id);
    useProject.setState({ project: null });
  });

  it("opens new shells for the saved tabs when the old ones are gone", async () => {
    await hibernated();
    answers.window_group_parked = () => null;
    syncTerminalProject("/repo");
    await waitForTerminalRestore();
    expect(tabs().map((t) => t.customName)).toEqual(["build"]);
    expect(called("term_attach")).toEqual([]);
    expect(isWaking()).toBe(false);
  });

  it("does not hibernate again before the output that came first is drawn", async () => {
    await hibernated();
    let answer!: (value: unknown) => void;
    answers.term_attach = (args) => {
      print(args, "\r\nearly");
      return new Promise((resolve) => (answer = resolve));
    };
    syncTerminalProject("/repo");
    await vi.waitFor(() => expect(called("term_attach")).toHaveLength(1));
    answer(attached(21));
    expect(await terminalsForHibernate()).toBeNull();
    await waitForTerminalRestore();
    expect((await terminalsForHibernate())!.screens[0]!.content).toContain("early");
  });

  it("attaches to the shell here when the window went to a host while it starts", async () => {
    await hibernated();
    const host = { target: { kind: "ssh" }, commands: ["term_attach"] } as unknown as Parameters<
      typeof enableRemote
    >[0];
    answers.term_attach = () => attached(21);
    const off = useTerminals.subscribe(({ tabs: shown }) => {
      if (shown.length && !useRemote.getState().session) enableRemote(host);
    });
    syncTerminalProject("/repo");
    await settle();
    off();
    expect(called("term_attach")).toHaveLength(1);
  });

  it("leaves a host's project its own tabs", async () => {
    await hibernated();
    syncTerminalProject("/srv/app", "ssh://box/srv/app");
    expect([isWaking(), called("window_group_parked")]).toEqual([false, []]);
  });

  it("keeps the tab awake while a shell that ended asleep is shown", async () => {
    await hibernated();
    answers.term_attach = () => attached(21, { exited: true, code: 3 });
    syncTerminalProject("/repo");
    await vi.waitFor(() => expect(getContext().endedTerminal).toBe(true));
    allSessions()[0]!.input("\r");
    await vi.waitFor(() => expect(called("term_spawn")).toHaveLength(1));
    expect(getContext().endedTerminal).toBe(false);
  });
});

describe("a woken terminal, from asleep to usable", () => {
  /** The keys as the app routes them, with an editor that has `got` what reached it. */
  const routed = () => {
    const editor = document.createElement("textarea");
    document.body.append(editor);
    const got: string[] = [];
    editor.addEventListener("keydown", (e) => got.push(e.key));
    const ran: string[] = [];
    const action = (id: string, run = () => {}) => registerAction({ id, title: id, run: () => (ran.push(id), run()) });
    const offs = [
      installTerminalKeys(),
      installKeyboardDispatcher(),
      action("toolwindow.focusEditor", () => editor.focus()),
      action("editor.duplicate"),
    ];
    const press = (key: string, init: KeyboardEventInit = {}) => {
      const keyCode = key.length === 1 ? key.toUpperCase().charCodeAt(0) : key === "Escape" ? 27 : 0;
      const event = new KeyboardEvent("keydown", {
        key,
        code: key.length === 1 ? `Key${key.toUpperCase()}` : key,
        keyCode,
        bubbles: true,
        cancelable: true,
        composed: true,
        ...init,
      });
      const el = document.activeElement?.shadowRoot?.activeElement ?? document.activeElement ?? document.body;
      el.dispatchEvent(event);
      el.dispatchEvent(
        new KeyboardEvent("keyup", {
          key,
          keyCode,
          bubbles: true,
          composed: true,
        }),
      );
      return event;
    };
    onTestFinished(() => offs.forEach((off) => off()));
    return { editor, got, ran, press, action };
  };
  const press = (el: Element) => el.dispatchEvent(new Event("pointerdown", { bubbles: true, composed: true }));
  const ready = async (session: NonNullable<ReturnType<typeof getSession>>) => {
    await waitForTerminalRestore();
    await vi.waitFor(() => expect(session.term.textarea).toBeTruthy());
    await settle();
  };
  const hasFocus = (session: NonNullable<ReturnType<typeof getSession>>) =>
    session.host.contains(document.activeElement) && session.host.shadowRoot!.activeElement === session.term.textarea;

  it("drops a key pressed while it is restored, and stays without the focus until it is asked for", async () => {
    watchForWokenTab();
    const { editor, got, ran, press: key } = routed();
    const { session, el, window, answer } = await woken("", true);
    window.focus();
    const reached = vi.fn();
    document.addEventListener("keydown", reached);
    // Escape goes to the editor from a tool window, ⌘D and Ctrl+D are the editor's.
    const pressed = [key("l"), key("Escape"), key("d", { metaKey: true }), key("d", { ctrlKey: true }), key("Tab")];
    answer();
    key("s");
    await ready(session);
    document.removeEventListener("keydown", reached);
    expect(pressed.every((e) => e.defaultPrevented)).toBe(true);
    expect([got, editor.value, ran, reached.mock.calls, written()]).toEqual([[], "", [], [], ""]);
    expect(document.activeElement).toBe(document.body);
    key("x");
    expect(written()).toBe("");
    press(el);
    el.focus();
    expect(hasFocus(session)).toBe(true);
    typeKey(session.term.textarea!, "y", 89);
    await vi.waitFor(() => expect(written()).toBe("y"));
  });

  it("drops what is pressed before its tool window has the focus", async () => {
    watchForWokenTab();
    const { got, ran, press: key } = routed();
    const { session, answer } = await woken("", true);
    (document.activeElement as HTMLElement).blur();
    key("l");
    key("d", { metaKey: true });
    answer();
    await ready(session);
    expect([got, ran, written(), document.activeElement]).toEqual([[], [], "", document.body]);
  });

  it("takes the focus when it is ready if it had it when the tab went to sleep", async () => {
    watchForWokenTab();
    const { press: key } = routed();
    const { session, answer } = await woken("", true);
    // The shortcut that selected the tab is still held.
    key("Meta", { metaKey: true });
    key("2", { metaKey: true, repeat: true });
    answer();
    await ready(session);
    expect(hasFocus(session)).toBe(true);
    for (const typed of "lsla") typeKey(session.term.textarea!, typed, typed.toUpperCase().charCodeAt(0));
    await vi.waitFor(() => expect(written()).toBe("lsla"));
  });

  it("does not take a focus it did not have", async () => {
    watchForWokenTab();
    const { editor, got, press: key } = routed();
    const { session, answer } = await woken();
    editor.focus();
    const typed = key("a");
    answer();
    await ready(session);
    // The editor beside it works as ever.
    expect([typed.defaultPrevented, got, document.activeElement]).toEqual([false, ["a"], editor]);
  });

  it("does not count the shortcut that shows it as a key pressed, nor its release", async () => {
    watchForWokenTab();
    const { editor, press: key, action } = routed();
    const { session, window, answer } = await woken();
    onTestFinished(
      action("toolwindow.terminal", () => {
        askForWokenTerminal();
        window.focus();
        session.focus();
      }),
    );
    editor.focus();
    key("a");
    key("Alt", { altKey: true });
    key("F12", { altKey: true });
    key("F12", { altKey: true, repeat: true });
    document.activeElement!.dispatchEvent(new KeyboardEvent("keyup", { key: "Alt", bubbles: true }));
    answer();
    await ready(session);
    expect(hasFocus(session)).toBe(true);
  });

  it.each([
    ["the editor", false],
    ["the terminal", true],
  ])("follows a click on %s while it is restored", async (_, terminal) => {
    watchForWokenTab();
    const { editor, press: key } = routed();
    const { session, el, window, answer } = await woken("", true);
    window.focus();
    key("a");
    const clicked = terminal ? el : editor;
    press(clicked);
    clicked.focus();
    answer();
    await ready(session);
    expect(terminal ? hasFocus(session) : document.activeElement === editor).toBe(true);
    expect(written()).toBe("");
  });

  it.each([
    ["asked for with its shortcut", true],
    ["only shown", false],
  ])("is drawn while hidden, and takes the focus when it is %s", async (_, asked) => {
    watchForWokenTab();
    const { editor, press: key } = routed();
    const { session, el, window, answer } = await woken("", true);
    session.detach(el);
    window.hidden = true;
    editor.focus();
    key("a");
    answer();
    await waitForTerminalRestore();
    await settle();
    expect([session.state.status, session.term.textarea, document.activeElement]).toEqual([
      "running",
      undefined,
      editor,
    ]);
    window.hidden = false;
    session.attach(el);
    if (asked) {
      askForWokenTerminal();
      window.focus();
      session.focus();
    }
    await vi.waitFor(() => expect(session.term.textarea).toBeTruthy());
    await settle();
    expect(asked ? hasFocus(session) : document.activeElement === editor).toBe(true);
    expect(written()).toBe("");
  });

  it("does not interrupt text composed elsewhere, nor take the rest of it", async () => {
    watchForWokenTab();
    const { editor } = routed();
    const { session, answer } = await woken("", true);
    editor.focus();
    editor.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
    answer();
    await ready(session);
    editor.dispatchEvent(new CompositionEvent("compositionend", { data: "你好", bubbles: true }));
    expect([document.activeElement, written()]).toEqual([editor, ""]);
  });

  it("has no field to type, paste or compose in until it is drawn", async () => {
    const { session, el, answer, args } = await woken("\x1b[?2004h");
    print(args, "\r\nEARLY");
    await settle();
    expect(session.term.textarea).toBeUndefined();
    pasteInto(el.firstElementChild as HTMLElement, "one");
    pasteInto(el.firstElementChild as HTMLElement, "\x1b[Atwo");
    session.send("x");
    answer({ buffered: "\r\nsince" });
    await vi.waitFor(() => expect(session.term.textarea).toBeTruthy(), {
      interval: 1,
    });
    expect([session.state.status, text(session.key).endsWith("since\nEARLY")]).toEqual(["running", true]);
    await settle();
    expect(written()).toBe("");
    pasteInto(session.term.textarea!, "a\nb");
    await vi.waitFor(() => expect(written()).toBe("\x1b[200~a\rb\x1b[201~"));
  });

  it("can be started again only once it is drawn", async () => {
    const { session, answer } = await woken();
    answer({ exited: true, code: 0 });
    session.input("\r");
    await vi.waitFor(() => expect(session.state.status).toBe("exited"));
    expect(called("term_spawn")).toEqual([]);
    await vi.waitFor(() => expect(text(session.key)).toContain("[Process completed]"));
    session.input("\r");
    await vi.waitFor(() => expect(called("term_spawn")).toHaveLength(1));
  });

  it("is not started again from its menu while it is drawn", async () => {
    const { session, answer } = await woken();
    const write = session.term.write.bind(session.term);
    vi.spyOn(session.term, "write").mockImplementation((data, done) => {
      if (data === "") {
        void session.exited(0, true);
        session.restart();
      }
      write(data, done);
    });
    answer();
    await vi.waitFor(() => expect(session.state.status).toBe("exited"));
    await settle();
    expect([called("term_spawn"), text(session.key)]).toEqual([[], expect.stringContaining("unsent")]);
  });

  it("keeps a directory and a command that arrived before the answer", async () => {
    const { session, answer, args } = await woken();
    print(args, "\x1b]133;C\x07\x1b]133;D;0\x07\x1b]7;file://mac/repo/new\x07");
    answer({
      session: { id: 21, title: "zsh", cwd: "/repo/src", commandRunning: true },
    });
    await ready(session);
    expect(session.state).toMatchObject({
      status: "running",
      cwd: "/repo/new",
      commandRunning: false,
    });
  });

  it("sends nothing to a shell that had ended", async () => {
    const notify = vi.fn();
    provideNotificationService({ notify } as unknown as Parameters<typeof provideNotificationService>[0]);
    answers.term_write = () => Promise.reject({ kind: "notFound", message: "Terminal 21 not found" });
    const { session, el, answer } = await woken();
    pasteInto(el.firstElementChild as HTMLElement, "\x1b[Atext");
    answer({ exited: true, code: 0 });
    await vi.waitFor(() => expect(session.state.status).toBe("exited"));
    await settle();
    expect([called("term_write"), notify.mock.calls]).toEqual([[], []]);
  });

  it("shows a live shell as running when its pane left the screen", async () => {
    const { session, el, answer, args } = await woken();
    await settle();
    session.detach(el);
    print(args, " EARLY");
    answer({ buffered: " late" });
    await settle();
    await settle();
    expect(session.state).toMatchObject({ status: "running", terminalId: 21 });
    expect(text(session.key)).toBe("one\n$ unsent late EARLY");
  });

  it("draws what came first at the size its shell still has", async () => {
    const { session, answer, args } = await woken();
    (session as unknown as { fit: { proposeDimensions: () => unknown } }).fit.proposeDimensions = () => ({
      cols: 100,
      rows: 30,
    });
    const write = session.term.write.bind(session.term);
    const sizes: unknown[] = [];
    vi.spyOn(session.term, "write").mockImplementation((data, done) => {
      if (typeof data === "string" && data) sizes.push([session.term.cols, data.length > 14 ? "screen" : data.trim()]);
      write(data, done);
    });
    print(args, "\r\nEARLY");
    answer({ buffered: "\r\nsince" });
    await vi.waitFor(() => expect(session.state.status).toBe("running"));
    await settle();
    expect(sizes.map((s) => (s as [number, string])[0])).toEqual(sizes.map(() => 80));
    expect(called("term_resize").map((c) => c.args)).toEqual([{ id: 21, cols: 100, rows: 30 }]);
  });

  it("answers nothing its shell asked while it slept or was not drawn yet, but what it asks later", async () => {
    const { session, answer, args } = await woken();
    print(args, "\r\nfirst\x1b[6n");
    const running = {
      id: 21,
      title: "zsh",
      cwd: "/repo/src",
      commandRunning: true,
    };
    answer({ session: running, buffered: "\x1b[6n\r\nsince\x1b[c" });
    await ready(session);
    expect(written()).toBe("");
    print(args, "\x1b[6n");
    await vi.waitFor(() => expect(written()).toBe("\x1b[4;6R"));
  });

  it("keeps the tab awake from the moment its shells are asked for until they are drawn", async () => {
    const { session, answer } = await woken();
    expect(getContext().endedTerminal).toBe(true);
    answer();
    await vi.waitFor(() => expect(session.state.status).toBe("running"));
    expect(getContext().endedTerminal).toBe(false);
  });

  it("adopts nothing of a host the window went to while its shells were asked for", async () => {
    await hibernated();
    const saved = localStorage.getItem(storageKey("/repo"));
    const host = { commands: ["term_list", "term_attach", "term_release"], target: { kind: "ssh" } };
    answers.window_group_parked = () => {
      enableRemote(host as unknown as Parameters<typeof enableRemote>[0]);
      return null;
    };
    answers.remote_invoke = (a) =>
      JSON.stringify(a.cmd === "term_list" ? [{ id: 51, title: "theirs", shown: false }] : attached(51));
    syncTerminalProject("/repo");
    await waitForTerminalRestore();
    await settle();
    // Nor does it open new shells there for the saved tabs, which are kept.
    expect(called("remote_invoke").map((c) => c.args.cmd)).not.toContain("term_attach");
    expect(allSessions()).toEqual([]);
    syncTerminalProject("/srv/app", "ssh://box/srv/app");
    expect(localStorage.getItem(storageKey("/repo"))).toBe(saved);
  });

  it("has the prompt, the shell's PATH and its history file again", async () => {
    const marks = "\x1b]133;OpenIDEA;Env;PATH=/opt/bin\x07\x1b]133;OpenIDEA;History;zsh;/home/.zsh_history\x07";
    syncTerminalProject("/repo");
    await shell(marks + "one\r\n$ \x1b]133;B\x07unsent");
    await waitForTerminalRestore();
    const terminals = (await terminalsForHibernate())!;
    unbindTerminals();
    calls = [];
    answers.window_group_parked = () => terminals;
    answers.term_attach = () => attached(21);
    setWokenTab("dormant-1");
    syncTerminalProject("/repo");
    await vi.waitFor(() => expect(allSessions()[0]?.state.status).toBe("running"));
    const session = allSessions()[0] as unknown as {
      promptEnd: { x: number; marker: { line: number } } | null;
      shellEnv: Record<string, string>;
      historySource: string;
    };
    expect([session.promptEnd?.x, session.promptEnd?.marker.line, session.shellEnv, session.historySource]).toEqual([
      2,
      1,
      { PATH: "/opt/bin" },
      "zsh;/home/.zsh_history",
    ]);
  });

  it("attaches and types here when the window went to a host meanwhile", async () => {
    const { session, answer } = await woken();
    useRemote.setState({
      session: { commands: ["term_list", "term_write"] } as unknown as ReturnType<typeof useRemote.getState>["session"],
    });
    answer();
    await vi.waitFor(() => expect(session.state.status).toBe("running"));
    session.input("x");
    await vi.waitFor(() => expect(called("term_write").map((c) => c.args)).toEqual([{ id: 21, data: "x" }]));
    expect(isWaking()).toBe(false);
    useRemote.setState({ session: null });
  });

  it("shows nothing, and takes no focus, when the shells are of another folder", async () => {
    await hibernated();
    const notify = vi.fn();
    provideNotificationService({ notify } as unknown as Parameters<typeof provideNotificationService>[0]);
    answers.window_group_parked = () => Promise.reject({ kind: "invalidInput", message: "No local project open" });
    useToolWindowLayout.setState({ focusRequest: { id: "terminal", seq: 1 } });
    syncTerminalProject("/repo");
    await waitForTerminalRestore();
    expect([isWaking(), tabs(), notify.mock.calls, called("term_attach")]).toEqual([false, [], [], []]);
    expect(useToolWindowLayout.getState().focusRequest).toBeNull();
  });

  it("gives the focus to the pane clicked last, also when another one is ready later", async () => {
    syncTerminalProject("/repo");
    const left = await shell("left $ ");
    splitTab(left.id, "horizontal");
    await allSessions()[1]!.start();
    print(called("term_spawn")[1]!.args, "right $ ");
    selectTab(left.id);
    await waitForTerminalRestore();
    const terminals = await vi.waitFor(
      async () => (await terminalsForHibernate()) ?? Promise.reject(new Error("busy")),
    );
    unbindTerminals();
    answers.window_group_parked = () => terminals;
    const attach = new Map<number, (value: unknown) => void>();
    answers.term_attach = ({ id }) => new Promise((resolve) => attach.set(id as number, resolve));
    watchForWokenTab();
    setWokenTab("dormant-1", true);
    syncTerminalProject("/repo");
    await vi.waitFor(() => expect(attach.size).toBe(2));
    const window = document.createElement("section");
    window.dataset.toolwindow = "terminal";
    document.body.append(window);
    const panes = allSessions().map((session) => {
      session.term.options.scrollbar = { width: 0 };
      const el = pane();
      window.append(el);
      el.addEventListener("focus", () => session.focus());
      session.attach(el);
      return { session, el };
    });
    const clicked = panes[1]!;
    press(clicked.el);
    clicked.el.focus();
    for (const id of [22, 21]) {
      attach.get(id)!(attached(id));
      // oxlint-disable-next-line no-await-in-loop -- one after another
      await settle();
    }
    await ready(panes[0]!.session);
    expect(panes.map((p) => hasFocus(p.session))).toEqual([false, true]);
  });

  it("leaves a field of its own the focus", async () => {
    watchForWokenTab();
    const { session, window, answer } = await woken("", true);
    const find = document.createElement("input");
    window.append(find);
    press(find);
    find.focus();
    answer();
    await ready(session);
    expect(document.activeElement).toBe(find);
  });

  it("reads no clipboard for a paste that is asked for meanwhile", async () => {
    usePlatform.setState({ os: "macos" });
    const { session, answer } = await woken();
    answers.clipboard_text = () => "late\n";
    answers.clipboard_file_list = () => [];
    await session.pasteClipboard();
    answer();
    await ready(session);
    expect([called("clipboard_text"), written()]).toEqual([[], ""]);
    await session.pasteClipboard();
    await vi.waitFor(() => expect(written()).toBe("late\r"));
  });

  it("copies nothing that was copied while it slept", async () => {
    const { session, answer, args } = await woken();
    const copy = (text: string) => `\x1b]52;c;${btoa(text)}\x07`;
    answer({ buffered: copy("old") });
    await ready(session);
    expect(called("clipboard_write_text")).toEqual([]);
    print(args, copy("new"));
    await vi.waitFor(() => expect(called("clipboard_write_text")).toHaveLength(1));
  });

  it("is ready only with the modes of all output that came first", async () => {
    const { session, answer, args } = await woken();
    const write = session.term.write.bind(session.term);
    let parses = 0;
    // Its output is drawn four times a second.
    vi.spyOn(document, "hidden", "get").mockReturnValue(true);
    onTestFinished(() => void vi.restoreAllMocks());
    print(args, "first");
    vi.spyOn(session.term, "write").mockImplementation((data, done) => {
      // While the output that came first is drawn.
      if (data === "" && ++parses === 2) print(args, "\x1b[?2004h\x1b[6n");
      write(data, done);
    });
    answer();
    await vi.waitFor(() => expect(session.term.textarea).toBeTruthy(), { interval: 1 });
    expect(session.term.modes.bracketedPasteMode).toBe(true);
    await settle();
    expect(written()).toBe("");
  });

  it("does not get the focus from its tool window later, once a key was pressed", async () => {
    watchForWokenTab();
    const { press: key } = routed();
    const { session, answer } = await woken("", true);
    useToolWindowLayout.setState({ focusRequest: { id: "terminal", seq: 1 } });
    key("l");
    answer();
    await ready(session);
    expect([useToolWindowLayout.getState().focusRequest, hasFocus(session)]).toEqual([null, false]);
  });

  it("holds the key that gives the focus up when it only waits for room to open", async () => {
    const { session, el, window, answer } = await woken("", true);
    // As in the app, where the window watches for keys before the features do.
    const { ran, press: key } = routed();
    session.detach(el);
    window.focus();
    answer();
    await waitForTerminalRestore();
    await settle();
    expect(key("l").defaultPrevented).toBe(true);
    session.attach(el);
    await ready(session);
    expect([hasFocus(session), ran, written()]).toEqual([false, [], ""]);
  });

  it("runs no shortcut of a modifier pressed twice", async () => {
    watchForWokenTab();
    const { ran, press: key, action } = routed();
    onTestFinished(action("navigate.searchEverywhere"));
    const { session, window, answer } = await woken("", true);
    window.focus();
    key("Shift", { shiftKey: true });
    key("Shift", { shiftKey: true });
    expect(ran).toEqual([]);
    answer();
    await ready(session);
    expect(hasFocus(session)).toBe(true);
  });

  it("keeps in mind that it was asked for while the project opened", async () => {
    watchForWokenTab();
    const { press: key } = routed();
    setContext("projectOpening", true);
    onTestFinished(() => setContext("projectOpening", false));
    const { session, answer } = await woken();
    key("F12", { altKey: true });
    setContext("projectOpening", false);
    answer();
    await ready(session);
    expect(hasFocus(session)).toBe(true);
  });

  it("shows a terminal another window opened meanwhile in a tab of its own", async () => {
    const { session, answer } = await woken();
    adoptTerminal(9, "phone");
    answers.term_list = () => [{ id: 9, title: "phone", shown: false }];
    answers.term_attach = () => attached(9);
    answer();
    await ready(session);
    await vi.waitFor(() => expect(tabs()).toHaveLength(2));
    expect(allSessions()).toHaveLength(2);
  });
});

describe("a woken terminal, until it hibernates again", () => {
  it("gives nothing while an input method composes on macOS", async () => {
    usePlatform.setState({ os: "macos" });
    syncTerminalProject("/repo");
    await waitForTerminalRestore();
    const tab = await shell("$ ");
    const session = getSession(tab.session)!;
    session.term.options.scrollbar = { width: 0 };
    session.attach(pane());
    await vi.waitFor(() => expect(session.term.textarea).toBeTruthy());
    const textarea = session.term.textarea!;
    textarea.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
    expect(await terminalsForHibernate()).toBeNull();
    textarea.value = "ni";
    textarea.dispatchEvent(new CompositionEvent("compositionend", { data: "", bubbles: true }));
    await settle();
    await vi.waitFor(async () => expect(await terminalsForHibernate()).not.toBeNull());
  });

  it("gives nothing while the shell was told another size than is drawn", async () => {
    syncTerminalProject("/repo");
    await waitForTerminalRestore();
    const tab = await shell("$ ");
    const session = getSession(tab.session)!;
    session.term.options.scrollbar = { width: 0 };
    const fit = (session as unknown as { fit: { proposeDimensions: () => unknown } }).fit;
    fit.proposeDimensions = () => ({ cols: 100, rows: 30 });
    session.attach(pane());
    await vi.waitFor(() => expect(called("term_resize").at(-1)?.args).toMatchObject({ cols: 100 }));
    fit.proposeDimensions = () => ({ cols: 120, rows: 30 });
    session.refit();
    await vi.waitFor(() => expect(session.term.cols).toBe(120), { interval: 5 });
    expect(await terminalsForHibernate()).toBeNull();
    await vi.waitFor(() => expect(called("term_resize").at(-1)?.args).toMatchObject({ cols: 120 }));
    expect((await terminalsForHibernate())!.screens[0]).toMatchObject({ cols: 120, rows: 30 });
  });

  it.each(["moved to the editor", "on its way there"])(
    "keeps the tab awake while a shell that ended asleep is %s",
    async (where) => {
      await hibernated();
      answers.term_attach = () => attached(21, { exited: true, code: 3 });
      syncTerminalProject("/repo");
      await vi.waitFor(() => expect(allSessions()[0]?.state.status).toBe("exited"));
      const session = detachTab(tabs()[0]!.id)!;
      if (where === "moved to the editor") adoptCli("cli-1", session);
      expect(getContext().endedTerminal).toBe(true);
      if (where === "moved to the editor") disposeAllClis();
      else session.dispose();
      expect(getContext().endedTerminal).toBe(false);
    },
  );
});
