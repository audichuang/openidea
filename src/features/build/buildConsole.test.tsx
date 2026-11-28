import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { usePlatform } from "@/platform/platformInfo";
import { getAction, isActionEnabled, registerActions } from "@/platform/actions";
import { setContext } from "@/platform/context";
import { bindingsFor, installKeyboardDispatcher, useKeymap } from "@/platform/keymap";
import { activate } from "./index";
import { BuildView } from "./BuildView";
import { useBuildRun } from "./store";
import type { ConsoleLine } from "./model";

/** Like a real viewport scrolled to the end: only the last 30 rows are mounted. */
const MOUNTED = 30;
vi.mock("@tanstack/react-virtual", () => ({
  useVirtualizer: ({ count }: { count: number }) => ({
    getTotalSize: () => count * 20,
    getVirtualItems: () =>
      Array.from({ length: Math.min(count, MOUNTED) }, (_, i) => {
        const index = count - Math.min(count, MOUNTED) + i;
        return { index, start: index * 20, size: 20, key: index };
      }),
    scrollToIndex: () => {},
    measureElement: () => {},
    measure: () => {},
  }),
}));

const clipboard = vi.hoisted(() => ({ writeText: vi.fn(async (_text: string) => {}) }));

const LINES: ConsoleLine[] = Array.from({ length: 2_500 }, (_, i) => ({
  kind: "out",
  text: `t3row${String(i).padStart(5, "0")} ${"x".repeat(20)}`,
}));
const ALL = LINES.map((l) => l.text).join("\n");

beforeEach(() => {
  usePlatform.setState({ os: "macos" });
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: clipboard });
  clipboard.writeText.mockClear();
  useBuildRun.setState({ status: "success", lines: LINES, dropped: 0, messages: [], selected: null });
});
afterEach(() => {
  cleanup();
  window.getSelection()?.removeAllRanges();
});

function setup() {
  render(<BuildView />);
  const log = screen.getByRole("log", { name: "Build output" });
  log.focus();
  return log;
}

describe("Build output Select All + Copy", () => {
  it("copies every line after ⌘A / ⌘C, not only the mounted rows", () => {
    const log = setup();
    expect(log.firstElementChild!.children).toHaveLength(MOUNTED);
    fireEvent.keyDown(log, { key: "a", code: "KeyA", metaKey: true });
    fireEvent.keyDown(log, { key: "c", code: "KeyC", metaKey: true });
    expect(clipboard.writeText).toHaveBeenCalledWith(ALL);
  });

  it("copies every line on native Copy (Edit › Copy) after ⌘A", () => {
    const log = setup();
    fireEvent.keyDown(log, { key: "a", code: "KeyA", metaKey: true });
    const setData = vi.fn();
    fireEvent.copy(log, { clipboardData: { setData } });
    expect(setData).toHaveBeenCalledWith("text/plain", ALL);
  });

  it("selects the output on Edit › Select All (macOS menu ⌘A) and copies every line", () => {
    const log = setup();
    // The native Select All asks the body with `selectstart`; no keydown reaches the webview.
    const selectStart = new Event("selectstart", { bubbles: true, cancelable: true });
    document.body.dispatchEvent(selectStart);
    expect(selectStart.defaultPrevented).toBe(true);
    const selection = window.getSelection()!;
    expect(log.contains(selection.anchorNode) && log.contains(selection.focusNode)).toBe(true);
    const setData = vi.fn();
    fireEvent.copy(log, { clipboardData: { setData } });
    expect(setData).toHaveBeenCalledWith("text/plain", ALL);
  });

  it("leaves Select All alone when the output does not have focus", () => {
    setup();
    (document.activeElement as HTMLElement | null)?.blur();
    const selectStart = new Event("selectstart", { bubbles: true, cancelable: true });
    document.body.dispatchEvent(selectStart);
    expect(selectStart.defaultPrevented).toBe(false);
  });
});

describe("Build output Find (#452)", () => {
  let disposers: Array<() => void> = [];
  const inFile = vi.fn();
  beforeEach(() => {
    useKeymap.setState({ preset: "intellij-macos", overrides: {} });
    disposers = [
      activate(),
      registerActions([
        {
          id: "find.inFile",
          title: "Find",
          category: "Find",
          when: "textEditorActive && (editorFocus || !toolWindowFocus)",
          run: inFile,
        },
      ]),
      installKeyboardDispatcher(),
    ];
    // An editor is open, but focus is in the Build tool window.
    setContext("textEditorActive", true);
    setContext("toolWindowFocus", "build");
    useBuildRun.setState({ status: "success", lines: LINES, dropped: 0, messages: [], selected: null });
  });
  afterEach(() => {
    disposers.reverse().forEach((d) => d());
    setContext("textEditorActive", false);
    setContext("toolWindowFocus", null);
    inFile.mockClear();
  });

  const input = () => screen.getByRole("textbox", { name: "Find in build output" });

  it("is an action bound to ⌘F, enabled while the output has focus", () => {
    expect(bindingsFor("build.findInOutput")).toEqual(["Meta+F"]);
    const log = setup();
    expect(isActionEnabled(getAction("build.findInOutput")!)).toBe(true);
    log.blur();
    expect(isActionEnabled(getAction("build.findInOutput")!)).toBe(false);
  });

  it("opens on ⌘F in the output instead of the editor's Find, and searches every line", () => {
    const log = setup();
    fireEvent.keyDown(log, { key: "f", code: "KeyF", metaKey: true });
    expect(inFile).not.toHaveBeenCalled();
    expect(input()).toHaveFocus();
    // An early, unmounted line is found too.
    fireEvent.change(input(), { target: { value: "t3row00007" } });
    expect(screen.getByText("1/1")).toBeInTheDocument();
    fireEvent.change(input(), { target: { value: "t3row0249" } });
    expect(screen.getByText("1/10")).toBeInTheDocument();
    fireEvent.keyDown(screen.getByRole("search"), { key: "Enter", shiftKey: true });
    expect(screen.getByText("10/10")).toBeInTheDocument();
    expect(log.querySelector("[data-find-current]")?.textContent).toBe("t3row0249");
    expect(log.querySelectorAll("[data-find-match]")).toHaveLength(10);
  });

  it("closes on Escape and returns focus to the output", () => {
    const log = setup();
    fireEvent.keyDown(log, { key: "f", code: "KeyF", metaKey: true });
    fireEvent.keyDown(input(), { key: "Escape" });
    expect(screen.queryByRole("search")).not.toBeInTheDocument();
    expect(log).toHaveFocus();
  });
});

describe("Build output Find on a long line", () => {
  it("scrolls the current match into view sideways", () => {
    const reveal = vi.spyOn(Element.prototype, "scrollIntoView");
    useKeymap.setState({ preset: "intellij-macos", overrides: {} });
    const disposers = [activate(), installKeyboardDispatcher()];
    try {
      useBuildRun.setState({
        status: "success",
        lines: [{ kind: "out", text: `${"中".repeat(3_000)}CJKNEEDLE` }],
        dropped: 0,
        messages: [],
        selected: null,
      });
      const log = setup();
      fireEvent.keyDown(log, { key: "f", code: "KeyF", metaKey: true });
      fireEvent.change(screen.getByRole("textbox", { name: "Find in build output" }), {
        target: { value: "CJKNEEDLE" },
      });
      expect(screen.getByText("1/1")).toBeInTheDocument();
      const mark = log.querySelector("[data-find-current]");
      expect(mark?.textContent).toBe("CJKNEEDLE");
      expect(reveal.mock.contexts).toContain(mark);
      expect(reveal).toHaveBeenCalledWith({ block: "nearest", inline: "nearest" });
    } finally {
      disposers.reverse().forEach((d) => d());
      reveal.mockRestore();
    }
  });
});
