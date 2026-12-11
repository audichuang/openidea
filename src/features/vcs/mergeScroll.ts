/**
 * Synchronized scrolling of the merge editor's three panes. Each side pane lines up with
 * the result through the changes between them (the diff viewer's SyncScrollSupport
 * mapping), and one side follows the other through the result. Horizontally they all keep
 * the same offset.
 */
import { Chunk } from "@codemirror/merge";
import { StateEffect, type Text } from "@codemirror/state";
import { EditorView } from "@codemirror/view";
import { bandAt, docOffset, extent, transferY, verticalWheelPixels } from "./diffScroll";
import { ideaDiffConfig } from "./diffOptions";

export type MergePane = "ours" | "result" | "theirs";
const PANES: readonly MergePane[] = ["ours", "result", "theirs"];

/**
 * Scroll positions a pane was moved to by another one. A pane's scroll event arrives a
 * frame after the move, so it must be recognized as that move's echo: following it would
 * write back to the pane the user is scrolling and cancel the scroll in progress.
 */
export class ScrollEchoes<K> {
  private readonly moved = new Map<K, number>();

  /** `pane` was moved to `top`. */
  mark(pane: K, top: number) {
    this.moved.set(pane, top);
  }

  /** Whether a scroll event of `pane` at `top` is the echo of the last move (consumed either way). */
  take(pane: K, top: number): boolean {
    const moved = this.moved.get(pane);
    this.moved.delete(pane);
    return moved !== undefined && Math.abs(top - moved) <= 1;
  }
}

// Lined up by IDEA's line comparison. `Chunk.build` with no config runs an unbounded
// character diff, which takes minutes on a long file such as a lockfile.
const LINES = ideaDiffConfig("none", "lines");

/**
 * The panes a wheel over `pane` at its end goes on to. Over the result both sides scroll by the
 * wheel themselves: one side's tail past the result's end does not map onto the other's. Over a
 * side the result scrolls (the other side follows it), or once it can't, the other side.
 */
const PASS_TO: Record<MergePane, readonly (readonly MergePane[])[]> = {
  result: [["ours", "theirs"]],
  ours: [["result"], ["theirs"]],
  theirs: [["result"], ["ours"]],
};

/** The synchronized scrolling of three panes. */
export interface MergeScroll {
  (): void;
  /** Handles a wheel the editor will scroll `pane` by (a divider routing its wheel to the result). */
  wheel(pane: MergePane, e: WheelEvent): void;
}

/** Starts scrolling `views` together; the result stops it. */
export function syncMergeScroll(views: Record<MergePane, EditorView>): MergeScroll {
  const built = new Map<MergePane, { a: Text; b: Text; chunks: readonly Chunk[] }>();
  const chunks = (side: MergePane) => {
    const a = views[side].state.doc;
    const b = views.result.state.doc;
    const hit = built.get(side);
    if (hit && hit.a === a && hit.b === b) return hit.chunks;
    const fresh = Chunk.build(a, b, LINES);
    built.set(side, { a, b, chunks: fresh });
    return fresh;
  };
  /** Document y of `side` → the result (`toResult`), or back. */
  const transfer = (side: MergePane, y: number, toResult: boolean) => {
    const a = views[side];
    const b = views.result;
    const from = toResult ? "a" : "b";
    const band = bandAt(
      chunks(side),
      (c) => extent(a, c.fromA, c.toA),
      (c) => extent(b, c.fromB, c.toB),
      a.lineBlockAt(a.state.doc.length).bottom,
      b.lineBlockAt(b.state.doc.length).bottom,
      y,
      from,
    );
    return transferY([band], y, from);
  };
  const map = (from: MergePane, to: MergePane, y: number) => {
    if (to === "result") return transfer(from, y, true);
    if (from === "result") return transfer(to, y, false);
    return transfer(to, transfer(from, y, true), false);
  };

  const echoes = new ScrollEchoes<MergePane>();
  /** Where `to` lines up with `from`, anchored a third down the pane. */
  const followTop = (from: MergePane, to: MergePane) => {
    const master = views[from];
    const anchor = master.scrollDOM.clientHeight / 3;
    const at = master.scrollDOM.scrollTop + anchor - docOffset(master);
    const el = views[to].scrollDOM;
    return Math.max(0, Math.min(map(from, to, at) + docOffset(views[to]) - anchor, el.scrollHeight - el.clientHeight));
  };
  /**
   * Panes a wheel at the end of the pane under the pointer scrolled on: where it left each and
   * which way. While the wheel lasts such a pane stays past where the
   * pane under the wheel maps it, and a pane left to follow follows it, until wheels back close the
   * gap (as in the side-by-side diff).
   */
  const passed = new Map<MergePane, { top: number; dir: number }>();
  let wheelLeader: MergePane | null = null;
  let wheelTimer: ReturnType<typeof setTimeout> | undefined;
  let wheelDir = 0;
  const leadWheel = (pane: MergePane) => {
    wheelLeader = pane;
    clearTimeout(wheelTimer);
    wheelTimer = setTimeout(() => (wheelLeader = null), 150);
  };
  /** A click or a key (a navigation, say) ends the wheel: the pane it scrolls leads again. */
  const clearWheel = () => {
    wheelLeader = null;
    clearTimeout(wheelTimer);
  };
  /** Scrolls the other panes to match `from`. */
  const follow = (from: MergePane) => {
    // Panes a passed-on wheel took past where `from` maps them stay there.
    const keep = (to: MergePane, ref: MergePane) => {
      const p = to !== from && passed.get(to);
      if (!p) return false;
      if (wheelLeader && (views[to].scrollDOM.scrollTop - followTop(ref, to)) * p.dir > 1) return true;
      passed.delete(to);
      return false;
    };
    // The result first: a side stays only past where a kept result maps it, the position it follows to.
    const keptResult = keep("result", from);
    const kept = PANES.filter((to) => (to === "result" ? keptResult : keep(to, keptResult ? "result" : from)));
    for (const to of PANES) {
      if (to === from || kept.includes(to)) continue;
      const el = views[to].scrollDOM;
      // From a kept result, not a kept side: a side maps onto the other only through the result.
      const top = followTop(kept.includes("result") ? "result" : from, to);
      if (Math.abs(el.scrollTop - top) < 1) continue;
      // Never against the wheel: a pane the wheel would pull back waits, past where `from` maps it.
      if (wheelLeader && (top - el.scrollTop) * wheelDir < 0) {
        passed.set(to, { top: el.scrollTop, dir: wheelDir });
        continue;
      }
      const before = el.scrollTop;
      el.scrollTop = top;
      if (el.scrollTop !== before) echoes.mark(to, el.scrollTop);
    }
  };

  const lefts = new ScrollEchoes<MergePane>();
  /** Gives the other panes `from`'s horizontal offset. */
  const followLeft = (from: MergePane) => {
    const left = views[from].scrollDOM.scrollLeft;
    for (const to of PANES) {
      if (to === from) continue;
      const el = views[to].scrollDOM;
      if (Math.abs(el.scrollLeft - left) < 1) continue;
      const before = el.scrollLeft;
      el.scrollLeft = left;
      if (el.scrollLeft !== before) lefts.mark(to, el.scrollLeft);
    }
  };

  /**
   * A vertical wheel over `pane` at its end scrolls another pane, or else the tail of a longer
   * pane is reachable only with the pointer over it. A wheel back closes the overshoot over the
   * next notches rather than in one jump (WebKit lets no wheel of a trackpad gesture but the
   * first be cancelled, so `pane` scrolls natively meanwhile).
   */
  const wheel = (pane: MergePane, e: WheelEvent) => {
    if (e.shiftKey || !(Math.abs(e.deltaY) > Math.abs(e.deltaX))) return;
    leadWheel(pane);
    const el = views[pane].scrollDOM;
    const dy = verticalWheelPixels(views[pane], e);
    wheelDir = Math.sign(dy);
    const room = dy > 0 ? el.scrollHeight - el.clientHeight - el.scrollTop : el.scrollTop;
    const scroll = (to: MergePane, by: number, dir: number) => {
      const other = views[to].scrollDOM;
      const before = other.scrollTop;
      other.scrollTop += by;
      // At its end too, past where `pane` (or the result it follows) maps it, it stays there rather than follow.
      const ref = pane !== "result" && to !== "result" && passed.has("result") ? "result" : pane;
      if (other.scrollTop !== before || (other.scrollTop - followTop(ref, to)) * dir > 1)
        passed.set(to, { top: other.scrollTop, dir });
      return other.scrollTop !== before;
    };
    const back = PANES.filter((to) => to !== pane && dy * (passed.get(to)?.dir ?? 0) < 0);
    if (back.length) {
      // Twice as far as `pane` scrolls, so the gap closes; no further than where `pane` will map it.
      const native = Math.min(Math.abs(dy), Math.max(0, room));
      for (const to of back) {
        const gap = Math.abs(followTop(pane, to) - views[to].scrollDOM.scrollTop);
        scroll(to, Math.sign(dy) * Math.min(Math.abs(dy) + native, gap + native), passed.get(to)!.dir);
      }
    } else if (room <= 1)
      PASS_TO[pane].some((group) => group.map((to) => scroll(to, dy, Math.sign(dy))).includes(true));
  };

  const offs = PANES.map((pane) => {
    const el = views[pane].scrollDOM;
    // A scroll event doesn't say which way it went: compare with the last one.
    let last = { top: el.scrollTop, left: el.scrollLeft };
    const onScroll = () => {
      const { scrollTop: top, scrollLeft: left } = el;
      const moved = { top: top !== last.top, left: left !== last.left };
      last = { top, left };
      if (moved.left && !lefts.take(pane, left)) followLeft(pane);
      if (!moved.top) return;
      // Scrolled by the user since the wheel that was passed on to it.
      if (Math.abs(top - (passed.get(pane)?.top ?? top)) > 1) passed.delete(pane);
      const echo = echoes.take(pane, top);
      if (wheelLeader) {
        // The pane under the wheel stays in charge: a follower's scroll never pulls it back.
        if (pane === wheelLeader) leadWheel(pane);
        follow(wheelLeader);
      } else if (!echo) follow(pane);
    };
    const onWheel = (e: WheelEvent) => wheel(pane, e);
    el.addEventListener("scroll", onScroll, { passive: true });
    el.addEventListener("wheel", onWheel, { passive: true });
    return () => {
      el.removeEventListener("scroll", onScroll);
      el.removeEventListener("wheel", onWheel);
    };
  });
  // CodeMirror keeps the lines in view when it measures their heights: not the user's scroll.
  const measured = EditorView.updateListener.of((u) => {
    if (!u.heightChanged || u.docChanged) return;
    const p = passed.get(PANES.find((pane) => views[pane] === u.view)!);
    if (p) p.top = u.view.scrollDOM.scrollTop;
  });
  for (const pane of PANES) views[pane].dispatch({ effects: StateEffect.appendConfig.of(measured) });
  // On the window, before the shortcut dispatcher stops a key there.
  const win = views.result.scrollDOM.ownerDocument.defaultView!;
  win.addEventListener("pointerdown", clearWheel, true);
  win.addEventListener("keydown", clearWheel, true);
  const stop = (() => {
    clearWheel();
    win.removeEventListener("pointerdown", clearWheel, true);
    win.removeEventListener("keydown", clearWheel, true);
    offs.forEach((off) => off());
  }) as MergeScroll;
  stop.wheel = wheel;
  return stop;
}
