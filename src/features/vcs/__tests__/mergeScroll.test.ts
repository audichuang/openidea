import { EditorState, Text, type TransactionSpec } from "@codemirror/state";
import { EditorView, type ViewUpdate } from "@codemirror/view";
import { describe, expect, it } from "vitest";
import { ScrollEchoes, syncMergeScroll, type MergePane } from "../mergeScroll";

describe("ScrollEchoes", () => {
  it("recognizes the scroll event a move causes, once", () => {
    const echoes = new ScrollEchoes<string>();
    echoes.mark("result", 120);
    // The browser may round the position it scrolled to.
    expect(echoes.take("result", 120.5)).toBe(true);
    // The next event of that pane is the user's.
    expect(echoes.take("result", 120.5)).toBe(false);
  });

  it("treats a pane the user scrolled past the move as the user's", () => {
    const echoes = new ScrollEchoes<string>();
    echoes.mark("theirs", 120);
    expect(echoes.take("theirs", 180)).toBe(false);
    expect(echoes.take("ours", 0)).toBe(false);
  });

  it("keeps moves of each pane apart", () => {
    const echoes = new ScrollEchoes<string>();
    echoes.mark("ours", 10);
    echoes.mark("theirs", 40);
    expect(echoes.take("theirs", 40)).toBe(true);
    expect(echoes.take("ours", 10)).toBe(true);
  });
});

describe("wheel over a merge pane that cannot scroll further", () => {
  const LINE = 20;
  // Three panes of `ours`, `result` and `theirs` lines; the shorter ones are the start of the longer.
  // `lead` lines of a pane's own come above those.
  function panes({ ours = 200, result = 50, theirs = 200 } = {}, lead: Partial<Record<MergePane, number>> = {}) {
    const grown = new Map<HTMLElement, number>();
    const view = (lines: number, own = 0) => {
      const text = Text.of(Array.from({ length: own + lines }, (_, i) => (i < own ? `lead ${i}` : `line ${i - own}`)));
      const scrollDOM = document.createElement("div");
      document.body.appendChild(scrollDOM);
      let top = 0;
      const height = () => text.lines * LINE + (grown.get(scrollDOM) ?? 0);
      Object.defineProperty(scrollDOM, "scrollHeight", { get: height });
      Object.defineProperty(scrollDOM, "clientHeight", { value: 500 });
      Object.defineProperty(scrollDOM, "scrollTop", {
        get: () => top,
        set: (v: number) => (top = Math.max(0, Math.min(v, height() - 500))),
      });
      let state = EditorState.create({ doc: text });
      return {
        scrollDOM,
        defaultLineHeight: LINE,
        get state() {
          return state;
        },
        dispatch(spec: TransactionSpec) {
          state = state.update(spec).state;
        },
        get documentTop() {
          return -scrollDOM.scrollTop;
        },
        lineBlockAt: (pos: number) => {
          const line = text.lineAt(pos).number;
          return { top: (line - 1) * LINE, bottom: line * LINE };
        },
      } as unknown as EditorView;
    };
    const views = {
      ours: view(ours, lead.ours),
      result: view(result, lead.result),
      theirs: view(theirs, lead.theirs),
    };
    const stop = syncMergeScroll(views);
    const el = (pane: MergePane) => views[pane].scrollDOM;
    const scrolled = (pane: MergePane) => el(pane).dispatchEvent(new Event("scroll"));
    const wheel = (pane: MergePane, deltaY: number, init: WheelEventInit = {}) =>
      el(pane).dispatchEvent(new WheelEvent("wheel", { deltaY, ...init }));
    /** The user scrolls `pane` to its end; the others follow. */
    const toEnd = (pane: MergePane) => {
      el(pane).scrollTop = Number.MAX_SAFE_INTEGER;
      scrolled(pane);
      for (const other of ["ours", "result", "theirs"] as const) if (other !== pane) scrolled(other);
    };
    /** A wheel over `pane`, which scrolls it natively as far as it can; then every pane's scroll event. */
    const nativeWheel = (pane: MergePane, deltaY: number) => {
      wheel(pane, deltaY);
      el(pane).scrollTop += deltaY;
      scrolled(pane);
      for (const other of ["ours", "result", "theirs"] as const) if (other !== pane) scrolled(other);
    };
    /**
     * CodeMirror measures `pane` `by` taller above the lines in view (`total`: the whole pane
     * grows that much) and keeps them in view.
     */
    const grow = (pane: MergePane, by: number, total = by) => {
      grown.set(el(pane), (grown.get(el(pane)) ?? 0) + total);
      el(pane).scrollTop += by;
      const view = views[pane];
      for (const listener of view.state.facet(EditorView.updateListener))
        listener({ view, heightChanged: true, docChanged: false } as unknown as ViewUpdate);
      scrolled(pane);
    };
    const stopAll = () => {
      stop();
      for (const pane of ["ours", "result", "theirs"] as const) el(pane).remove();
    };
    return { el, scrolled, wheel, nativeWheel, grow, toEnd, stop: stopAll };
  }

  it("scrolls both sides over a result at its end", () => {
    const p = panes();
    try {
      p.toEnd("result");
      const mapped = p.el("ours").scrollTop;
      expect(mapped).toBeLessThan(200 * LINE - 500);
      p.wheel("result", 120);
      expect(p.el("ours").scrollTop).toBe(mapped + 120);
      p.scrolled("ours");
      expect(p.el("theirs").scrollTop).toBe(p.el("ours").scrollTop);
      expect(p.el("result").scrollTop).toBe(50 * LINE - 500);
    } finally {
      p.stop();
    }
  });

  it("moves no pane against a wheel over the shortest side, on to the end and back", () => {
    const p = panes({ ours: 100, result: 200, theirs: 50 });
    const tops = () => (["ours", "result", "theirs"] as const).map((pane) => p.el(pane).scrollTop);
    try {
      p.toEnd("theirs");
      let prev = tops();
      for (let i = 0; i < 40; i++) {
        p.nativeWheel("theirs", 100);
        const now = tops();
        now.forEach((top, j) => expect(top).toBeGreaterThanOrEqual(prev[j]!));
        prev = now;
      }
      expect(prev).toEqual([100 * LINE - 500, 200 * LINE - 500, 50 * LINE - 500]);
      for (let i = 0; i < 80 && prev.some(Boolean); i++) {
        p.nativeWheel("theirs", -100);
        const now = tops();
        now.forEach((top, j) => expect(top).toBeLessThanOrEqual(prev[j]!));
        prev = now;
      }
      expect(prev).toEqual([0, 0, 0]);
    } finally {
      p.stop();
    }
  });

  it("moves no pane against a wheel over a side past its top, and back down", () => {
    const p = panes({ ours: 100, result: 100, theirs: 100 }, { ours: 20, result: 40, theirs: 0 });
    const tops = () => (["ours", "result", "theirs"] as const).map((pane) => p.el(pane).scrollTop);
    try {
      p.el("theirs").scrollTop = 1000;
      p.scrolled("theirs");
      let prev = tops();
      for (let i = 0; i < 30; i++) {
        p.nativeWheel("theirs", -100);
        const now = tops();
        now.forEach((top, j) => expect(top).toBeLessThanOrEqual(prev[j]!));
        prev = now;
      }
      expect(prev).toEqual([0, 0, 0]);
      for (let i = 0; i < 30; i++) {
        p.nativeWheel("theirs", 100);
        const now = tops();
        now.forEach((top, j) => expect(top).toBeGreaterThanOrEqual(prev[j]!));
        prev = now;
      }
    } finally {
      p.stop();
    }
  });

  it("moves no pane against a wheel that goes back a little, on again, and back", () => {
    const p = panes({ ours: 50, result: 200, theirs: 203 });
    const tops = () => (["ours", "result", "theirs"] as const).map((pane) => p.el(pane).scrollTop);
    try {
      p.toEnd("ours");
      for (let i = 0; i < 60; i++) p.nativeWheel("ours", 100);
      expect(tops()).toEqual([50 * LINE - 500, 200 * LINE - 500, 203 * LINE - 500]);
      for (let i = 0; i < 5; i++) p.nativeWheel("ours", -100);
      let prev = tops();
      for (let i = 0; i < 8; i++) {
        p.nativeWheel("ours", 100);
        const now = tops();
        now.forEach((top, j) => expect(top).toBeGreaterThanOrEqual(prev[j]!));
        prev = now;
      }
      for (let i = 0; i < 80 && prev.some(Boolean); i++) {
        p.nativeWheel("ours", -100);
        const now = tops();
        now.forEach((top, j) => expect(top).toBeLessThanOrEqual(prev[j]!));
        prev = now;
      }
      expect(prev).toEqual([0, 0, 0]);
    } finally {
      p.stop();
    }
  });

  it("moves no pane against the wheel when the wheel moves to another pane", () => {
    const docs = [
      { ours: 50, result: 200, theirs: 203 },
      { ours: 100, result: 200, theirs: 50 },
      { ours: 200, result: 50, theirs: 200 },
      { ours: 50, result: 100, theirs: 200 },
    ];
    const names = ["ours", "result", "theirs"] as const;
    const bad: string[] = [];
    for (const doc of docs)
      for (const a of names)
        for (const b of names)
          for (const step of [100, 400])
            for (const [n1, back, n2] of [
              [60, 0, 10],
              [60, 3, 10],
              [60, 0, -80],
              [60, 5, -80],
              [8, 0, 10],
              [8, 0, -10],
            ]) {
              if (a === b) continue;
              const p = panes(doc);
              const tops = () => names.map((pane) => p.el(pane).scrollTop);
              const notch = (pane: MergePane, d: number, label: string) => {
                const prev = tops();
                p.nativeWheel(pane, d);
                tops().forEach((top, j) => {
                  if ((top - prev[j]!) * Math.sign(d) < -1)
                    bad.push(`${JSON.stringify(doc)} ${a}→${b} ${step} ${label} ${names[j]} ${prev[j]}→${top}`);
                });
              };
              try {
                for (let i = 0; i < n1; i++) notch(a, step, "a-down");
                for (let i = 0; i < back; i++) notch(a, -step, "a-up");
                for (let i = 0; i < Math.abs(n2); i++) notch(b, Math.sign(n2) * step, `b${i}`);
              } finally {
                p.stop();
              }
            }
    expect(bad.slice(0, 8)).toEqual([]);
  });

  it("scrolls the result over a side pane at its end, and the other side follows", () => {
    const p = panes({ ours: 50, result: 200, theirs: 200 });
    try {
      p.toEnd("ours");
      const mapped = p.el("result").scrollTop;
      p.wheel("ours", 120);
      expect(p.el("result").scrollTop).toBe(mapped + 120);
      p.scrolled("result");
      expect(p.el("theirs").scrollTop).toBe(p.el("result").scrollTop);
      expect(p.el("ours").scrollTop).toBe(50 * LINE - 500);
    } finally {
      p.stop();
    }
  });

  it("goes on to theirs when ours is at its end too", () => {
    const p = panes({ ours: 50, result: 50, theirs: 200 });
    try {
      p.toEnd("result");
      const before = p.el("theirs").scrollTop;
      p.wheel("result", 120);
      expect(p.el("ours").scrollTop).toBe(50 * LINE - 500);
      expect(p.el("theirs").scrollTop).toBe(before + 120);
    } finally {
      p.stop();
    }
  });

  it("brings the pane back over the next wheels the other way, no further than where it maps", () => {
    const p = panes();
    try {
      p.toEnd("result");
      const mapped = p.el("ours").scrollTop;
      p.wheel("result", 100);
      p.scrolled("ours");
      expect(p.el("ours").scrollTop).toBe(mapped + 100);
      // The result scrolls up 120 natively; ours comes back the gap and that far.
      p.wheel("result", -120);
      p.el("result").scrollTop -= 120;
      p.scrolled("result");
      p.scrolled("ours");
      p.scrolled("theirs");
      expect(p.el("ours").scrollTop).toBeCloseTo(mapped - 120);
      expect(p.el("theirs").scrollTop).toBeCloseTo(p.el("ours").scrollTop);
    } finally {
      p.stop();
    }
  });

  it("leaves a horizontal or a still scrollable wheel alone", () => {
    const p = panes();
    try {
      p.toEnd("result");
      const mapped = p.el("ours").scrollTop;
      p.wheel("result", 120, { shiftKey: true });
      p.wheel("result", 10, { deltaX: 120 });
      expect(p.el("ours").scrollTop).toBe(mapped);
      p.el("result").scrollTop = 0;
      p.scrolled("result");
      p.scrolled("ours");
      const top = p.el("ours").scrollTop;
      p.wheel("result", 120);
      expect(p.el("ours").scrollTop).toBe(top);
    } finally {
      p.stop();
    }
  });

  it("keeps a pane a wheel took to its top there while the wheel goes on to the next one", () => {
    const p = panes({ ours: 50, result: 50, theirs: 50 }, { ours: 100, theirs: 120 });
    try {
      p.toEnd("result");
      let ours = p.el("ours").scrollTop;
      for (let i = 0; i < 200 && p.el("theirs").scrollTop > 0; i++) {
        p.nativeWheel("result", -100);
        expect(p.el("ours").scrollTop).toBeLessThanOrEqual(ours);
        ours = p.el("ours").scrollTop;
      }
      expect([p.el("ours").scrollTop, p.el("result").scrollTop, p.el("theirs").scrollTop]).toEqual([0, 0, 0]);
    } finally {
      p.stop();
    }
  });

  it("lets a pane scrolled after a key or a click lead, even right after a wheel", () => {
    const p = panes();
    try {
      p.toEnd("result");
      p.wheel("ours", -120);
      p.el("ours").scrollTop -= 120;
      p.scrolled("ours");
      // Next Difference scrolls the result; the shortcut dispatcher stops the key on the window.
      const stopKey = (e: Event) => e.stopPropagation();
      window.addEventListener("keydown", stopKey, true);
      document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "F7", bubbles: true }));
      window.removeEventListener("keydown", stopKey, true);
      p.el("result").scrollTop = 100;
      p.scrolled("result");
      expect(p.el("result").scrollTop).toBe(100);
      p.scrolled("ours");
      p.scrolled("theirs");
      expect(p.el("result").scrollTop).toBe(100);
    } finally {
      p.stop();
    }
  });

  it("keeps a passed-on wheel's pane where CodeMirror's measuring moves it", () => {
    const p = panes();
    try {
      p.toEnd("result");
      const mapped = p.el("ours").scrollTop;
      p.wheel("result", 100);
      p.scrolled("ours");
      p.grow("ours", 20);
      expect(p.el("ours").scrollTop).toBe(mapped + 120);
      // Taller above, as much shorter below: the same height in all.
      p.grow("ours", 20, 0);
      expect(p.el("ours").scrollTop).toBe(mapped + 140);
      // The wheel back still closes the gap over the next notches.
      p.wheel("result", -50);
      expect(p.el("ours").scrollTop).toBe(mapped + 40);
    } finally {
      p.stop();
    }
  });

  it("scrolls each longer side through its own tail, without skipping any of it", () => {
    const p = panes({ ours: 100, result: 50, theirs: 150 });
    try {
      p.toEnd("result");
      let prev = [p.el("ours").scrollTop, p.el("theirs").scrollTop];
      for (let i = 0; i < 40; i++) {
        p.nativeWheel("result", 100);
        const now = [p.el("ours").scrollTop, p.el("theirs").scrollTop];
        for (const k of [0, 1]) expect(Math.abs(now[k]! - prev[k]!)).toBeLessThanOrEqual(101);
        prev = now;
      }
      expect([p.el("ours").scrollTop, p.el("theirs").scrollTop]).toEqual([100 * LINE - 500, 150 * LINE - 500]);
      for (let i = 0; i < 60; i++) {
        p.nativeWheel("result", -100);
        const now = [p.el("ours").scrollTop, p.el("theirs").scrollTop];
        for (const k of [0, 1]) expect(Math.abs(now[k]! - prev[k]!)).toBeLessThanOrEqual(201);
        prev = now;
      }
      expect([p.el("ours").scrollTop, p.el("result").scrollTop, p.el("theirs").scrollTop]).toEqual([0, 0, 0]);
    } finally {
      p.stop();
    }
  });
});
