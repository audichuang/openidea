import type { Terminal } from "@xterm/xterm";

/** What xterm does not expose. Where a field is missing, no drawing is made. */
interface Internals {
  _core?: {
    buffer?: {
      scrollTop?: number;
      scrollBottom?: number;
      savedX?: number;
      savedY?: number;
      ybase?: number;
      tabs?: Record<number, boolean | undefined>;
      savedCurAttrData?: { fg: number; bg: number };
      savedCharsets?: unknown[];
      savedGlevel?: number;
      savedWraparoundMode?: boolean;
      savedOriginMode?: boolean;
    };
    _charsetService?: { charsets?: unknown[]; glevel?: number };
    _inputHandler?: { _parser?: { currentState?: number }; _curAttrData?: { fg: number; bg: number } };
    _compositionHelper?: {
      isComposing?: boolean;
      _isSendingComposition?: boolean;
    };
  };
}

/**
 * Whether tab stops, character sets and what a saved cursor carries are as in a new terminal: no drawing has
 * them. Saving it again carries the colours of now, so those have to be plain too.
 */
function plain(core: Internals["_core"], cols: number): boolean {
  const { tabs, savedCurAttrData: saved, savedCharsets, savedGlevel } = core?.buffer ?? {};
  const now = core?._inputHandler?._curAttrData;
  const { charsets, glevel } = core?._charsetService ?? {};
  if (!tabs || !saved || !now || !savedCharsets || !charsets) return false;
  if (saved.fg || saved.bg || now.fg || now.bg || savedGlevel !== 0 || glevel !== 0) return false;
  if (core?.buffer?.savedWraparoundMode !== true || core.buffer.savedOriginMode !== false) return false;
  if (charsets.some(Boolean) || savedCharsets.some(Boolean)) return false;
  return Array.from({ length: cols }, (_, x) => !!tabs[x] === (x % 8 === 0)).every(Boolean);
}

/**
 * The terminal as escape sequences that draw it again in a new one of the same size; null when they would
 * leave something out that later output relies on, such as a full-screen program's state.
 */
export function drawScreen(
  term: Terminal,
  Serializer: typeof import("@xterm/addon-serialize").SerializeAddon,
  prompt?: { x: number; line: number } | null,
): string | null {
  const { buffer, modes, cols, rows } = term;
  const { cursorX, cursorY, type } = buffer.active;
  const core = (term as unknown as Internals)._core;
  const { scrollTop, scrollBottom, savedX, savedY, ybase } = core?.buffer ?? {};
  if (type !== "normal" || modes.mouseTrackingMode !== "none" || modes.originMode || !modes.wraparoundMode) return null;
  if (cursorX >= cols) return null;
  if (core?._inputHandler?._parser?.currentState !== 0 || scrollTop !== 0 || scrollBottom !== rows - 1) return null;
  if (savedX === undefined || savedY === undefined || ybase === undefined) return null;
  // What is typed after a prompt that fills its line starts on the next one.
  if (prompt && prompt.x >= cols) prompt = { x: 0, line: prompt.line + 1 };
  // A prompt above the screen has no position to draw its mark at.
  if (!plain(core, cols) || (prompt && prompt.line < ybase)) return null;
  // An input method has text that is not sent yet.
  const ime = core?._compositionHelper;
  if (term.element && (ime?.isComposing !== false || ime._isSendingComposition !== false)) return null;
  const serializer = new Serializer();
  term.loadAddon(serializer);
  const content = serializer.serialize();
  serializer.dispose();
  const at = (x: number, y: number) => `\x1b[${y + 1};${x + 1}H`;
  // Where the command being typed starts, for the next page's own handler of the mark.
  const typed = prompt ? `${at(prompt.x, prompt.line - ybase)}\x1b]133;B\x07` : "";
  return `${content}${at(savedX, Math.max(0, savedY - ybase))}\x1b7${typed}${at(cursorX, cursorY)}`;
}
