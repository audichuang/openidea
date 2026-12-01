import type { ClipScanNode } from "@/bindings";

/** What a tick acts on: files, and folders listed without their children (caches, ignored folders). */
export const leaves = (n: ClipScanNode): ClipScanNode[] => (n.dir && !n.collapsed ? n.children.flatMap(leaves) : [n]);

/** Ticked when the picker opens: everything but caches and ignored paths (always leaves when the scan returns). */
export const defaultChecked = (roots: readonly ClipScanNode[]): Set<string> =>
  new Set(
    roots
      .flatMap(leaves)
      .filter((l) => !l.excluded)
      .map((l) => l.path),
  );

/**
 * The paths handed to the copy: a folder whose every leaf is ticked goes as the folder itself (the same
 * payload as copying that folder without the picker), otherwise its ticked children.
 */
export function pathsToCopy(roots: readonly ClipScanNode[], checked: ReadonlySet<string>): string[] {
  const out: string[] = [];
  const visit = (n: ClipScanNode) => {
    const ls = leaves(n);
    const on = ls.filter((l) => checked.has(l.path)).length;
    if (on === 0) return;
    if (on === ls.length) out.push(n.path);
    else n.children.forEach(visit);
  };
  roots.forEach(visit);
  return out;
}

export interface PickTotals {
  files: number;
  bytes: number;
  tokens: number;
  /** Ticked folders whose content is still being read: their tokens are not counted yet. */
  unmeasured: number;
  /** The largest ticked file (a folder not read yet counts whole: its largest file is no bigger). */
  largest: number;
}

export function totals(roots: readonly ClipScanNode[], checked: ReadonlySet<string>): PickTotals {
  const t: PickTotals = { files: 0, bytes: 0, tokens: 0, unmeasured: 0, largest: 0 };
  for (const l of roots.flatMap(leaves)) {
    if (!checked.has(l.path)) continue;
    t.files += l.files;
    t.bytes += l.size ?? 0;
    t.tokens += l.tokens ?? 0;
    if (l.collapsed) t.unmeasured++;
    t.largest = Math.max(t.largest, l.size ?? 0);
  }
  return t;
}

/** `roots` with the node at `path` replaced by `next` (a collapsed folder scanned on its own). */
export function graft(roots: readonly ClipScanNode[], path: string, next: ClipScanNode): ClipScanNode[] {
  const swap = (n: ClipScanNode): ClipScanNode => {
    if (n.path === path) return { ...next, excluded: n.excluded };
    if (!n.dir || n.collapsed) return n;
    const children = n.children.map(swap);
    if (children.every((c, i) => c === n.children[i])) return n;
    const sum = (k: "size" | "files" | "tokens") => children.reduce((s, c) => s + (c[k] ?? 0), 0);
    return { ...n, children, size: sum("size"), files: sum("files"), tokens: sum("tokens") };
  };
  return roots.map(swap);
}
