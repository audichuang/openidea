import type { ClipScanNode } from "@/bindings";

/** What a tick acts on: files, and folders listed without their children (caches, ignored folders). */
export const leaves = (n: ClipScanNode): ClipScanNode[] => (n.dir && !n.collapsed ? n.children.flatMap(leaves) : [n]);

/**
 * Leaves outside every cache and ignored entry: what the picker ticks when it opens and what bulk ticks take.
 * A cache folder the user opened keeps its mark only on itself (its rescanned children carry none).
 */
export const includedLeaves = (nodes: readonly ClipScanNode[]): ClipScanNode[] =>
  nodes.flatMap((n) => (n.excluded ? [] : n.dir && !n.collapsed ? includedLeaves(n.children) : [n]));

/** Ticked when the picker opens, and by Reset: everything but caches and ignored paths. */
export const defaultChecked = (roots: readonly ClipScanNode[]): Set<string> =>
  new Set(includedLeaves(roots).map((l) => l.path));

/**
 * The paths handed to the copy: a folder whose every leaf is ticked goes as the folder itself (the same
 * payload as copying that folder without the picker), otherwise its ticked children.
 */
export function pathsToCopy(roots: readonly ClipScanNode[], checked: ReadonlySet<string>): string[] {
  const out: string[] = [];
  const visit = (n: ClipScanNode): boolean => {
    if (!n.dir || n.collapsed) {
      if (!checked.has(n.path)) return false;
      out.push(n.path);
      return true;
    }
    // Collapse a complete subtree in place, without allocating every ancestor's leaf list.
    const start = out.length;
    let all = true;
    for (const child of n.children) {
      if (!visit(child)) all = false;
    }
    if (all && out.length > start) {
      out.length = start;
      out.push(n.path);
    }
    return all;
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
  /** The largest ticked file; meaningful only when `unmeasured` is 0. */
  largest: number;
}

export function totals(roots: readonly ClipScanNode[], checked: ReadonlySet<string>): PickTotals {
  const t: PickTotals = { files: 0, bytes: 0, tokens: 0, unmeasured: 0, largest: 0 };
  const visit = (l: ClipScanNode) => {
    if (l.dir && !l.collapsed) return l.children.forEach(visit);
    if (!checked.has(l.path)) return;
    t.files += l.files;
    t.bytes += l.size ?? 0;
    t.tokens += l.tokens ?? 0;
    if (l.collapsed) t.unmeasured++;
    t.largest = Math.max(t.largest, l.size ?? 0);
  };
  roots.forEach(visit);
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

/** A folder's or leaf's file count and size, in all and in what is ticked. */
export interface NodeTally {
  files: number;
  bytes: number;
  onFiles: number;
  onBytes: number;
}

/** Tallies of every node by path, in one walk, so each row reads its own without walking its subtree. */
export function tallies(roots: readonly ClipScanNode[], checked: ReadonlySet<string>): Map<string, NodeTally> {
  const out = new Map<string, NodeTally>();
  const visit = (n: ClipScanNode): NodeTally => {
    let t: NodeTally;
    if (n.dir && !n.collapsed) {
      t = { files: 0, bytes: 0, onFiles: 0, onBytes: 0 };
      for (const c of n.children) {
        const s = visit(c);
        t.files += s.files;
        t.bytes += s.bytes;
        t.onFiles += s.onFiles;
        t.onBytes += s.onBytes;
      }
    } else {
      const on = checked.has(n.path);
      const bytes = n.size ?? 0;
      t = { files: n.files, bytes, onFiles: on ? n.files : 0, onBytes: on ? bytes : 0 };
    }
    out.set(n.path, t);
    return t;
  };
  roots.forEach(visit);
  return out;
}

const slashed = (p: string) => p.replace(/\\/g, "/");

/** The path below the folder holding the root, as the filter and the largest lists show it. */
export function relativePath(root: ClipScanNode, path: string): string {
  const base = slashed(root.path);
  return slashed(path).slice(base.lastIndexOf("/") + 1);
}

/**
 * A filter query: words that must all appear in the relative path (case-insensitive); a word with `*` or
 * `?` is a glob matched against the end of the path (`*.ts`), and `!word` excludes.
 */
export function pathMatcher(query: string): ((relative: string) => boolean) | null {
  const words = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return null;
  const tests = words.flatMap((w) => {
    const not = w.startsWith("!");
    const term = not ? w.slice(1) : w;
    if (!term) return [];
    let hit: (p: string) => boolean;
    if (/[*?]/.test(term)) {
      const glob = term
        .replace(/[.+^${}()|[\]\\]/g, "\\$&")
        .replace(/\*/g, "[^/]*")
        .replace(/\?/g, "[^/]");
      const re = new RegExp(`(^|/)${glob}$`);
      hit = (p) => re.test(p);
    } else hit = (p) => p.includes(term);
    return [not ? (p: string) => !hit(p) : hit];
  });
  if (!tests.length) return null;
  return (relative) => {
    const p = relative.toLowerCase();
    return tests.every((t) => t(p));
  };
}

/** `roots` cut down to the leaves whose relative path matches, and the folders holding them. */
export function filterRoots(roots: readonly ClipScanNode[], query: string, minBytes = 0): readonly ClipScanNode[] {
  const match = pathMatcher(query);
  if (!match && !minBytes) return roots;
  const out: ClipScanNode[] = [];
  for (const root of roots) {
    const keep = (n: ClipScanNode): ClipScanNode | null => {
      if (!n.dir || n.collapsed) {
        if (minBytes && (n.dir || (n.size ?? 0) < minBytes)) return null;
        return !match || match(relativePath(root, n.path)) ? n : null;
      }
      const children = n.children.flatMap((c) => keep(c) ?? []);
      return children.length ? { ...n, children } : null;
    };
    const kept = keep(root);
    if (kept) out.push(kept);
  }
  return out;
}

/** Folders that can open in a (filtered) tree: a filter shows every match without clicking down to it. */
export function openFolders(roots: readonly ClipScanNode[]): string[] {
  const out: string[] = [];
  const visit = (n: ClipScanNode) => {
    if (!n.dir || n.collapsed) return;
    out.push(n.path);
    n.children.forEach(visit);
  };
  roots.forEach(visit);
  return out;
}

/** `roots` with every folder's children ordered by size, largest first. */
export function sortBySize(roots: readonly ClipScanNode[]): ClipScanNode[] {
  const sort = (n: ClipScanNode): ClipScanNode =>
    n.dir && !n.collapsed ? { ...n, children: n.children.map(sort).sort((a, b) => (b.size ?? 0) - (a.size ?? 0)) } : n;
  return roots.map(sort).sort((a, b) => (b.size ?? 0) - (a.size ?? 0));
}

export interface Ranked {
  node: ClipScanNode;
  root: ClipScanNode;
}

/**
 * The largest files, or the largest folders below the roots (caches and ignored folders included, nested
 * folders each counted), largest first. Files inside folders not read yet are not listed.
 */
export function largest(roots: readonly ClipScanNode[], kind: "files" | "folders", limit: number): Ranked[] {
  const out: Ranked[] = [];
  for (const root of roots) {
    const visit = (n: ClipScanNode) => {
      if (kind === "files" ? !n.dir : n.dir && n !== root) out.push({ node: n, root });
      if (n.dir && !n.collapsed) n.children.forEach(visit);
    };
    visit(root);
  }
  return out.sort((a, b) => (b.node.size ?? 0) - (a.node.size ?? 0)).slice(0, limit);
}
