/**
 * ClipCode copy picker: before a folder (or several paths) is copied, the tree of what the copy would take,
 * with folder sizes and an estimated token total; caches and ignored paths start unticked.
 */
import { useEffect, useMemo, useState, type ReactNode } from "react";
import type { ClipScanNode } from "@/bindings";
import { tx } from "@/platform/i18n";
import { call, commands, isCancelled, nextRequestId } from "@/platform/ipc";
import { Button, Checkbox, Dialog, SearchField, SegmentedControl, Tree } from "@/ui";
import { notifications } from "@/workbench/contributions";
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

function CopyPickerDialog({ paths, onDone }: { paths: string[]; onDone: (pick: CopyPick | null) => void }) {
  const [roots, setRoots] = useState<ClipScanNode[] | null>(null);
  const [checked, setChecked] = useState<Set<string>>(new Set());
  const [opening, setOpening] = useState<Set<string>>(new Set());
  const [query, setQuery] = useState("");
  const [view, setView] = useState<View>("tree");
  const [bySize, setBySize] = useState(false);
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set(paths));

  useEffect(() => {
    const request = nextRequestId();
    let live = true;
    call(commands.clipCopyScan(request, paths, true))
      .then((r) => {
        if (!live) return;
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
  }, [paths, onDone]);

  /** Ticking a collapsed folder reads it, so its content and tokens are counted. */
  const open = (node: ClipScanNode) => {
    setOpening((s) => new Set(s).add(node.path));
    call(commands.clipCopyScan(nextRequestId(), [node.path], false))
      .then(([next]) => {
        if (!next) return;
        setRoots((r) => r && graft(r, node.path, next));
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
    if (on) ls.filter((l) => l.collapsed && !opening.has(l.path)).forEach(open);
  };
  const toggle = (node: ClipScanNode) => {
    const ls = leaves(node);
    setLeaves(ls, !ls.every((l) => checked.has(l.path)));
  };

  const sum = useMemo(() => (roots ? totals(roots, checked) : null), [roots, checked]);
  const counts = useMemo(() => (roots ? tallies(roots, checked) : new Map<string, NodeTally>()), [roots, checked]);
  const shown = useMemo(() => (roots ? filterRoots(roots, query) : []), [roots, query]);
  const shownLeaves = useMemo(() => (query.trim() ? shown.flatMap(leaves) : null), [shown, query]);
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
  const ranked = useMemo(() => (view === "tree" ? [] : largest(shown, view, LARGEST_ROWS)), [shown, view]);

  // A filter opens every folder holding a match, so the matches show without clicking down to them.
  const filterBy = (q: string) => {
    setQuery(q);
    if (q.trim() && roots) setExpanded(new Set(openFolders(filterRoots(roots, q))));
  };

  // Bulk ticks leave caches and ignored entries alone (ticking one reads all of it, a whole `target`); unticks take everything shown.
  const bulk = (on: boolean) => setLeaves(on ? includedLeaves(shown) : shown.flatMap(leaves), on);

  const checkFor = (n: ClipScanNode) => {
    const ls = leaves(n);
    const on = ls.filter((l) => checked.has(l.path)).length;
    return (
      <CheckMark
        checked={on > 0 && on === ls.length}
        indeterminate={on > 0 && on < ls.length}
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
        <span className={styles.count} data-big={big || undefined} data-part={part || undefined}>
          {!n.dir || !t ? formatBytes(n.size) : part ? partCount(t) : folderCount(t)}
        </span>
        {/* Last, at a fixed column, so the bars line up whatever the text before them. */}
        <span className={styles.sizeBar} data-empty={ratio === null || undefined} aria-hidden>
          {/* Under 1% a fill is a stray dot, not a bar. */}
          {ratio !== null && ratio >= 0.01 && <span style={{ width: `${ratio * 100}%` }} />}
        </span>
      </span>
    );
  };
  const chosen = roots ? pathsToCopy(roots, checked) : [];

  return (
    <Dialog
      open
      title="ClipCode: Copy to Clipboard"
      onClose={() => onDone(null)}
      width={720}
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
            {pickSummary(sum.files, sum.bytes, sum.tokens)}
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
            onChange={filterBy}
            placeholder={tx("Filter: name or path, *.ts, !test excludes")}
            aria-label={tx("Filter files to copy")}
            trailing={shownLeaves && <span className={styles.matchNote}>{matchCount(shownLeaves.length)}</span>}
          />
          <SegmentedControl<View> aria-label={tx("Copy picker view")} value={view} options={VIEWS} onChange={setView} />
        </div>
        <div className={styles.pickToolbar}>
          <Button
            variant="ghost"
            size="small"
            disabled={!roots}
            onClick={() => bulk(true)}
            title={tx("Caches and ignored paths are ticked one by one")}
          >
            {query.trim() ? tx("Tick matches") : tx("Tick all")}
          </Button>
          <Button variant="ghost" size="small" disabled={!roots} onClick={() => bulk(false)}>
            {query.trim() ? tx("Untick matches") : tx("Untick all")}
          </Button>
          <Button
            variant="ghost"
            size="small"
            disabled={!roots}
            onClick={() => roots && setChecked(defaultChecked(roots))}
          >
            {tx("Reset ticks")}
          </Button>
          {view === "tree" && (
            <Checkbox className={styles.pickSort} checked={bySize} onChange={setBySize} label={tx("Largest first")} />
          )}
        </div>
        <div className={styles.pickBody}>
          {!roots ? (
            <div className={styles.note} role="status">
              {tx("Scanning…")}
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
              expanded={expanded}
              onExpandedChange={setExpanded}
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
                  {countFor(n, parentBytes.get(n.path))}
                </span>
              )}
            />
          ) : (
            <div className={styles.rankPane}>
              <ul className={styles.rankList} aria-label={tx(view === "files" ? "Largest files" : "Largest folders")}>
                {ranked.map(({ node, root }) => {
                  const full = relativePath(root, node.path);
                  // One root: its name would open every row.
                  const rel = roots.length === 1 ? full.slice(root.name.length + 1) : full;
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
                      {countFor(node, ranked[0]?.node.size ?? undefined)}
                    </li>
                  );
                })}
              </ul>
              {view === "files" && shown.flatMap(leaves).some((l) => l.collapsed) && (
                <div className={styles.rankFoot}>
                  {tx("Files inside caches and ignored folders show once they are ticked.")}
                </div>
              )}
            </div>
          )}
        </div>
      </div>
    </Dialog>
  );
}
