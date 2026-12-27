/**
 * ClipCode copy picker: before a folder (or several paths) is copied, the tree of what the copy would take,
 * with folder sizes and an estimated token total; caches and ignored paths start unticked.
 */
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { ClipCopySource, ClipScanNode, RequestId } from "@/bindings";
import { tx } from "@/platform/i18n";
import { call, commands, isCancelled, isTauri, nextRequestId } from "@/platform/ipc";
import { Button, Checkbox, Dialog, ProgressBar, SearchField, SegmentedControl, Tree } from "@/ui";
import { notifications } from "@/workbench/contributions";
import { compressionSummary } from "./clipCompression";
import { CheckMark } from "./ClipCheckMark";
import { COPY_CONFIRM_FILE_BYTES, formatBytes } from "./clipNonText";
import {
  defaultChecked,
  filterRoots,
  graft,
  includedLeaves,
  largest,
  leaves,
  openFolders,
  pathsToCopy,
  relativePath,
  sortBySize,
  tallies,
  totals,
  type NodeTally,
} from "./clipCopyPick";
import { openDialog } from "./dialogs";
import styles from "./clip.module.css";

const grouped = (n: number) => n.toLocaleString("en-US");

function copyLabel(name: string): string {
  return tx`Include ${name} in the copy`;
}

function folderCount(t: NodeTally): string {
  const [size, files] = [formatBytes(t.bytes), grouped(t.files)];
  return tx`${size} · ${files} files`;
}

/** A partly ticked folder: what is ticked against all it holds. */
function partCount(t: NodeTally): string {
  const [picked, size, pickedFiles, files] = [
    formatBytes(t.onBytes),
    formatBytes(t.bytes),
    grouped(t.onFiles),
    grouped(t.files),
  ];
  return tx`${picked} of ${size} · ${pickedFiles} of ${files} files`;
}

function matchCount(count: number): string {
  const matches = grouped(count);
  return tx`${matches} matches`;
}

type View = "tree" | "files" | "folders";

/** How much of its parent (or of the largest listed entry) a row takes: the colour of its size. */
function heat(ratio: number | null): "hot" | "warm" | "mid" | "low" | undefined {
  if (ratio === null) return undefined;
  return ratio >= 0.5 ? "hot" : ratio >= 0.15 ? "warm" : ratio >= 0.03 ? "mid" : "low";
}
const VIEWS = [
  { value: "tree", label: "Tree" },
  { value: "files", label: "Largest files" },
  { value: "folders", label: "Largest folders" },
] as const;
const LARGEST_ROWS = 200;
const SIZES = [
  { value: "0", label: "All sizes" },
  { value: "102400", label: "≥ 100 KB" },
  { value: "1048576", label: "≥ 1 MB" },
  { value: "10485760", label: "≥ 10 MB" },
];

function sizeText(text: string) {
  return text.split(/(\d+(?:\.\d+)? (?:KB|MB|GB|B)\b)/).map((part, i, parts) =>
    i % 2 ? (
      <span key={parts[i - 1] + part} data-unit={part.split(" ")[1]}>
        {part}
      </span>
    ) : (
      part
    ),
  );
}

function pickSummary(count: number, bytes: number, estimate: number): string {
  const [files, size, tokens] = [grouped(count), formatBytes(bytes), grouped(estimate)];
  return tx`${files} files · ${size} · ≈${tokens} tokens`;
}

export interface CopyPick {
  paths: string[];
  /** What the picker showed when Copy was pressed; null when no picker was shown (one file). */
  confirmed: ConfirmedPick | null;
}

/** File count and largest file the user saw in the picker: a copy within them is not confirmed again. */
export interface ConfirmedPick {
  files: number;
  largest: number;
}

/**
 * The paths to copy for a selection: the picker's choice for a folder or several paths, the selection itself
 * for one file. `null` when the user cancels or there is nothing to show.
 */
export async function openCopyPicker(paths: string[]): Promise<CopyPick | null> {
  if (paths.length === 1) {
    const kind = await call(commands.fsEntryKind(paths[0]!)).catch(() => null);
    if (kind !== "dir") return { paths, confirmed: null };
  }
  return new Promise((resolve) => {
    // One callback for the dialog's life: the scan effect depends on it.
    const onDone = (pick: CopyPick | null) => {
      close();
      resolve(pick);
    };
    const close = openDialog(() => <CopyPickerDialog paths={paths} onDone={onDone} />);
  });
}

/**
 * The picker over an already scanned tree of a copy of commits, everything ticked and its folders open.
 * `sourceOf` is the copy of the ticked paths; `null` when the user cancels.
 */
export function openCommitPicker(
  tree: ClipScanNode,
  sourceOf: (paths: string[]) => ClipCopySource,
): Promise<ClipCopySource | null> {
  return new Promise((resolve) => {
    const onDone = (pick: CopyPick | null) => {
      close();
      resolve(pick && sourceOf(pick.paths));
    };
    const close = openDialog(() => (
      <CopyPickerDialog paths={NO_PATHS} scanned={tree} sourceOf={sourceOf} onDone={onDone} />
    ));
  });
}

const NO_PATHS: string[] = [];
/** Up to this many files a copy of commits opens with every folder open; more would hide the overview. */
const OPEN_ALL = 50;
const filesSource = (paths: string[]): ClipCopySource => ({ kind: "files", paths });

function CompressionPreview({ paths, sourceOf }: { paths: string[]; sourceOf: (paths: string[]) => ClipCopySource }) {
  const [running, setRunning] = useState(false);
  const [dense, setDense] = useState(false);
  const [estimate, setEstimate] = useState<{ paths: string[]; text: string }>();
  const pending = useRef<{ request: RequestId; stop: AbortController } | null>(null);
  // Closing the picker stops an estimate: its Git processes and encoder would slow the copy down.
  useEffect(
    () => () => {
      if (!pending.current) return;
      pending.current.stop.abort();
      void commands.cancelRequest(pending.current.request).catch(() => {});
    },
    [],
  );
  const measure = async () => {
    setRunning(true);
    const request = nextRequestId();
    const stop = new AbortController();
    pending.current = { request, stop };
    try {
      const result = await call(commands.clipCopy(request, sourceOf(paths), "include", null));
      if (stop.signal.aborted) return;
      const text = result.files
        ? await compressionSummary(result.text, dense, { signal: stop.signal })
        : tx("Nothing to copy");
      setEstimate({ paths, text });
    } catch {
      setEstimate({ paths, text: tx("Compression estimate unavailable") });
    } finally {
      pending.current = null;
      setRunning(false);
    }
  };
  return (
    <div className={styles.compression}>
      <Button
        size="small"
        disabled={!paths.length || running}
        onClick={() => void measure()}
        title={tx("Estimate compressed size including non-text files without changing the clipboard")}
      >
        {tx("Estimate compression")}
      </Button>
      <Checkbox
        checked={dense}
        disabled={running}
        onChange={(v) => {
          setDense(v);
          setEstimate(undefined);
        }}
        label={tx("Brotli high compression (slower)")}
      />
      <span aria-live="polite">
        {running
          ? tx("Estimating compression…")
          : estimate?.paths === paths
            ? sizeText(estimate.text)
            : tx("Local estimate · includes non-text files")}
      </span>
    </div>
  );
}

function CopyPickerDialog({
  paths,
  scanned,
  sourceOf = filesSource,
  onDone,
}: {
  paths: string[];
  /** The tree to show instead of scanning `paths` on disk. */
  scanned?: ClipScanNode;
  sourceOf?: (paths: string[]) => ClipCopySource;
  onDone: (pick: CopyPick | null) => void;
}) {
  const [roots, setRoots] = useState<ClipScanNode[] | null>(() => (scanned ? [scanned] : null));
  const [checked, setChecked] = useState<Set<string>>(() => (scanned ? defaultChecked([scanned]) : new Set()));
  const [opening, setOpening] = useState<Set<string>>(new Set());
  const [query, setQuery] = useState("");
  const [minimum, setMinimum] = useState("0");
  const [folder, setFolder] = useState<string | null>(null);
  const [view, setView] = useState<View>("tree");
  const [bySize, setBySize] = useState(false);
  const [expanded, setExpanded] = useState<Set<string>>(
    () => new Set(scanned ? (scanned.files <= OPEN_ALL ? openFolders([scanned]) : [scanned.path]) : paths),
  );

  useEffect(() => {
    if (scanned) return;
    const request = nextRequestId();
    let live = true;
    call(commands.clipCopyScan(request, paths, true))
      .then((r) => {
        if (!live) return;
        if (r.every((n) => n.files === 0)) {
          notifications().notify({
            group: "clipcode",
            level: "warning",
            title: "Nothing to copy",
            body: tx(
              "Nothing in the selection can be copied: Git metadata, nested repositories, folder symlinks and files the ClipCode filters exclude are left out.",
            ),
          });
          return onDone(null);
        }
        setRoots(r);
        setChecked(defaultChecked(r));
        setExpanded(new Set(r.map((n) => n.path)));
      })
      .catch((e: unknown) => {
        if (!live || isCancelled(e)) return;
        notifications().notify({ group: "clipcode", level: "warning", title: "ClipCode copy failed", body: String(e) });
        onDone(null);
      });
    return () => {
      live = false;
      void commands.cancelRequest(request).catch(() => {});
    };
  }, [paths, scanned, onDone]);

  /** Inspecting an excluded folder must not tick it. Only expand an existing tick. */
  const open = (node: ClipScanNode, inspectOnly = false) => {
    setOpening((s) => new Set(s).add(node.path));
    call(commands.clipCopyScan(nextRequestId(), [node.path], false))
      .then(([next]) => {
        if (!next) return;
        setRoots((r) => r && graft(r, node.path, next));
        if (inspectOnly) showFiles(node);

        setChecked((s) => {
          const out = new Set(s);
          if (!out.delete(node.path)) return s;
          for (const l of leaves(next)) out.add(l.path);
          return out;
        });
      })
      .catch((e: unknown) =>
        notifications().notify({ group: "clipcode", level: "warning", title: "ClipCode copy failed", body: String(e) }),
      )
      .finally(() =>
        setOpening((s) => {
          const out = new Set(s);
          out.delete(node.path);
          return out;
        }),
      );
  };

  /** Ticks (or unticks) leaves; a folder ticked under a filter takes only its matches. */
  const setLeaves = (ls: ClipScanNode[], on: boolean) => {
    setChecked((s) => {
      const next = new Set(s);
      for (const l of ls) {
        if (on) next.add(l.path);
        else next.delete(l.path);
      }
      return next;
    });
    if (on) ls.filter((l) => l.collapsed && !opening.has(l.path)).forEach((l) => open(l));
  };
  const toggle = (node: ClipScanNode) => {
    const ls = leaves(node);
    setLeaves(ls, !ls.every((l) => checked.has(l.path)));
  };

  const sum = useMemo(() => (roots ? totals(roots, checked) : null), [roots, checked]);
  const counts = useMemo(() => (roots ? tallies(roots, checked) : new Map<string, NodeTally>()), [roots, checked]);
  const scope = useMemo(() => {
    if (!folder || !roots) return roots;
    const find = (nodes: ClipScanNode[]): ClipScanNode | undefined => {
      for (const n of nodes) {
        if (n.path === folder) return n;
        if (n.dir) {
          const child = find(n.children);
          if (child) return child;
        }
      }
    };
    const node = find(roots);
    return node ? [node] : roots;
  }, [roots, folder]);
  const filtering = !!query.trim() || minimum !== "0" || !!folder;
  const shown = useMemo(() => (scope ? filterRoots(scope, query, Number(minimum)) : []), [scope, query, minimum]);
  const shownLeaves = useMemo(() => (filtering ? shown.flatMap(leaves) : null), [shown, filtering]);
  const visible = useMemo(() => (filtering ? totals(shown, checked) : null), [filtering, shown, checked]);
  const treeRoots = useMemo(() => (bySize ? sortBySize(shown) : shown), [shown, bySize]);
  const parentBytes = useMemo(() => {
    const out = new Map<string, number>();
    const visit = (n: ClipScanNode) => {
      if (!n.dir || n.collapsed) return;
      for (const c of n.children) {
        out.set(c.path, n.size ?? 0);
        visit(c);
      }
    };
    roots?.forEach(visit);
    return out;
  }, [roots]);
  const [limit, setLimit] = useState(LARGEST_ROWS);
  const ranked = useMemo(() => (view === "tree" ? [] : largest(shown, view, limit + 1)), [shown, view, limit]);

  const [filterExpanded, setFilterExpanded] = useState<Set<string> | null>(null);
  const opened = useMemo(
    () => (filtering && view === "tree" ? (filterExpanded ?? new Set(openFolders(shown))) : expanded),
    [filtering, view, filterExpanded, shown, expanded],
  );
  /** The tree reads one of two expansion sets: the filter's own while filtering. */
  const setOpened = (keys: string[]) => (filtering ? setFilterExpanded : setExpanded)(new Set(keys));
  const showFiles = (node: ClipScanNode) => {
    setFolder(node.path);
    setView("files");
    setFilterExpanded(null);
    setLimit(LARGEST_ROWS);
  };
  const inspect = (n: ClipScanNode) =>
    n.dir && (
      <Button
        variant="ghost"
        size="small"
        className={styles.inspect}
        disabled={opening.has(n.path)}
        aria-label={tx`Largest files in ${n.name}`}
        title={tx("Show largest files in this folder")}
        onMouseDown={(e) => e.stopPropagation()}
        onClick={(e) => {
          e.stopPropagation();
          if (n.collapsed) open(n, true);
          else showFiles(n);
        }}
      >
        {tx("Top files")}
      </Button>
    );

  // Bulk ticks leave caches and ignored entries alone (ticking one reads all of it, a whole `target`); unticks take everything shown.
  const matches = useMemo(() => (filtering ? includedLeaves(shown) : null), [shown, filtering]);
  const bulk = (on: boolean) => setLeaves(on ? (matches ?? includedLeaves(shown)) : shown.flatMap(leaves), on);

  const checkFor = (n: ClipScanNode) => {
    const tally = counts.get(n.path);
    let total = tally?.files ?? 0;
    let on = tally?.onFiles ?? 0;
    if (filtering || !total) {
      const matches = leaves(n);
      total = matches.length;
      on = matches.filter((l) => checked.has(l.path)).length;
    }
    return (
      <CheckMark
        checked={on > 0 && on === total}
        indeterminate={on > 0 && on < total}
        disabled={false}
        label={copyLabel(n.name)}
        onToggle={() => toggle(n)}
      />
    );
  };
  const noteFor = (n: ClipScanNode): ReactNode => {
    const note = n.excluded
      ? tx(n.excluded === "cache" ? "cache" : "ignored")
      : n.flag === "overLimit"
        ? tx("over size limit")
        : n.flag === "nonText"
          ? tx("non-text")
          : null;
    return (
      <>
        {note && <span className={styles.nodeNote}>{note}</span>}
        {opening.has(n.path) && <span className={styles.nodeNote}>{tx("reading…")}</span>}
      </>
    );
  };
  const countFor = (n: ClipScanNode, base: number | undefined) => {
    const t = counts.get(n.path);
    const ratio = base ? Math.min(1, (n.size ?? 0) / base) : null;
    const level = heat(ratio);
    const big = !n.dir && (n.size ?? 0) > COPY_CONFIRM_FILE_BYTES;
    const part = !!t && n.dir && t.onFiles > 0 && t.onFiles < t.files;
    return (
      <span className={styles.sizeCell} data-heat={level} data-excluded={n.excluded ? "" : undefined}>
        <span
          className={styles.count}
          title={n.size == null ? undefined : tx`${grouped(n.size)} bytes`}
          data-big={big || undefined}
          data-part={part || undefined}
        >
          {sizeText(!n.dir || !t ? formatBytes(n.size) : part ? partCount(t) : folderCount(t))}
        </span>
        {/* Last, at a fixed column, so the bars line up whatever the text before them. */}
        <span className={styles.sizeBar} data-empty={ratio === null || undefined} aria-hidden>
          {/* Under 1% a fill is a stray dot, not a bar. */}
          {ratio !== null && ratio >= 0.01 && <span style={{ width: `${ratio * 100}%` }} />}
        </span>
      </span>
    );
  };
  const chosen = useMemo(() => (roots ? pathsToCopy(roots, checked) : []), [roots, checked]);
  const hidden =
    sum && visible && sum.files > visible.files
      ? tx`${grouped(sum.files - visible.files)} selected outside filter · ${formatBytes(sum.bytes - visible.bytes)}`
      : null;

  return (
    <Dialog
      open
      title="ClipCode: Copy to Clipboard"
      onClose={() => onDone(null)}
      width={840}
      resizable="both"
      buttons={[
        {
          label: "Copy",
          role: "default",
          disabled: !chosen.length,
          // A folder not read yet hides its largest file: then the large-copy confirm still applies.
          onClick: () =>
            onDone({
              paths: chosen,
              confirmed: sum && !sum.unmeasured ? { files: sum.files, largest: sum.largest } : null,
            }),
        },
        { label: "Cancel", role: "cancel" },
      ]}
      footerStart={
        sum && (
          <span className={styles.pickTotals} role="status">
            {sizeText(pickSummary(sum.files, sum.bytes, sum.tokens))}
            <span className={styles.note}>
              {" "}
              {opening.size
                ? tx("(estimate; still reading folders)")
                : sum.unmeasured
                  ? tx("(estimate; some folders not read)")
                  : tx("(estimate, file content only)")}
            </span>
          </span>
        )
      }
    >
      <div className={styles.pickContent}>
        <div className={styles.pickToolbar}>
          <SearchField
            className={styles.pickFilter}
            value={query}
            onChange={(q) => {
              setQuery(q);
              setFilterExpanded(null);
            }}
            placeholder={tx("Filter: name or path, *.ts, !test excludes")}
            aria-label={tx("Filter files to copy")}
            trailing={shownLeaves && <span className={styles.matchNote}>{matchCount(shownLeaves.length)}</span>}
          />
          <SegmentedControl<View> aria-label={tx("Copy picker view")} value={view} options={VIEWS} onChange={setView} />
        </div>
        <div className={styles.pickToolbar}>
          <SegmentedControl
            aria-label={tx("File size")}
            options={SIZES}
            value={minimum}
            onChange={(v) => {
              setMinimum(v);
              setFilterExpanded(null);
            }}
          />
          {folder && (
            <Button
              variant="ghost"
              size="small"
              className={styles.folderScope}
              title={folder}
              aria-label={tx("Clear folder filter")}
              onClick={() => {
                setFolder(null);
                setFilterExpanded(null);
              }}
            >
              {tx("All folders")} / {scope?.[0]?.name} ×
            </Button>
          )}
        </div>
        <div className={styles.pickToolbar}>
          <Button
            variant="ghost"
            size="small"
            disabled={!roots || matches?.length === 0}
            onClick={() => bulk(true)}
            title={tx("Caches and ignored paths are ticked one by one")}
          >
            {filtering ? tx("Tick matches") : tx("Tick all")}
          </Button>
          <Button variant="ghost" size="small" disabled={!roots} onClick={() => bulk(false)}>
            {filtering ? tx("Untick matches") : tx("Untick all")}
          </Button>
          <Button
            variant="ghost"
            size="small"
            disabled={!roots}
            onClick={() => roots && setChecked(defaultChecked(roots))}
          >
            {tx("Reset ticks")}
          </Button>
          {filtering && (
            <Button
              variant="ghost"
              size="small"
              disabled={!matches?.length}
              onClick={() => setChecked(defaultChecked(shown))}
            >
              {tx("Only matches")}
            </Button>
          )}
          {view === "tree" && (
            <>
              <Button variant="ghost" size="small" disabled={!roots} onClick={() => setOpened(openFolders(shown))}>
                {tx("Expand all")}
              </Button>
              <Button variant="ghost" size="small" disabled={!roots} onClick={() => setOpened([])}>
                {tx("Collapse all")}
              </Button>
            </>
          )}
          {view === "tree" && (
            <Checkbox className={styles.pickSort} checked={bySize} onChange={setBySize} label={tx("Largest first")} />
          )}
        </div>
        {hidden && (
          <div className={styles.hiddenPick} role="note">
            {sizeText(hidden)}
          </div>
        )}
        <div className={styles.pickBody}>
          {!roots ? (
            <div className={styles.note} role="status">
              {tx("Scanning…")}
              <ProgressBar aria-label={tx("Scanning…")} />
            </div>
          ) : !shown.length ? (
            <div className={styles.note} role="status">
              {tx("Nothing matches the filter.")}
            </div>
          ) : view === "tree" ? (
            <Tree<ClipScanNode>
              roots={treeRoots}
              getKey={(n) => n.path}
              getLabel={(n) => n.name}
              getChildren={(n) => (n.dir && !n.collapsed ? n.children : undefined)}
              isExpandable={(n) => n.dir && !n.collapsed}
              expanded={opened}
              onExpandedChange={filtering ? setFilterExpanded : setExpanded}
              aria-label={tx("Files to copy")}
              renderNode={(n) => (
                <span className={`${styles.nodeRow} ${styles.pickRow}`}>
                  <span className={styles.nodeMain}>
                    {checkFor(n)}
                    <span className={styles.nodeName} data-excluded={n.excluded ?? undefined} title={n.path}>
                      {n.name}
                    </span>
                    {noteFor(n)}
                  </span>
                  {inspect(n)}
                  {countFor(n, parentBytes.get(n.path))}
                </span>
              )}
            />
          ) : (
            <div className={styles.rankPane}>
              <ul className={styles.rankList} aria-label={tx(view === "files" ? "Largest files" : "Largest folders")}>
                {ranked.slice(0, limit).map(({ node, root }) => {
                  const full = relativePath(root, node.path);
                  // One root: its name would open every row.
                  const rel = scope?.length === 1 && node !== root ? full.slice(root.name.length + 1) : full;
                  const cut = rel.lastIndexOf("/") + 1;
                  return (
                    <li key={node.path} className={styles.rankRow}>
                      <span className={styles.nodeMain}>
                        {checkFor(node)}
                        <span className={styles.nodeName} data-excluded={node.excluded ?? undefined} title={node.path}>
                          <span className={styles.rankDir}>{rel.slice(0, cut)}</span>
                          {rel.slice(cut)}
                        </span>
                        {noteFor(node)}
                      </span>
                      {inspect(node)}
                      {countFor(node, ranked[0]?.node.size ?? undefined)}
                    </li>
                  );
                })}
                {ranked.length > limit && (
                  <li>
                    <Button size="small" onClick={() => setLimit((n) => n + LARGEST_ROWS)}>
                      {tx("Show more")}
                    </Button>
                  </li>
                )}
              </ul>
              {view === "files" && shown.flatMap(leaves).some((l) => l.collapsed) && (
                <div className={styles.rankFoot}>
                  {tx("Use Top files on a cache or ignored folder to inspect it without ticking it.")}
                </div>
              )}
            </div>
          )}
        </div>
        {isTauri() && <CompressionPreview paths={chosen} sourceOf={sourceOf} />}
      </div>
    </Dialog>
  );
}
