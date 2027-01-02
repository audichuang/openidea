/**
 * The hibernated tab this window was opened for. Until its terminals are drawn again they take no input; then
 * the terminal takes the focus if it is due, unless the user pressed a key or clicked elsewhere meanwhile.
 */

/** The tab (`Launch.parked`), until the terminal asks for its shells. */
let token: string | null = null;
let waking = false;
/** The terminal is to have the focus: it had it when the tab went to sleep, or the user asked for it since. */
let due = false;
/** The user pressed a key or clicked elsewhere since. */
let acted = false;
let drawn = false;
/** The window was made for such a tab, which its launch names once it is read. */
let expected = false;
/** What had the focus when the user asked for the terminal, until that moves. */
let left: Element | null = null;
let stop: (() => void) | null = null;

const MODIFIERS = new Set(["Shift", "Control", "Alt", "Meta", "AltGraph", "CapsLock", "Fn"]);
/** In the terminal, but not in a field of its own such as the search. */
const inTerminal = (el: unknown) =>
  el instanceof Element &&
  !!el.closest('[data-toolwindow="terminal"]') &&
  !el.closest("[data-terminal-find], input, textarea, select, [contenteditable]");

function onKey(e: KeyboardEvent) {
  // A key still held from the shortcut that selected the tab repeats here.
  if (!e.repeat && !MODIFIERS.has(e.key)) acted = true;
}

/** Notes what the user does from the start of the page on: what comes before the launch is read counts too. */
export function watchForWokenTab() {
  stop?.();
  // Set by the window's maker (`windows.rs`): whether a terminal had the focus.
  const focused = (window as { __wokenTab?: boolean }).__wokenTab;
  if (focused !== undefined) {
    expected = waking = true;
    due = focused;
  }
  const onCompose = () => (acted = true);
  const onPointer = (e: Event) => {
    due = inTerminal(e.target);
    acted = !due;
    left = null;
  };
  const onFocus = () => (left = null);
  window.addEventListener("keydown", onKey, true);
  window.addEventListener("compositionstart", onCompose, true);
  window.addEventListener("pointerdown", onPointer, true);
  window.addEventListener("focusin", onFocus, true);
  stop = () => {
    window.removeEventListener("keydown", onKey, true);
    window.removeEventListener("compositionstart", onCompose, true);
    window.removeEventListener("pointerdown", onPointer, true);
    window.removeEventListener("focusin", onFocus, true);
  };
}

/** What the launch says: no `tab` when the window is opened for something else. `focused`: a terminal had the focus. */
export function setWokenTab(tab: string | null | undefined, focused = false) {
  if (!tab) return waking && !expected ? undefined : endWokenTab();
  if (!stop) watchForWokenTab();
  token = tab;
  waking = true;
  drawn = expected = false;
  due ||= focused;
}

/** The terminals are back, or none will be. */
export function endWokenTab() {
  const active = document.activeElement;
  // No field has the focus: the next key is not the terminal's, and its shortcut shows it instead of hiding it.
  if (waking && acted && active instanceof HTMLElement && active.tabIndex < 0 && inTerminal(active)) active.blur();
  stop?.();
  stop = left = null;
  token = null;
  waking = due = acted = drawn = expected = false;
}

/** Whether the window's hibernated tab is not back yet. */
export function wokenTabWaking(): boolean {
  return waking;
}

/** Whether the early keys of this window are to wait for the terminal's key handler. */
export function expectsWokenTab(): boolean {
  return expected;
}

export function isWokenTab(): boolean {
  return token !== null;
}

export function takeWokenTab(): string | null {
  const taken = token;
  token = null;
  return taken;
}

/** The user asked for the terminal: its shortcut and what was pressed before no longer count. */
export function askForWokenTerminal() {
  due = true;
  acted = false;
  if (waking) left = document.activeElement;
}

/** The user hid the terminal. */
export function wokenTerminalHidden() {
  due = false;
  left = null;
}

/** Whether a key or a click elsewhere keeps the focus from a terminal that is ready now. */
export function actedWhileWaking(): boolean {
  return waking && acted;
}

/** Whether the terminal should have the focus: nothing else has it, and the user did nothing since. */
export function wokenTerminalDue(): boolean {
  const active = document.activeElement;
  return waking && due && !acted && (!active || active === document.body || inTerminal(active));
}

/** The terminals are drawn again. */
export function wokenTabDrawn() {
  drawn = true;
}

/** Whether the terminals only wait for room to open, and the user did something else: none takes the focus now. */
export function wokenTerminalGivenUp(): boolean {
  return drawn && acted;
}

/** A terminal was opened; once all are drawn that ends the waking. */
export function wokenTerminalOpened() {
  if (drawn) endWokenTab();
}

/** Whether `e` is pressed for a terminal that is not ready: no field has the focus, and it goes nowhere. */
export function pressedForWokenTerminal(e: KeyboardEvent): boolean {
  if (!waking) return false;
  const el = e.composedPath()[0];
  const nowhere = !(el instanceof HTMLElement) || el === document.body;
  const held = nowhere ? due : (el.tabIndex < 0 && inTerminal(el)) || !!left?.contains(el);
  // A listener added after the one that holds it does not see it.
  if (held) onKey(e);
  return held;
}
