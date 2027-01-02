import { SerializeAddon } from "@xterm/addon-serialize";
import { Terminal } from "@xterm/xterm";
import { describe, expect, it } from "vitest";
import { drawScreen } from "./screen";
/** What zsh, bash and fish print with shell integration up to an idle prompt with a line being typed, and after it. */
import prompts from "./screen.prompts.json";

const write = (term: Terminal, data: string) => new Promise<void>((resolve) => term.write(data, resolve));
const terminal = (cols = 80, rows = 24) => new Terminal({ cols, rows, allowProposedApi: true });

function look(term: Terminal) {
  const serializer = new SerializeAddon();
  term.loadAddon(serializer);
  const { cursorX, cursorY, length } = term.buffer.active;
  return { content: serializer.serialize(), modes: { ...term.modes }, cursorX, cursorY, length };
}

describe("drawScreen", () => {
  const sizes = [
    [80, 24],
    [34, 9],
    [200, 60],
    [20, 5],
  ] as const;
  const shells = Object.entries(prompts).flatMap(([shell, p]) => sizes.map((size) => [shell, ...size, p] as const));

  it.each(shells)("draws an idle %s at %i×%i that goes on as the original does", async (_, cols, rows, prompt) => {
    const [original, again] = [terminal(cols, rows), terminal(cols, rows)];
    await write(original, prompt.idle);
    await write(again, drawScreen(original, SerializeAddon)!);
    expect(look(again)).toEqual(look(original));
    for (const output of [prompt.after, "\x1b[D\x1b[K", "\r\n\x1b[31mnext\x1b[0m\r\n", "\x1b[2A\x1b[Jx", "\x1b8Q"]) {
      // oxlint-disable-next-line no-await-in-loop -- each output continues from the one before
      await Promise.all([write(original, output), write(again, output)]);
      expect(look(again)).toEqual(look(original));
    }
  });

  it.each([
    ["a full-screen program", "\x1b[?1049h"],
    ["mouse reporting", "\x1b[?1000h"],
    ["origin mode", "\x1b[?6h"],
    ["a scroll region", "\x1b[3;9r"],
    ["a wrap to come", "x".repeat(80)],
    ["half a sequence", "$ \x1b[3"],
    ["a tab stop cleared", "\x1b[9G\x1b[g"],
    ["a tab stop set", "\x1b[4G\x1bH"],
    ["line drawing characters", "\x1b(0"],
    ["colours in the saved cursor", "\x1b[31m\x1b7\x1b[m"],
    ["origin mode in the saved cursor", "\x1b[?6h\x1b7\x1b[?6l"],
    ["colours that what follows gets", "\x1b[8m"],
    ["lines that do not wrap", "\x1b[?7l"],
  ])("draws nothing with %s", async (_, output) => {
    const term = terminal();
    await write(term, output);
    expect(drawScreen(term, SerializeAddon)).toBeNull();
  });

  it("draws nothing when the prompt being typed at left the screen", async () => {
    const term = terminal();
    await write(term, `$ ${"\r\nmore".repeat(30)}`);
    expect(drawScreen(term, SerializeAddon, { x: 2, line: 0 })).toBeNull();
    expect(
      drawScreen(term, SerializeAddon, {
        x: 2,
        line: term.buffer.active.baseY,
      }),
    ).not.toBeNull();
  });

  // As fish shortens its prompt to the width of a narrow pane.
  it.each(["git", ""])("marks where %j is typed after a prompt that fills its line", async (typed) => {
    const [term, again] = [terminal(20, 5), terminal(20, 5)];
    await write(term, `one\r\n${"x".repeat(20)}\r\n${typed}`);
    const drawn = drawScreen(term, SerializeAddon, { x: 20, line: 1 });
    const marks: number[][] = [];
    again.parser.registerOscHandler(133, () => {
      marks.push([again.buffer.active.cursorX, again.buffer.active.cursorY]);
      return false;
    });
    await write(again, drawn!);
    expect([marks, look(again)]).toEqual([[[0, 2]], look(term)]);
  });

  it("draws nothing when xterm no longer has the state it needs", async () => {
    const term = terminal();
    await write(term, "$ ");
    const proxy = new Proxy(term, { get: (of, key) => (key === "_core" ? {} : Reflect.get(of, key, of)) });
    expect(drawScreen(proxy, SerializeAddon)).toBeNull();
  });
});
