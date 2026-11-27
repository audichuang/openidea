import { writeClipboardText } from "@/platform/clipboard";
import { copySelectionOnKeyDown } from "@/ui/selectableText";
import {
  memo,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ClipboardEvent,
  type KeyboardEvent,
  type MouseEvent,
} from "react";
import clsx from "clsx";
import { useVirtualizer } from "@tanstack/react-virtual";
import { useWorkflowSettings } from "@/platform/workflowSettings";
import { useConsoleFont } from "@/platform/consoleFont";
import { fontsLoaded, monoStack } from "@/platform/fonts";
import { Icon, showContextMenu } from "@/ui";
import { spanStyle, type Span } from "@/ui/ansi";
import { logLineColor } from "@/ui/logColors";
import { compileConsoleRules, matchConsoleRules, styleSpans, type ConsoleRuleMatch } from "@/ui/consoleRules";
import { useConsoleRules, useOccurrenceNavigator } from "@/workbench/contributions";
import type { ConsoleLine, ConsoleModel } from "./console";
import {
  findOutputLinks,
  horizontalColumnWindow,
  measureMonoCharWidth,
  sliceRangesInWindow,
  visibleCharWindow,
  type OutputLink,
  type TextWindow,
} from "./links";
import { debugConsoleUrl, openTarget, openUrl } from "./navigate";
import { segmentLine, type SegmentMark } from "./segments";
import styles from "./Run.module.css";
import { useConsoleSelection } from "./useConsoleSelection";
import { useConsoleCaret } from "./useConsoleCaret";
import { caretFromDom, type CaretPosition, type CaretRows } from "@/ui/consoleCaret";
import { hostBinding, formatBinding, hasPrimaryModifier, registerKeyClaim } from "@/platform/keymap";
import { WidestColumns } from "@/platform/consoleColumns";
import { tx } from "@/platform/i18n";
import { executeAction } from "@/platform/actions";
import { ConsoleFindBar } from "@/ui/ConsoleFindBar";
import {
  DEFAULT_FIND_OPTIONS,
  MAX_MATCHES,
  findInLines,
  marksByRow,
  type ConsoleMatch,
  type FindOptions,
  type FindResult,
} from "@/ui/consoleFind";

/** A row cut at MAX_LINE_LENGTH: the next row continues its line. */
const cut = (line: ConsoleLine) => !!line.continues;
const MARK_COLOR = "var(--bg-search-match)";
const CURRENT_MARK_COLOR = "var(--bg-search-match-current)";
const EMPTY_FIND: FindResult = { matches: [], overflow: false, invalid: false };
/**
 * Row index of each line, built on first use: Find and Up / Down the Stack Trace read it, plain
 * output streaming in does not pay for it on every append.
 */
function rowsByLine(rows: readonly { kind: string; index?: number }[]) {
  let map: Map<number, number> | undefined;
  const build = () => {
    if (map) return map;
    map = new Map();
    rows.forEach((row, i) => {
      if (row.kind === "line" && row.index !== undefined) map!.set(row.index, i);
    });
    return map;
  };
  return { get: (line: number) => build().get(line), has: (line: number) => build().has(line) };
}
const isCurrentMark = (m: SegmentMark) => !!m.current;
/** Matches `.line { padding: 0 12px }` in `Run.module.css`. */
const LINE_PADDING_LEFT_PX = 12;

function sameMarks(a: readonly SegmentMark[] | undefined, b: readonly SegmentMark[] | undefined): boolean {
  if (a === b) return true;
  if (!a || !b || a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    const x = a[i]!;
    const y = b[i]!;
    if (x.start !== y.start || x.end !== y.end || !!x.current !== !!y.current) return false;
  }
  return true;
}

const Line = memo(
  function Line({
    line,
    marks,
    rules,
    cwd,
    module,
    container,
    currentLink,
    colStart,
    colEnd,
  }: {
    line: ConsoleLine;
    marks?: readonly SegmentMark[];
    rules?: ConsoleRuleMatch;
    text: string;
    spans: readonly Span[];
    cwd: string;
    /** The run's owning module, which picks between same-named files of a multi-module build. */
    module?: string | null;
    /** The Docker / Compose run target the run is in: its absolute paths are the container's. */
    container?: string | null;
    /** Start of the link Previous / Next Occurrence stepped to on this line. */
    currentLink?: number;
    colStart?: number;
    colEnd?: number;
  }) {
    // Not memoised: the open (last) line mutates in place; `memo` below snapshots text/spans to catch \r overwrites.
    const spans = rules ? styleSpans(line.spans, rules) : line.spans;
    const rawLinks = line.kind === "system" ? [] : findOutputLinks(line.text);
    let links: readonly OutputLink[] = rawLinks;
    let visibleMarks: readonly SegmentMark[] | undefined = marks;
    if (colStart !== undefined && colEnd !== undefined && (colStart > 0 || line.text.length > colEnd)) {
      const win = visibleCharWindow(line.text, colStart, colEnd);
      links = sliceRangesInWindow(rawLinks, win.start, win.end);
      if (marks) visibleMarks = sliceRangesInWindow(marks, win.start, win.end, isCurrentMark);
    }
    const segments = segmentLine(spans, links, visibleMarks);
    const activate = (e: MouseEvent, link: OutputLink) => {
      e.preventDefault();
      if (window.getSelection()?.toString()) return;
      if (link.kind !== "url") void openTarget(link.target, cwd, true, module, container);
      else if (!debugConsoleUrl(e, link.url)) void openUrl(link.url);
    };
    // A blank line is an empty row: its height comes from CSS, never from a character in the text.
    if (segments.length === 0) return null;
    return (
      <>
        {segments.map((seg, i) => {
          // A match keeps the span's colours but takes the search background (as IDEA does).
          const style = seg.mark
            ? {
                ...spanStyle(seg.style),
                backgroundColor: seg.current ? CURRENT_MARK_COLOR : MARK_COLOR,
                color: "var(--fg-search-match)",
              }
            : spanStyle(seg.style);
          const marked = seg.mark ? { "data-find-match": "", "data-find-current": seg.current ? "" : undefined } : {};
          return seg.link ? (
            <a
              // oxlint-disable-next-line react/no-array-index-key -- segments repeat; position in an immutable line is stable
              key={i}
              href={seg.link.kind === "url" ? seg.link.url : undefined}
              className={clsx(styles.link, seg.link.start === currentLink && styles.currentLink)}
              style={style}
              onClick={(e) => activate(e, seg.link!)}
              role="link"
              tabIndex={-1}
              {...marked}
            >
              {seg.text}
            </a>
          ) : seg.mark ? (
            // oxlint-disable-next-line react/no-array-index-key -- segments repeat; position in an immutable line is stable
            <mark key={i} className={styles.match} style={style} {...marked}>
              {seg.text}
            </mark>
          ) : (
            // oxlint-disable-next-line react/no-array-index-key -- segments repeat; position in an immutable line is stable
            <span key={i} style={style}>
              {seg.text}
            </span>
          );
        })}
      </>
    );
  },
  (a, b) =>
    a.line === b.line &&
    a.text === b.text &&
    a.spans === b.spans &&
    a.cwd === b.cwd &&
    a.module === b.module &&
    a.rules === b.rules &&
    a.currentLink === b.currentLink &&
    a.colStart === b.colStart &&
    a.colEnd === b.colEnd &&
    sameMarks(a.marks, b.marks),
);

/** A file link in the output, by its line's id (stable across trimming). */
export interface LinkPosition {
  lineId: number;
  start: number;
}

export interface FileLink extends LinkPosition {
  /** Index in the console's lines. */
  line: number;
  link: OutputLink & { kind: "file" };
}

/** A copy of a line the model may still append to (the open last line). */
function copyLine(line: ConsoleLine): ConsoleLine {
  return { ...line, spans: line.spans.map((span) => ({ ...span })) };
}

/** The file links on the `shown` lines (a collapsed fold hides its links), in output order. */
export function fileLinks(lines: readonly ConsoleLine[], shown: (index: number) => boolean): FileLink[] {
  const links: FileLink[] = [];
  lines.forEach((line, i) => {
    if (line.kind === "system" || !shown(i)) return;
    for (const link of findOutputLinks(line.text))
      if (link.kind === "file") links.push({ line: i, lineId: line.id, start: link.start, link });
  });
  return links;
}

/**
 * IDEA's Up / Down the Stack Trace: the 0-based index of the link after (1) / before (-1)
 * `from` among `links`, or `null` past either end. `from` need not be among them (its line
 * was trimmed or folded): line ids only grow, so its place is still known. Without `from`
 * it starts at the first / last link.
 */
export function stepFileLink(links: readonly FileLink[], from: LinkPosition | null, dir: 1 | -1): number | null {
  let index = dir === 1 ? 0 : links.length - 1;
  if (from) {
    const after = links.findIndex((l) => l.lineId > from.lineId || (l.lineId === from.lineId && l.start >= from.start));
    const at = after < 0 ? links.length : after;
    const on = links[at]?.lineId === from.lineId && links[at]?.start === from.start;
    index = dir === 1 ? at + Number(on) : at - 1;
  }
  return index >= 0 && index < links.length ? index : null;
}

/** A run of folded lines (Settings › Console › Fold lines that contain). */
export interface Fold {
  start: number;
  count: number;
  /** Id of the first folded line (stable across trimming). */
  id: number;
  expanded: boolean;
}

/**
 * A visible console row: one line (carrying the fold of the lines after it, IDEA attaches
 * the `<N internal lines>` placeholder to the previous line), or a fold with no line before it.
 */
export type DisplayRow = { kind: "line"; index: number; fold?: Fold } | { kind: "fold"; fold: Fold };

const foldMatchCache = new WeakMap<readonly string[], WeakMap<ConsoleLine, { text: string; matched: boolean }>>();

function lineMatchesFold(line: ConsoleLine, patterns: readonly string[]): boolean {
  if (line.kind === "system" || patterns.length === 0) return false;
  let perPattern = foldMatchCache.get(patterns);
  if (!perPattern) {
    perPattern = new WeakMap();
    foldMatchCache.set(patterns, perPattern);
  }
  const cached = perPattern.get(line);
  if (cached && cached.text === line.text) return cached.matched;
  const matched = patterns.some((p) => line.text.includes(p));
  perPattern.set(line, { text: line.text, matched });
  return matched;
}

/**
 * IDEA's Fold Lines Like This: the selection when it stays on one line, else the clicked line;
 * trimmed, and `null` when that leaves nothing to fold on.
 */
export function foldLineText(selection: string, line: string | null): string | null {
  const text = (selection || (line ?? "")).trim();
  return text && !/[\r\n]/.test(text) ? text : null;
}

/**
 * Folds runs of consecutive output lines (one or more) that contain one of
 * `patterns`; runs whose first line id is in `expanded` stay open.
 */
export function foldRows(
  lines: readonly ConsoleLine[],
  patterns: readonly string[],
  expanded: ReadonlySet<number>,
): DisplayRow[] {
  const rows: DisplayRow[] = [];
  if (patterns.length === 0) {
    for (let i = 0; i < lines.length; i++) rows.push({ kind: "line", index: i });
    return rows;
  }
  for (let i = 0; i < lines.length;) {
    if (lineMatchesFold(lines[i]!, patterns)) {
      let j = i + 1;
      while (j < lines.length && lineMatchesFold(lines[j]!, patterns)) j++;
      const fold: Fold = { start: i, count: j - i, id: lines[i]!.id, expanded: expanded.has(lines[i]!.id) };
      const prev = rows[rows.length - 1];
      if (prev?.kind === "line") prev.fold = fold;
      else if (fold.expanded) {
        rows.push({ kind: "line", index: i, fold });
        i++;
      } else rows.push({ kind: "fold", fold });
      if (fold.expanded) for (; i < j; i++) rows.push({ kind: "line", index: i });
      i = j;
      continue;
    }
    rows.push({ kind: "line", index: i });
    i++;
  }
  return rows;
}

/**
 * The output between two caret positions over `rows`, folded lines included, joined as
 * `ConsoleModel.text` joins them. A fold row is an empty stop before the lines it hides.
 */
export function selectionText(
  lines: readonly ConsoleLine[],
  rows: readonly DisplayRow[],
  a: CaretPosition,
  b: CaretPosition,
): string {
  const [from, to] = a.row < b.row || (a.row === b.row && a.offset <= b.offset) ? [a, b] : [b, a];
  const at = (p: CaretPosition) => {
    const row = rows[p.row];
    if (row?.kind === "line") return { line: row.index, offset: p.offset };
    if (row) return { line: row.fold.start, offset: 0 };
    return { line: lines.length - 1, offset: lines[lines.length - 1]?.text.length ?? 0 };
  };
  const start = at(from);
  const end = at(to);
  let out = "";
  for (let i = start.line; i <= end.line; i++) {
    const line = lines[i];
    if (!line) break;
    out += line.text.slice(i === start.line ? start.offset : 0, i === end.line ? end.offset : line.text.length);
    if (i < end.line && !line.continues) out += "\n";
  }
  return out;
}

/** Typed console input (IDEA: type into the console, Enter sends the line). */
export interface ConsoleInput {
  /** Typed, not yet sent. */
  pending: string;
  onChange(pending: string): void;
  /** Sends one line (without the newline). */
  onSubmit(line: string): void;
  /** Closes stdin (EOF). */
  onEof(): void;
}

export interface ConsoleViewProps {
  model: ConsoleModel;
  version: number;
  softWrap: boolean;
  follow: boolean;
  onFollowChange: (follow: boolean) => void;
  /** Directory relative paths in the output resolve against. */
  cwd: string;
  /** The run's owning module (`RunConfig` module), when it has one. */
  module?: string | null;
  /** The Docker / Compose run target the run is in (`containerTarget`). */
  container?: string | null;
  onClear?: () => void;
  /** Set while the process accepts input. */
  input?: ConsoleInput;
  /** Controlled find bar (the Run toolbar button); without it ⌘F opens it locally. */
  findOpen?: boolean;
  onFindOpenChange?: (open: boolean) => void;
  /** Tool window whose Previous / Next Occurrence step through the file links in the output. */
  occurrences?: string;
  "aria-label"?: string;
}

export function ConsoleView({
  model,
  version,
  softWrap,
  follow,
  onFollowChange,
  cwd,
  module,
  container,
  onClear,
  input,
  findOpen: controlledFindOpen,
  onFindOpenChange,
  occurrences,
  ...aria
}: ConsoleViewProps) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const innerRef = useRef<HTMLDivElement>(null);
  // Pause Output: the output so far stays on screen while the process keeps
  // writing; resuming shows everything that arrived meanwhile.
  const [paused, setPaused] = useState<readonly ConsoleLine[] | null>(null);
  const lines = paused ?? model.lines;
  const togglePaused = () =>
    setPaused((p) => (p ? null : model.lines.map((l, i, all) => (i === all.length - 1 ? copyLine(l) : l))));
  const patterns = useWorkflowSettings((s) => s.console.foldPatterns);
  const logColors = useWorkflowSettings((s) => s.console.logColors);
  const consoleRules = compileConsoleRules(useConsoleRules((s) => s.providers));
  // The Run console uses Tools › Terminal › Font (which can follow Editor › Font),
  // so the font and fallback configured there apply to process output too.
  const consoleFont = useConsoleFont();
  const { rowHeight } = consoleFont;
  /** A row's box: at its virtual offset, and never shorter than one line — a blank line has no text. */
  const rowStyle = (start: number) => ({
    transform: `translateY(${start}px)`,
    height: softWrap ? undefined : rowHeight,
    minHeight: rowHeight,
  });
  const [expanded, setExpanded] = useState<ReadonlySet<number>>(() => new Set());
  const [internalFindOpen, setInternalFindOpen] = useState(false);
  const findOpen = controlledFindOpen ?? internalFindOpen;
  const setFindOpen = (open: boolean) => {
    onFindOpenChange?.(open);
    if (controlledFindOpen === undefined) setInternalFindOpen(open);
  };
  const [query, setQuery] = useState("");
  const [findOptions, setFindOptions] = useState<FindOptions>(DEFAULT_FIND_OPTIONS);
  const [active, setActive] = useState(0);
  const findInput = useRef<HTMLInputElement>(null);
  /** Line the next search starts from (the top of the viewport when the query changed). */
  const findAnchor = useRef(0);
  const scrolledMatch = useRef<string | null>(null);
  /** Row whose current match still has to be scrolled into view sideways, once it renders. */
  const revealRow = useRef<number | null>(null);
  /** Set while the reveal scrolls sideways, so that scroll is not taken for reaching the end. */
  const revealing = useRef(false);
  const lastScrollTop = useRef(0);
  // eslint-disable-next-line react-hooks/exhaustive-deps -- `version` marks in-place appends to `lines`
  const folded = useMemo(() => foldRows(lines, patterns, expanded), [lines, version, patterns, expanded]);
  // Pending input continues the open line (a prompt), or starts a row of its own.
  const lastRow = folded[folded.length - 1];
  const inputInline =
    !!input && !!model.openLine && lastRow?.kind === "line" && lines[lastRow.index] === model.openLine;
  const inputRow = !!input && !inputInline;
  const [widest] = useState(() => new WidestColumns());
  // eslint-disable-next-line react-hooks/exhaustive-deps -- `version` marks in-place appends to `lines`
  const columns = useMemo(() => widest.measure(lines), [widest, lines, version]);
  const rows = folded;
  const count = rows.length + (inputRow ? 1 : 0);
  const toggleFold = (id: number) =>
    setExpanded((s) => {
      const next = new Set(s);
      if (!next.delete(id)) next.add(id);
      return next;
    });
  const programmatic = useRef(false);
  const charWidthRef = useRef<number | null | undefined>(undefined);
  const [colWindow, setColWindow] = useState<TextWindow | null>(null);
  const syncHorizontalWindow = (el: HTMLDivElement | null) => {
    if (softWrap || !el) {
      setColWindow(null);
      return;
    }
    if (charWidthRef.current === undefined && el.clientWidth > 0) {
      charWidthRef.current = measureMonoCharWidth(el);
    }
    const next = horizontalColumnWindow(el.scrollLeft, el.clientWidth, consoleFont.size, {
      charWidthPx: charWidthRef.current,
      paddingLeftPx: LINE_PADDING_LEFT_PX,
    });
    setColWindow((prev) => (prev?.start === next?.start && prev?.end === next?.end ? prev : next));
  };

  useLayoutEffect(() => {
    const el = scrollRef.current;
    if (softWrap || !el) {
      charWidthRef.current = undefined;
      setColWindow(null);
      return;
    }
    let active = true;
    charWidthRef.current = el.clientWidth > 0 ? measureMonoCharWidth(el) : undefined;
    syncHorizontalWindow(el);
    const fontStack = consoleFont.family.replaceAll("var(--font-mono)", monoStack());
    void fontsLoaded(fontStack, consoleFont.size).then(() => {
      if (!active) return;
      charWidthRef.current = el.clientWidth > 0 ? measureMonoCharWidth(el) : undefined;
      syncHorizontalWindow(el);
    });
    const ro = typeof ResizeObserver !== "undefined" ? new ResizeObserver(() => syncHorizontalWindow(el)) : null;
    ro?.observe(el);
    return () => {
      active = false;
      ro?.disconnect();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps -- consoleFont metrics and softWrap govern window width
  }, [softWrap, consoleFont.family, consoleFont.size, consoleFont.weight]);

  const { rangeExtractor, selecting, markKeyboardSelection, keyboardSelection } = useConsoleSelection(scrollRef, () =>
    onFollowChange(false),
  );
  const virtualizer = useVirtualizer({
    rangeExtractor,
    count,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => rowHeight,
    overscan: 15,
    getItemKey: (i) => {
      const r = rows[i];
      if (!r) return "input";
      return r.kind === "fold" ? r.fold.id : (lines[r.index]?.id ?? i);
    },
  });

  // Soft wrap changes row heights; re-measure everything.
  useEffect(() => {
    virtualizer.measure();
  }, [softWrap, rowHeight, virtualizer]);

  useLayoutEffect(() => {
    if (!follow || count === 0) return;
    programmatic.current = true;
    virtualizer.scrollToIndex(count - 1, { align: "end" });
    const el = scrollRef.current;
    if (el) el.scrollTop = el.scrollHeight;
    requestAnimationFrame(() => (programmatic.current = false));
  }, [version, count, follow, virtualizer]);

  const onScroll = () => {
    const el = scrollRef.current;
    if (!el) return;
    if (!softWrap) syncHorizontalWindow(el);
    if (programmatic.current) return;
    const atBottom = el.scrollHeight - el.scrollTop - el.clientHeight < rowHeight;
    if (atBottom && selecting) return;
    if (atBottom !== follow) onFollowChange(atBottom);
  };

  const caretRows: CaretRows = {
    count: rows.length,
    text: (i) => {
      const row = rows[i];
      return row?.kind === "line" ? (lines[row.index]?.text ?? "") : "";
    },
  };
  const caret = useConsoleCaret({
    host: scrollRef,
    inner: innerRef,
    rows: caretRows,
    follow,
    onFollowChange,
    pageRows: () => {
      const page = Math.floor((scrollRef.current?.clientHeight ?? 0) / rowHeight);
      return Number.isFinite(page) && page > 0 ? page : 1;
    },
    topRow: () => {
      const offset = scrollRef.current?.scrollTop ?? 0;
      const first = virtualizer.getVirtualItems().find((item) => item.start + item.size > offset);
      return Math.min(first?.index ?? 0, Math.max(0, rows.length - 1));
    },
    reveal: (row, page) => {
      programmatic.current = true;
      // PageUp / PageDown scroll a screen with the caret, as IDEA does; other moves just show it.
      const el = scrollRef.current;
      if (page && el) virtualizer.scrollToOffset(Math.max(0, el.scrollTop + page * rowHeight));
      else virtualizer.scrollToIndex(row, { align: "auto" });
      requestAnimationFrame(() => (programmatic.current = false));
    },
    markKeyboardSelection,
  });

  // Find (⌘F): search the whole buffer, not just the rendered rows, caching completed lines across flushes.
  const findCache = useRef<{
    model: ConsoleModel;
    lines: readonly ConsoleLine[];
    query: string;
    options: FindOptions;
    invalid: boolean;
    byId: Map<number, { text: string; spans: Array<{ start: number; end: number }> }>;
  } | null>(null);
  const found = useMemo((): FindResult => {
    if (!findOpen || !query) {
      findCache.current = null;
      return EMPTY_FIND;
    }
    let cache = findCache.current;
    if (
      !cache ||
      cache.model !== model ||
      cache.lines !== lines ||
      cache.query !== query ||
      cache.options.caseSensitive !== findOptions.caseSensitive ||
      cache.options.wholeWord !== findOptions.wholeWord ||
      cache.options.regex !== findOptions.regex
    ) {
      const probe = findInLines([], query, findOptions, 1);
      cache = { model, lines, query, options: findOptions, invalid: probe.invalid, byId: new Map() };
      findCache.current = cache;
    }
    if (cache.invalid) return { matches: [], overflow: false, invalid: true };
    const firstId = lines[0]?.id ?? 0;
    if (cache.byId.size > lines.length + 512) {
      for (const id of cache.byId.keys()) {
        if (id < firstId) cache.byId.delete(id);
      }
    }
    const matches: ConsoleMatch[] = [];
    // Search physical lines: rows cut at MAX_LINE_LENGTH are joined back, and a match is reported on the
    // row where it starts, with offsets relative to that row (its end may run into the following rows).
    for (let i = 0; i < lines.length;) {
      const line = lines[i]!;
      let next = i + 1;
      let text = line.text;
      if (line.continues) {
        const parts = [text];
        while (next < lines.length && lines[next - 1]!.continues) parts.push(lines[next++]!.text);
        text = parts.join("");
      }
      let spans: Array<{ start: number; end: number }>;
      const hit = cache.byId.get(line.id);
      let overflow = false;
      if (hit && hit.text === text) {
        spans = hit.spans;
      } else {
        const res = findInLines([{ id: line.id, text }], query, findOptions, MAX_MATCHES - matches.length);
        if (res.invalid) {
          cache.invalid = true;
          return { matches: [], overflow: false, invalid: true };
        }
        spans = res.matches.map((m) => ({ start: m.start, end: m.end }));
        overflow = res.overflow;
        if (!overflow) cache.byId.set(line.id, { text, spans });
        else cache.byId.delete(line.id);
      }
      let row = i;
      let rowStart = 0;
      for (const s of spans) {
        if (matches.length >= MAX_MATCHES) return { matches, overflow: true, invalid: false };
        while (row < next - 1 && s.start >= rowStart + lines[row]!.text.length) rowStart += lines[row++]!.text.length;
        matches.push({ line: row, lineId: lines[row]!.id, start: s.start - rowStart, end: s.end - rowStart });
      }
      if (overflow) return { matches, overflow: true, invalid: false };
      i = next;
    }
    return { matches, overflow: false, invalid: false };
    // eslint-disable-next-line react-hooks/exhaustive-deps -- `version` marks in-place appends to `lines`
  }, [findOpen, model, lines, version, query, findOptions]);
  const activeIndex = found.matches.length ? Math.min(Math.max(active, 0), found.matches.length - 1) : -1;
  const activeMatch = activeIndex >= 0 ? found.matches[activeIndex] : undefined;
  const marksByLine = useMemo(() => marksByRow(found.matches, activeIndex, lines, cut), [found, activeIndex, lines]);
  const rowOfLine = useMemo(() => rowsByLine(rows), [rows]);

  /** The line at the top of the viewport: typing searches from there, as IDEA does. */
  const topLine = () => {
    const offset = scrollRef.current?.scrollTop ?? 0;
    const items = virtualizer.getVirtualItems();
    // The virtualizer also renders overscan rows above the viewport.
    const first = items.find((item) => item.start + item.size > offset) ?? items[0];
    const row = first ? rows[first.index] : undefined;
    if (!row) return 0;
    return row.kind === "line" ? row.index : row.fold.start;
  };
  const selectedText = () => {
    const el = scrollRef.current;
    const selection = window.getSelection();
    if (!el || !selection || !selection.anchorNode || !el.contains(selection.anchorNode)) return "";
    const text = selection.toString();
    return text && !text.includes("\n") ? text.trim() : "";
  };
  const openFind = () => {
    findAnchor.current = topLine();
    // Opening with selected output searches for it (a single line, like the terminal).
    if (!findOpen) {
      const selection = selectedText();
      if (selection) setQuery(selection);
    }
    scrolledMatch.current = null;
    setFindOpen(true);
    onFollowChange(false);
    findInput.current?.focus();
    findInput.current?.select();
  };
  const closeFind = () => {
    scrolledMatch.current = null;
    setFindOpen(false);
    scrollRef.current?.focus();
  };
  const changeQuery = (value: string) => {
    findAnchor.current = topLine();
    // Typing on may grow the match from the same start: reveal it again.
    scrolledMatch.current = null;
    setQuery(value);
  };
  const changeOptions = (next: FindOptions) => {
    findAnchor.current = topLine();
    scrolledMatch.current = null;
    setFindOptions(next);
  };
  const goToMatch = (direction: 1 | -1) => {
    const total = found.matches.length;
    if (!total) return;
    setActive((current) => {
      const from = current >= 0 && current < total ? current : activeIndex;
      return (from + direction + total) % total;
    });
  };

  const findWasOpen = useRef(false);
  useEffect(() => {
    if (findOpen) {
      findWasOpen.current = true;
      findInput.current?.focus();
      findInput.current?.select();
    } else if (findWasOpen.current) {
      // Closed from the toolbar rather than the bar: put the caret back in the console.
      findWasOpen.current = false;
      scrollRef.current?.focus();
    }
  }, [findOpen]);

  // The bar owns Escape / Enter / F3 / ⌘G while it is focused; keep the IDE keymap out.
  useEffect(() => {
    if (!findOpen) return;
    return registerKeyClaim((e) => !!(e.target as Element | null)?.closest?.("[data-console-find]"));
  }, [findOpen]);

  // A new query (or option) starts from the viewport, not from the top of the output.
  useEffect(() => {
    if (!findOpen) return;
    const next = found.matches.findIndex((match) => match.line >= findAnchor.current);
    setActive(next >= 0 ? next : 0);
    // eslint-disable-next-line react-hooks/exhaustive-deps -- new output keeps the current match
  }, [findOpen, query, findOptions]);

  // Bring the current match into view; expand a collapsed fold that hides it.
  useEffect(() => {
    if (!findOpen || !activeMatch) return;
    const key = `${activeMatch.lineId}:${activeMatch.start}`;
    if (scrolledMatch.current === key) return;
    const rowIndex = rowOfLine.get(activeMatch.line);
    if (rowIndex === undefined) {
      for (const row of rows) {
        const fold = row.fold;
        if (fold && activeMatch.line >= fold.start && activeMatch.line < fold.start + fold.count) {
          setExpanded((s) => {
            const next = new Set(s);
            next.add(fold.id);
            return next;
          });
          break;
        }
      }
      return;
    }
    virtualizer.scrollToIndex(rowIndex, { align: "center" });
    scrolledMatch.current = key;
    revealRow.current = rowIndex;
  }, [findOpen, activeMatch, rowOfLine, rows, virtualizer]);
  // A virtualized row may mount a render after the scroll above; then bring the match on a wide line into view.
  useEffect(() => {
    if (revealRow.current === null) return;
    const mark = scrollRef.current?.querySelector(`[data-index="${revealRow.current}"] [data-find-current]`);
    if (!mark) return;
    revealRow.current = null;
    revealing.current = true;
    mark.scrollIntoView({ block: "nearest", inline: "nearest" });
    requestAnimationFrame(() => (revealing.current = false));
  });

  const [currentLink, setCurrentLink] = useState<LinkPosition | null>(null);
  // Read by key repeat before the next render; the links are found on demand, once per output change.
  const stepFrom = useRef<LinkPosition | null>(null);
  const linksCache = useRef<{ rows: ReturnType<typeof rowsByLine>; links: FileLink[] } | null>(null);
  useOccurrenceNavigator(occurrences ?? null, (dir, focus) => {
    if (linksCache.current?.rows !== rowOfLine)
      linksCache.current = { rows: rowOfLine, links: fileLinks(lines, (i) => rowOfLine.has(i)) };
    const { links } = linksCache.current;
    const index = stepFileLink(links, stepFrom.current, dir);
    if (index === null) return null;
    const hit = links[index]!;
    stepFrom.current = { lineId: hit.lineId, start: hit.start };
    setCurrentLink(stepFrom.current);
    onFollowChange(false);
    programmatic.current = true;
    virtualizer.scrollToIndex(rowOfLine.get(hit.line)!, { align: "center" });
    requestAnimationFrame(() => (programmatic.current = false));
    void openTarget(hit.link.target, cwd, focus, module, container);
    return { index: index + 1, total: links.length };
  });

  /** Rows are virtualized, so "everything" is a selection of the container, not of the mounted rows. */
  const selectAll = () => {
    const inner = innerRef.current;
    if (inner) window.getSelection()?.selectAllChildren(inner);
  };
  const allSelected = () => {
    const inner = innerRef.current;
    const s = window.getSelection();
    return (
      !!inner &&
      !!s &&
      !s.isCollapsed &&
      s.anchorNode === inner &&
      s.focusNode === inner &&
      s.anchorOffset === 0 &&
      s.focusOffset === inner.childNodes.length
    );
  };
  /** A keyboard selection keeps only its ends mounted: its text comes from the lines. */
  const keyboardSelectionText = () => {
    const el = scrollRef.current;
    const s = window.getSelection();
    if (!keyboardSelection() || !el || !s || s.isCollapsed) return null;
    const anchor = caretFromDom(el, s.anchorNode, s.anchorOffset);
    const focus = caretFromDom(el, s.focusNode, s.focusOffset);
    return anchor && focus ? selectionText(lines, rows, anchor, focus) : null;
  };
  /** The selected text; after Select All the whole buffer, including rows that are not mounted. */
  const selectedOutput = () =>
    allSelected() ? model.text() : (keyboardSelectionText() ?? window.getSelection()?.toString() ?? "");

  /** The output line a context menu opened on; folds and the input row have none. */
  const lineAt = (target: EventTarget) => {
    const index = (target as Element).closest?.("[data-index]")?.getAttribute("data-index");
    const row = index == null ? undefined : rows[Number(index)];
    const line = row?.kind === "line" ? lines[row.index] : undefined;
    return line && line.kind !== "system" ? line.text : null;
  };

  const onContextMenu = (e: MouseEvent) => {
    e.preventDefault();
    const selection = selectedOutput();
    const foldText = foldLineText(selection, lineAt(e.target));
    showContextMenu(e, [
      {
        label: "Copy",
        icon: "copy",
        shortcut: formatBinding(hostBinding("Meta+C")),
        disabled: !selection,
        run: () => void writeClipboardText(selection).catch(() => undefined),
      },
      { label: "Select All", shortcut: formatBinding(hostBinding("Meta+A")), run: selectAll },
      { label: "Copy All", run: () => void writeClipboardText(model.text()).catch(() => undefined) },
      {
        label: "Find…",
        icon: "search",
        shortcut: formatBinding(hostBinding("Meta+F")),
        run: openFind,
      },
      {
        label: "Search with Google",
        disabled: !selection.trim(),
        run: () => void openUrl(`https://www.google.com/search?q=${encodeURIComponent(selection.trim())}`),
      },
      { kind: "separator" },
      {
        label: "Fold Lines Like This",
        disabled: !foldText,
        // Opens Settings › Console with the text added to the fold patterns, for OK / Cancel there.
        run: () => void executeAction("file.settings", `build.console#${foldText}`),
      },
      { label: "Pause Output", icon: "pause", checked: !!paused, run: togglePaused },
      {
        label: "Clear All",
        icon: "trash",
        disabled: !onClear,
        run: () => {
          setPaused(null);
          onClear?.();
        },
      },
      ...(input
        ? [{ kind: "separator" } as const, { label: "Send EOF", shortcut: "⌃D", run: () => input.onEof() }]
        : []),
    ]);
  };

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.nativeEvent.isComposing) return;
    if (hasPrimaryModifier(e) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "f") {
      e.preventDefault();
      openFind();
      return;
    }
    if (hasPrimaryModifier(e) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "a") {
      e.preventDefault();
      selectAll();
      return;
    }
    if (copySelectionOnKeyDown(e, selectedOutput)) return;
    if (e.target instanceof HTMLButtonElement) return;
    if (caret.onKeyDown(e)) return;
    if (!input) return;
    if (e.key === "d" && e.ctrlKey && !e.metaKey && !e.altKey) {
      e.preventDefault();
      input.onEof();
    } else if (e.key === "Enter" && !e.ctrlKey && !e.metaKey && !e.altKey) {
      e.preventDefault();
      caret.leaveOutput();
      input.onSubmit(input.pending);
      input.onChange("");
    } else if (e.key === "Backspace" && !e.ctrlKey && !e.metaKey) {
      e.preventDefault();
      caret.leaveOutput();
      input.onChange(e.altKey ? input.pending.replace(/\S*\s*$/, "") : [...input.pending].slice(0, -1).join(""));
    } else if (e.key.length === 1 && [...e.key].length === 1 && !e.ctrlKey && !e.metaKey) {
      e.preventDefault();
      caret.leaveOutput();
      input.onChange(input.pending + e.key);
    }
  };

  const onPaste = (e: ClipboardEvent) => {
    if (!input) return;
    const text = e.clipboardData.getData("text/plain");
    if (!text) return;
    e.preventDefault();
    const parts = (input.pending + text).replace(/\r\n?/g, "\n").split("\n");
    const rest = parts.pop() ?? "";
    for (const line of parts) input.onSubmit(line);
    input.onChange(rest);
  };

  const pendingInput = input && (
    <span className={styles.userInput} data-caret-skip="">
      {input.pending}
      <span className={styles.inputCaret} aria-hidden />
    </span>
  );
  const foldButton = (fold: Fold, attached: boolean) =>
    fold.expanded ? (
      <button
        key={fold.id}
        type="button"
        className={styles.foldToggle}
        style={{ height: rowHeight }}
        title={tx("Collapse folded lines")}
        aria-label={tx("Collapse folded lines")}
        aria-expanded={true}
        onClick={() => toggleFold(fold.id)}
      >
        <Icon name="chevron-down" size={10} />
      </button>
    ) : (
      <button
        key={fold.id}
        type="button"
        className={styles.fold}
        title={tx("Expand folded lines")}
        aria-expanded={false}
        onClick={() => toggleFold(fold.id)}
      >
        {`${attached ? " " : ""}${fold.count === 1 ? tx`<${fold.count} internal line>` : tx`<${fold.count} internal lines>`}`}
      </button>
    );

  const items = virtualizer.getVirtualItems();
  return (
    <div className={styles.consoleWrap}>
      {/* A console whose find bar is not driven by a toolbar (a stack-trace tab, say) still
          needs a visible way in: the same Find the Run toolbar offers, over the output. */}
      {controlledFindOpen === undefined && !findOpen && (
        <button
          type="button"
          className={styles.consoleFindOpen}
          title="Find…"
          aria-label="Find in console"
          onClick={() => setFindOpen(true)}
        >
          <Icon name="search" size={14} />
        </button>
      )}
      {findOpen && (
        <ConsoleFindBar
          query={query}
          onChange={changeQuery}
          options={findOptions}
          onOptionsChange={changeOptions}
          count={found.matches.length}
          active={activeIndex}
          overflow={found.overflow}
          invalid={found.invalid}
          inputRef={findInput}
          onNext={() => goToMatch(1)}
          onPrevious={() => goToMatch(-1)}
          onClose={closeFind}
        />
      )}
      <div
        ref={scrollRef}
        className={clsx(styles.console, softWrap && styles.wrap)}
        style={{
          fontFamily: consoleFont.family,
          fontSize: `${consoleFont.size}px`,
          fontWeight: consoleFont.weight,
          ["--fw-code-bold" as string]: String(consoleFont.boldWeight),
          lineHeight: `${rowHeight}px`,
        }}
        role="log"
        aria-live="off"
        aria-label={aria["aria-label"] ?? "Console"}
        tabIndex={0}
        onScroll={onScroll}
        onContextMenu={onContextMenu}
        onKeyDown={onKeyDown}
        onCopy={(e) => {
          // Native copy (menu, macOS) would take only the mounted rows.
          const text = allSelected() ? model.text() : keyboardSelectionText();
          if (text === null) return;
          e.preventDefault();
          e.clipboardData.setData("text/plain", text);
        }}
        onPaste={onPaste}
        data-autofocus=""
      >
        <div
          ref={innerRef}
          className={styles.consoleInner}
          style={{
            height: virtualizer.getTotalSize(),
            // Rows are mounted only near the viewport; the widest line sets the scroll width.
            minWidth: softWrap ? undefined : `calc(${columns}ch + 24px)`,
          }}
        >
          <div ref={caret.caretRef} className={styles.caret} hidden aria-hidden />
          {items.map((item) => {
            const row = rows[item.index];
            if (!row) {
              return (
                <div
                  key={item.key}
                  data-index={item.index}
                  ref={softWrap ? virtualizer.measureElement : undefined}
                  className={styles.line}
                  style={rowStyle(item.start)}
                >
                  {pendingInput}
                </div>
              );
            }
            if (row.kind === "fold") {
              return (
                <div
                  key={item.key}
                  data-index={item.index}
                  ref={softWrap ? virtualizer.measureElement : undefined}
                  className={styles.line}
                  style={rowStyle(item.start)}
                >
                  {foldButton(row.fold, false)}
                </div>
              );
            }
            const line = lines[row.index];
            if (!line) return null;
            // A plugin's whole-line rule replaces the level colour. The level colour is the
            // inherited fallback; spans with their own ANSI colour win (rule styles replace those).
            const ruled = matchConsoleRules(line.text, line.kind, consoleRules);
            const color = ruled?.line ? ruled.line.fg : logLineColor(line.text, line.kind, logColors);
            return (
              <div
                key={item.key}
                data-index={item.index}
                ref={softWrap ? virtualizer.measureElement : undefined}
                className={clsx(styles.line, styles[line.kind])}
                style={{ ...rowStyle(item.start), color, background: ruled?.line?.bg }}
              >
                {row.fold?.expanded && foldButton(row.fold, false)}
                <Line
                  line={line}
                  marks={marksByLine.get(row.index)}
                  rules={ruled}
                  text={line.text}
                  spans={line.spans}
                  cwd={cwd}
                  module={module}
                  container={container}
                  currentLink={currentLink?.lineId === line.id ? currentLink.start : undefined}
                  colStart={colWindow?.start}
                  colEnd={colWindow?.end}
                />
                {row.fold && !row.fold.expanded && foldButton(row.fold, true)}
                {inputInline && item.index === rows.length - 1 && pendingInput}
                {/* A row cut at MAX_LINE_LENGTH continues on the next: no line break in a copied selection. */}
                {!line.continues && "\n"}
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}
