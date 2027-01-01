import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  actedWhileWaking,
  askForWokenTerminal,
  endWokenTab,
  isWokenTab,
  pressedForWokenTerminal,
  setWokenTab,
  takeWokenTab,
  watchForWokenTab,
  wokenTabDrawn,
  wokenTerminalDue,
  wokenTerminalOpened,
} from "./wokenTab";

const key = (init: KeyboardEventInit, on: Element = document.body) => {
  const event = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init });
  on.dispatchEvent(event);
  return event;
};

/** Whether a key pressed on `on` is held for the terminal. */
const held = (on?: Element) => {
  let answer = false;
  const ask = (e: KeyboardEvent) => void (answer = pressedForWokenTerminal(e));
  window.addEventListener("keydown", ask, { capture: true, once: true });
  key({ key: "a" }, on);
  return answer;
};

let terminal: HTMLElement;
beforeEach(() => {
  endWokenTab();
  terminal = document.createElement("section");
  terminal.dataset.toolwindow = "terminal";
  terminal.tabIndex = -1;
  document.body.append(terminal);
});
afterEach(() => {
  endWokenTab();
  document.body.replaceChildren();
});

describe("the tab a window was opened for", () => {
  it("counts a key pressed before the launch was read, but not the one still held from selecting the tab", () => {
    watchForWokenTab();
    key({ key: "Meta", metaKey: true });
    key({ key: "2", metaKey: true, repeat: true });
    setWokenTab("dormant-1", true);
    expect(wokenTerminalDue()).toBe(true);
    endWokenTab();

    watchForWokenTab();
    key({ key: "l" });
    setWokenTab("dormant-1", true);
    expect([wokenTerminalDue(), actedWhileWaking()]).toEqual([false, true]);
    // What follows goes nowhere either.
    expect(held()).toBe(true);
  });

  it("counts a key that the one who holds it lets nobody else see", () => {
    const hold = (e: KeyboardEvent) => pressedForWokenTerminal(e) && e.stopImmediatePropagation();
    window.addEventListener("keydown", hold, true);
    setWokenTab("dormant-1", true);
    key({ key: "l" });
    window.removeEventListener("keydown", hold, true);
    expect(wokenTerminalDue()).toBe(false);
  });

  it("holds only the keys pressed for the terminal", () => {
    const field = document.createElement("input");
    const search = document.createElement("input");
    document.body.append(field);
    terminal.append(search);
    expect(held(terminal)).toBe(false);
    setWokenTab("dormant-1", true);
    expect(held(terminal)).toBe(true);
    expect(held()).toBe(true);
    expect(held(field)).toBe(false);
    expect(held(search)).toBe(false);
  });

  it("holds no key where the terminal was not to have the focus", () => {
    setWokenTab("dormant-1");
    expect(held()).toBe(false);
    askForWokenTerminal();
    expect(wokenTerminalDue()).toBe(true);
  });

  it("does not take the focus from where it is by now", () => {
    const field = document.createElement("input");
    document.body.append(field);
    setWokenTab("dormant-1", true);
    field.focus();
    expect(wokenTerminalDue()).toBe(false);
    terminal.focus();
    expect(wokenTerminalDue()).toBe(true);
  });

  it("is over once a terminal opened after all were drawn", () => {
    setWokenTab("dormant-1", true);
    expect([isWokenTab(), takeWokenTab(), isWokenTab()]).toEqual([true, "dormant-1", false]);
    wokenTerminalOpened();
    expect(wokenTerminalDue()).toBe(true);
    wokenTabDrawn();
    wokenTerminalOpened();
    expect(wokenTerminalDue()).toBe(false);
  });

  it("leaves a window opened for something else alone", () => {
    watchForWokenTab();
    key({ key: "a" });
    setWokenTab(null);
    askForWokenTerminal();
    expect([wokenTerminalDue(), actedWhileWaking(), held(terminal)]).toEqual([false, false, false]);
  });
});
