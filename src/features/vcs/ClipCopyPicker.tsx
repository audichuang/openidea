/**
 * ClipCode copy picker: before a folder (or several paths) is copied, the tree of what the copy would take,
 * with folder sizes and an estimated token total; caches and ignored paths start unticked.
 */
import { useEffect, useMemo, useState } from "react";
import type { ClipScanNode } from "@/bindings";
import { tx } from "@/platform/i18n";
import { call, commands, isCancelled, nextRequestId } from "@/platform/ipc";
import { Dialog, Tree } from "@/ui";
import { notifications } from "@/workbench/contributions";
import { CheckMark } from "./ClipCheckMark";
import { COPY_CONFIRM_FILE_BYTES, formatBytes } from "./clipNonText";
import { defaultChecked, graft, leaves, pathsToCopy, totals } from "./clipCopyPick";
import { openDialog } from "./dialogs";
import styles from "./clip.module.css";

const grouped = (n: number) => n.toLocaleString("en-US");

function copyLabel(name: string): string {
  return tx`Include ${name} in the copy`;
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

function CopyPickerDialog({ paths, onDone }: { paths: string[]; onDone: (pick: CopyPick | null) => void }) {
  const [roots, setRoots] = useState<ClipScanNode[] | null>(null);
  const [checked, setChecked] = useState<Set<string>>(new Set());
  const [opening, setOpening] = useState<Set<string>>(new Set());

  useEffect(() => {
    const request = nextRequestId();
    let live = true;
    call(commands.clipCopyScan(request, paths, true))
      .then((r) => {
        if (!live) return;
        setRoots(r);
        setChecked(defaultChecked(r));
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

  const toggle = (node: ClipScanNode) => {
    const ls = leaves(node);
    const on = !ls.every((l) => checked.has(l.path));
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

  const sum = useMemo(() => (roots ? totals(roots, checked) : null), [roots, checked]);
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
      <div className={styles.pickBody}>
        {!roots ? (
          <div className={styles.note} role="status">
            {tx("Scanning…")}
          </div>
        ) : (
          <Tree<ClipScanNode>
            roots={roots}
            getKey={(n) => n.path}
            getLabel={(n) => n.name}
            getChildren={(n) => (n.dir && !n.collapsed ? n.children : undefined)}
            isExpandable={(n) => n.dir && !n.collapsed}
            defaultExpanded={roots.map((r) => r.path)}
            aria-label={tx("Files to copy")}
            renderNode={(n) => {
              const ls = leaves(n);
              const on = ls.filter((l) => checked.has(l.path)).length;
              const big = !n.dir && (n.size ?? 0) > COPY_CONFIRM_FILE_BYTES;
              const note = n.excluded
                ? tx(n.excluded === "cache" ? "cache" : "ignored")
                : n.flag === "overLimit"
                  ? tx("over size limit")
                  : n.flag === "nonText"
                    ? tx("non-text")
                    : null;
              return (
                <span className={styles.nodeRow}>
                  <span className={styles.nodeMain}>
                    <CheckMark
                      checked={on > 0 && on === ls.length}
                      indeterminate={on > 0 && on < ls.length}
                      disabled={false}
                      label={copyLabel(n.name)}
                      onToggle={() => toggle(n)}
                    />
                    <span className={styles.nodeName} data-excluded={n.excluded ?? undefined} title={n.path}>
                      {n.name}
                    </span>
                    {note && <span className={styles.nodeNote}>{note}</span>}
                    {opening.has(n.path) && <span className={styles.nodeNote}>{tx("reading…")}</span>}
                  </span>
                  <span className={styles.count} data-big={big || undefined}>
                    {n.dir ? `${formatBytes(n.size)} · ${grouped(n.files)}` : formatBytes(n.size)}
                  </span>
                </span>
              );
            }}
          />
        )}
      </div>
    </Dialog>
  );
}
