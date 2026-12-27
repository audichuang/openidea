/**
 * The PR view: what a pull request from one branch into another would contain, computed locally
 * with the forge's three-dot semantics (merge base ↔ head), whatever the remote is hosted on.
 */
import {
  memo,
  Suspense,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type ReactNode,
} from "react";
import clsx from "clsx";
import type { Branch, ChangedFile, Commit } from "@/bindings";
import { formatDay } from "@/platform/dateFormat";
import { executeAction } from "@/platform/actions";
import { tx } from "@/platform/i18n";
import { call, commands } from "@/platform/ipc";
import {
  Button,
  EmptyState,
  Icon,
  IconButton,
  SplitGroup,
  SplitHandle,
  SplitPanel,
  Spinner,
  T,
  Tree,
  fileIconName,
  showContextMenu,
} from "@/ui";
import { buildFileTree, dirKeys, type FileTreeNode } from "@/features/vcs/fileTree";
import { baseName, fileCount, KIND_COLOR } from "@/features/vcs/model";
import { useContributions } from "@/workbench/contributions";
import { gitGraphBridge } from "@/workbench/gitGraphBridge";
import { usePaneList } from "./panels";
import { PickerPopup, type PickerItem } from "./PickerPopup";
import {
  branchRef,
  rememberPrBase,
  rememberPrDefaults,
  setPrChoice,
  shortRef,
  useGraphView,
  usePrChoice,
  type PrChoice,
} from "./viewState";
import styles from "./GitGraph.module.css";

export interface Refs {
  branches: Branch[];
  tags: string[];
  /** Both lists loaded: a ref they lack does not exist. */
  complete: boolean;
}

export function hasRef(refs: Refs, ref: string): boolean {
  if (ref.startsWith("refs/tags/")) return refs.tags.includes(shortRef(ref));
  return refs.branches.some((b) => branchRef(b.name, b.remote) === ref);
}

/** Branches and tags of `repo`, refreshed with the vcs state. */
function useRefs(repo: string, version: number): Refs | null {
  const [value, setValue] = useState<{ repo: string; refs: Refs } | null>(null);
  useEffect(() => {
    let live = true;
    void Promise.all([
      call(commands.vcsBranches(repo)).catch(() => null),
      call(commands.vcsTags(repo)).catch(() => null),
    ]).then(
      ([branches, tags]) =>
        live &&
        setValue({ repo, refs: { branches: branches ?? [], tags: tags ?? [], complete: !!branches && !!tags } }),
    );
    return () => {
      live = false;
    };
  }, [repo, version]);
  return value?.repo === repo ? value.refs : null;
}

const BASE_CANDIDATES = ["main", "master", "develop"];
/**
 * Base and head while nothing is remembered for the repository: head is the current branch
 * (`HEAD` when detached); base is the first of main / master / develop other than head that
 * exists as a local branch, else as `origin/<name>`, else none (the user picks one). The branch
 * list does not tell which branch the remote's HEAD points at, so that is not consulted.
 */
export function defaultPrRefs(
  branches: readonly Branch[],
  current: string | null,
): { base: string | null; head: string } {
  const has = (name: string, remote: boolean) => branches.some((b) => b.name === name && b.remote === remote);
  const local = BASE_CANDIDATES.find((n) => n !== current && has(n, false));
  const remote = BASE_CANDIDATES.map((n) => `origin/${n}`).find((n) => has(n, true));
  return {
    base: local ? branchRef(local, false) : remote ? branchRef(remote, true) : null,
    head: current ? branchRef(current, false) : "HEAD",
  };
}

/** Commits fetched per page for the PR Commits list. */
const PR_COMMIT_PAGE = 300;
/** Prefetch neighbouring pages when the visible range comes this close to a page boundary. */
const PR_PREFETCH_MARGIN = 40;
const EMPTY_PAGES: ReadonlyMap<number, Commit[]> = new Map();
const EMPTY_PAGE_NUMBERS: readonly number[] = [];

/** `ref` in a repository, or its `origin` branch when the local one was never checked out there. */
export function refIn(refs: Refs | null, ref: string): string | null {
  if (ref === "HEAD") return ref;
  if (!refs) return null;
  if (hasRef(refs, ref)) return ref;
  const remote = ref.replace(/^refs\/heads\//, "refs/remotes/origin/");
  return hasRef(refs, remote) ? remote : null;
}

export type PrData =
  | { status: "loading" }
  | { status: "same" }
  | { status: "unrelated" }
  | { status: "error"; error: string }
  | {
      status: "ready";
      /** Changes only when a refresh observes a real change, invalidating cached extra pages. */
      snapshot: number;
      mergeBase: string;
      files: ChangedFile[];
      /** First page of `base..head` (`<= PR_COMMIT_PAGE`); `commits[0]` is also head for ClipCode. */
      commits: Commit[];
      ahead: number;
      behind: number;
    };

// One object each: the view of several repositories reports a result up whenever it changes.
const SAME: PrData = { status: "same" };
const LOADING: PrData = { status: "loading" };

const rangePage = (repo: string, from: string, to: string, skip: number, limit: number) =>
  call(
    commands.vcsLog(repo, {
      branch: null,
      path: null,
      author: null,
      text: null,
      range: `${from}..${to}`,
      skip,
      limit,
    }),
  );

function sameFiles(a: readonly ChangedFile[], b: readonly ChangedFile[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    const x = a[i]!;
    const y = b[i]!;
    if (x.path !== y.path || x.kind !== y.kind || x.oldPath !== y.oldPath || (x.link ?? null) !== (y.link ?? null))
      return false;
  }
  return true;
}

function sameCommits(a: readonly Commit[], b: readonly Commit[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    const x = a[i]!;
    const y = b[i]!;
    if (
      x.id !== y.id ||
      x.shortId !== y.shortId ||
      x.summary !== y.summary ||
      x.author !== y.author ||
      x.timeMs !== y.timeMs
    )
      return false;
  }
  return true;
}

type ReadyPrData = Extract<PrData, { status: "ready" }>;

function sameCommitRange(a: ReadyPrData, b: ReadyPrData): boolean {
  return a.mergeBase === b.mergeBase && a.ahead === b.ahead && sameCommits(a.commits, b.commits);
}

function samePrData(a: PrData, b: PrData): boolean {
  if (a.status !== b.status) return false;
  if (a.status === "error" && b.status === "error") return a.error === b.error;
  if (a.status !== "ready" || b.status !== "ready") return true;
  return a.behind === b.behind && sameCommitRange(a, b) && sameFiles(a.files, b.files);
}

/**
 * The previous result when a reload computed the same one: every vcs refresh reloads, and new
 * objects would rebuild the embedded diff each time (#362). When only `behind` or `files` changed
 * while `mergeBase`, `ahead` and the first page of commits match, keep the previous `snapshot`
 * (and unchanged slices) so cached commit pages and selection stay intact.
 */
function keepIfSame(
  prev: { key: string; data: PrData } | null,
  key: string,
  data: PrData,
): { key: string; data: PrData } {
  if (prev?.key !== key) return { key, data };
  if (samePrData(prev.data, data)) return prev;
  if (prev.data.status === "ready" && data.status === "ready" && sameCommitRange(prev.data, data)) {
    return {
      key,
      data: {
        ...data,
        snapshot: prev.data.snapshot,
        commits: prev.data.commits,
        files: sameFiles(prev.data.files, data.files) ? prev.data.files : data.files,
      },
    };
  }
  return { key, data };
}

/** Files and commits of a pull request from `head` into `base`; the last result stays while a refresh loads. */
function usePrData(repo: string, base: string | null, head: string, version: number, reload: number): PrData | null {
  const key = `${repo}\0${base ?? ""}\0${head}`;
  const [value, setValue] = useState<{ key: string; data: PrData } | null>(null);
  const snapshots = useRef(0);
  useEffect(() => {
    if (!base || base === head) return;
    let live = true;
    void (async (): Promise<PrData> => {
      const mergeBase = await call(commands.vcsMergeBase(repo, base, head));
      if (!mergeBase) return { status: "unrelated" };
      const [files, counts, commits] = await Promise.all([
        call(commands.vcsDiffRevisions(repo, mergeBase, head)),
        // Fork-only command: a remote project's upstream server rejects it, so count the old way (limit 0 = all).
        call(commands.graphRevCounts(repo, base, head)).catch(async () => {
          const [aheadAll, behindAll] = await Promise.all([
            rangePage(repo, base, head, 0, 0),
            rangePage(repo, head, base, 0, 0),
          ]);
          return { ahead: aheadAll.length, behind: behindAll.length };
        }),
        rangePage(repo, base, head, 0, PR_COMMIT_PAGE),
      ]);
      return {
        status: "ready",
        snapshot: ++snapshots.current,
        mergeBase,
        files,
        commits,
        ahead: commits.length < PR_COMMIT_PAGE ? commits.length : Math.max(counts.ahead, commits.length),
        behind: counts.behind,
      };
    })().then(
      (data) => live && setValue((prev) => keepIfSame(prev, key, data)),
      (e: unknown) =>
        live &&
        setValue((prev) =>
          keepIfSame(prev, key, { status: "error", error: String(e instanceof Error ? e.message : e) }),
        ),
    );
    return () => {
      live = false;
    };
  }, [repo, base, head, key, version, reload]);
  if (!base) return null;
  if (base === head) return SAME;
  return value?.key === key ? value.data : LOADING;
}

/** Picker entries: HEAD, then local and remote branches, then tags. */
export function refItems(refs: Refs | null, checked: string | null): PickerItem[] {
  const item = (value: string, section: string, icon: Parameters<typeof Icon>[0]["name"]): PickerItem => ({
    value,
    label: shortRef(value),
    section,
    icon: <Icon name={icon} size={14} />,
    checked: value === checked,
  });
  const branches = refs?.branches ?? [];
  return [
    item("HEAD", "HEAD", "current-branch"),
    ...branches.filter((b) => !b.remote).map((b) => item(branchRef(b.name, false), tx("Local"), "branch")),
    ...branches
      .filter((b) => b.remote && !b.name.endsWith("/HEAD"))
      .map((b) => item(branchRef(b.name, true), tx("Remote"), "branch")),
    ...(refs?.tags ?? []).map((t) => item(`refs/tags/${t}`, tx("Tags"), "tag")),
  ];
}

/** What `repo`'s pull request compares and its result. */
export interface PrTarget {
  base: string | null;
  head: string;
  refs: Refs | null;
  data: PrData | null;
  tab: PrChoice["tab"];
  file: string | null;
}

/**
 * The remembered base and head of `repo`; a side never chosen, or whose branch is gone, gets the default.
 * A default is remembered once shown, so a checkout does not change what is compared. A base never picked here
 * is the one last picked in any repository when this one has it: moving on to the next repository keeps it.
 * `together`: listed with others, where a pick in one row leaves the filled-in base of the rest alone.
 */
export function usePrTarget(
  repo: string,
  current: string | null,
  version: number,
  reload: number,
  together = false,
): PrTarget {
  const choice = usePrChoice(repo);
  const refs = useRefs(repo, version);
  const defaults = useMemo(() => defaultPrRefs(refs?.branches ?? [], current), [refs, current]);
  const kept = (ref: string | null) =>
    ref && !(refs?.complete && ref.startsWith("refs/") && !hasRef(refs, ref)) ? ref : null;
  const head = kept(choice.head) ?? defaults.head;
  const lastBase = useGraphView((s) => s.prBase);
  const carried = lastBase ? refIn(refs, lastBase) : null;
  const remembered = kept(choice.base);
  let base: string | null;
  if (remembered && (!choice.baseDefault || together || !lastBase)) base = remembered;
  // Until the branches are known, not a base that is about to change.
  else base = refs ? (carried ?? remembered ?? defaults.base) : null;
  const { tab, file } = choice;
  useEffect(() => {
    // No current branch: detached, or its repository's state has not loaded.
    if (refs?.complete && current && base) rememberPrDefaults(repo, base, head);
  }, [repo, refs, current, base, head]);
  const data = usePrData(repo, base, head, version, reload);
  return useMemo(() => ({ base, head, refs, data, tab, file }), [base, head, refs, data, tab, file]);
}

/** A dropdown showing the ref of one side. */
export function RefButton(p: {
  side: "base" | "head";
  /** null: none chosen. */
  value: string | null;
  /** Without a border: secondary to another pair of these. */
  quiet?: boolean;
  /** The repository, where several are listed. */
  repo?: string;
  onOpen: (anchor: HTMLElement) => void;
}) {
  const name = p.side === "base" ? tx("Base Branch") : tx("Head Branch");
  const label = p.value ? shortRef(p.value) : tx("Choose…");
  return (
    <button
      type="button"
      className={clsx(styles.dropdown, !p.quiet && styles.prRef)}
      onClick={(e) => p.onOpen(e.currentTarget)}
      aria-label={p.repo ? `${p.repo}: ${name}` : name}
      aria-haspopup="dialog"
      title={label}
    >
      <Icon name={p.value?.startsWith("refs/tags/") ? "tag" : "branch"} size={14} />
      <span>{label}</span>
      <Icon name="chevron-down" size={12} />
    </button>
  );
}

/** From … into …, swap, and the two copies: the changed files, or the commit messages and the diff as text. */
export function PrHeader(p: {
  head: ReactNode;
  base: ReactNode;
  /** What the copies take, where that is more than one repository. */
  scope?: ReactNode;
  onSwap: (() => void) | null;
  onCopyFiles: (() => void) | null;
  onCopyLog: (() => void) | null;
}) {
  return (
    <div className={styles.prHeader}>
      {/* Left to right: the branch the pull request comes from, then the one it goes into. */}
      <span className={styles.prSide}>
        <T>From</T>
      </span>
      {p.head}
      <IconButton icon="arrow-right" title="Swap Base and Head" disabled={!p.onSwap} onClick={() => p.onSwap?.()} />
      <span className={styles.prSide}>
        <T>into</T>
      </span>
      {p.base}
      <span className={styles.prCopies}>
        {p.scope ? <span className={styles.prScope}>{p.scope}</span> : null}
        <Button
          size="small"
          icon="copy"
          title="ClipCode: Copy Changed Files"
          disabled={!p.onCopyFiles}
          onClick={() => p.onCopyFiles?.()}
        >
          Copy Changed Files
        </Button>
        <Button
          size="small"
          variant="primary"
          icon="diff"
          title="Copy every commit message and the whole diff as text"
          disabled={!p.onCopyLog}
          onClick={() => p.onCopyLog?.()}
        >
          Copy Log and Diff
        </Button>
      </span>
    </div>
  );
}

export function PrView(p: {
  repo: string;
  /** The repository's current branch; null when detached. */
  current: string | null;
  shallow?: boolean;
  version: number;
  /** Bumped by the toolbar's Refresh. */
  reload: number;
}) {
  const { repo, current } = p;
  const target = usePrTarget(repo, current, p.version, p.reload);
  const { base, head, refs, data } = target;
  const [picker, setPicker] = useState<{ side: "base" | "head"; anchor: HTMLElement } | null>(null);
  const bridge = gitGraphBridge();
  const ready = data?.status === "ready" ? data : null;

  const tip = ready?.commits[0]?.id;

  return (
    <div className={styles.pr}>
      <PrHeader
        head={<RefButton side="head" value={head} onOpen={(anchor) => setPicker({ side: "head", anchor })} />}
        base={<RefButton side="base" value={base} onOpen={(anchor) => setPicker({ side: "base", anchor })} />}
        onSwap={base ? () => setPrChoice(repo, { base: head, head: base, file: null }) : null}
        onCopyFiles={ready?.files.length && tip ? () => void bridge?.copyRange(repo, ready.mergeBase, tip) : null}
        onCopyLog={base && tip ? () => void bridge?.copyRangesLog([{ repo, base, tip, head }]) : null}
      />
      {picker ? (
        <PickerPopup
          anchor={picker.anchor}
          items={refItems(refs, picker.side === "base" ? base : head)}
          onPick={(value) => {
            setPrChoice(repo, { [picker.side]: value, file: null });
            if (picker.side === "base") rememberPrBase(value);
          }}
          onClose={() => setPicker(null)}
          label="Branches and Tags"
          placeholder="Search branches and tags"
          emptyLabel="No matching branches or tags"
        />
      ) : null}
      <PrBody repo={repo} target={target} shallow={p.shallow} onTab={(tab) => setPrChoice(repo, { tab })} />
    </div>
  );
}

/** The summary, tabs and content of one repository's pull request. */
export function PrBody(p: {
  repo: string;
  target: PrTarget;
  shallow?: boolean;
  /** false where the counts already show elsewhere. */
  summary?: boolean;
  onTab: (tab: PrChoice["tab"]) => void;
}) {
  const { repo, target } = p;
  const { base, head, data, tab: shown } = target;
  if ((!base || !data) && target.refs)
    return <EmptyState title="Choose a base branch to compare" className={styles.empty} />;
  if (!base || !data || data.status === "loading")
    return <EmptyState title={<Spinner size={16} />} className={styles.empty} />;
  if (data.status === "same") return <EmptyState title="Base and head are the same" className={styles.empty} />;
  if (data.status === "unrelated" && p.shallow)
    return (
      <EmptyState
        title="This repository is a shallow clone."
        className={styles.empty}
        actions={<Button onClick={() => void executeAction("vcs.unshallow", { repo })}>Fetch Full History</Button>}
      >
        {tx`No common commit of ${shortRef(base)} and ${shortRef(head)} was found, but the history here is incomplete. Fetch the full history and try again.`}
      </EmptyState>
    );
  if (data.status === "unrelated")
    return (
      <EmptyState title="No common history" className={styles.empty}>
        {tx`${shortRef(base)} and ${shortRef(head)} have no common commit to compare from.`}
      </EmptyState>
    );
  if (data.status === "error")
    return (
      <div className={styles.error} role="alert">
        {data.error}
      </div>
    );
  const ahead = data.ahead;
  const behind = data.behind;
  return (
    <>
      {p.summary === false ? null : (
        <div className={styles.prSummary} role="status">
          {tx`Commits: ${ahead} ahead, ${behind} behind ${shortRef(base)}`}
        </div>
      )}
      <div className={styles.paneTabs} role="tablist" aria-label={tx("Pull Request")}>
        {(["files", "commits"] as const).map((tab) => (
          <button
            key={tab}
            type="button"
            role="tab"
            aria-selected={shown === tab}
            className={clsx(styles.paneTab, shown === tab && styles.paneTabActive)}
            onClick={() => p.onTab(tab)}
          >
            {tab === "files" ? <T>Files</T> : <T>Commits</T>}
            <span className={styles.prCount}>{tab === "files" ? data.files.length : ahead}</span>
          </button>
        ))}
      </div>
      <div className={styles.prBody}>
        {shown === "files" ? (
          <PrFiles
            repo={repo}
            base={base}
            head={head}
            mergeBase={data.mergeBase}
            files={data.files}
            file={target.file}
          />
        ) : (
          <PrCommits
            repo={repo}
            base={base}
            head={head}
            total={ahead}
            firstPage={data.commits}
            snapshot={data.snapshot}
            resetKey={`${repo}\0${base}\0${head}`}
          />
        )}
      </div>
    </>
  );
}

type FileNode = FileTreeNode<ChangedFile>;

/** The files of a tree in display order (the F7 chain and the default selection follow it). */
function treeFiles(nodes: readonly FileNode[], out: ChangedFile[] = []): ChangedFile[] {
  for (const n of nodes) {
    if (n.file) out.push(n.file);
    else treeFiles(n.children, out);
  }
  return out;
}

const NO_KEYS: ReadonlySet<string> = new Set();

function PrFiles(p: {
  repo: string;
  base: string;
  head: string;
  mergeBase: string;
  files: ChangedFile[];
  file: string | null;
}) {
  const { repo, base, head, mergeBase, files } = p;
  const bridge = gitGraphBridge();
  const diffViewer = useContributions((s) => s.editorKinds.get("diff"));
  // Grouped by directory like the GitHub pull request's Changes tree; everything starts expanded.
  const roots = useMemo(() => buildFileTree(files, (f) => f.path), [files]);
  const ordered = useMemo(() => treeFiles(roots), [roots]);
  const allDirs = useMemo(() => dirKeys(roots), [roots]);
  const [collapsed, setCollapsed] = useState<ReadonlySet<string>>(NO_KEYS);
  const expanded = useMemo(() => new Set(allDirs.filter((k) => !collapsed.has(k))), [allDirs, collapsed]);
  const index = Math.max(
    0,
    ordered.findIndex((f) => f.path === p.file),
  );
  const selected = ordered[index] ?? null;
  const from = useMemo(() => ({ rev: mergeBase, label: tx`merge-base (${shortRef(base)})` }), [mergeBase, base]);
  const to = useMemo(() => ({ rev: head, label: shortRef(head) }), [head]);
  // F7 / Shift+F7 past the last / first difference moves along the tree here, not to a new tab.
  const [reveal, setReveal] = useState<{ path: string; at: "first" | "last" } | null>(null);
  // A directory row picked in the tree: it shows as selected while the diff keeps the last file.
  const [dirPick, setDirPick] = useState<string | null>(null);
  const input = useMemo(
    () =>
      selected && bridge
        ? bridge.revisionDiffInput(repo, from, to, selected, {
            files: ordered,
            reveal: reveal?.path === selected.path ? reveal.at : undefined,
            onNeighbour: (file, at) => {
              setDirPick(null);
              setReveal({ path: file.path, at });
              setPrChoice(repo, { file: file.path });
            },
          })
        : null,
    [bridge, repo, from, to, selected, ordered, reveal],
  );
  if (!files.length) return <EmptyState title="No changes" className={styles.empty} />;
  const open = (file: ChangedFile) => void bridge?.openRevisionDiff(repo, from, to, ordered, ordered.indexOf(file));
  return (
    <SplitGroup orientation="horizontal" id="git-graph-pr">
      <SplitPanel id="files" defaultSize="30%" minSize="15%">
        <Tree<FileNode>
          roots={roots}
          getKey={(n) => n.key}
          getLabel={(n) => n.name}
          getChildren={(n) => (n.file ? undefined : n.children)}
          isExpandable={(n) => !n.file}
          expanded={expanded}
          onExpandedChange={(next) => setCollapsed(new Set(allDirs.filter((k) => !next.has(k))))}
          selected={dirPick ? new Set([dirPick]) : selected ? new Set([`f:${selected.path}`]) : NO_KEYS}
          multiSelect={false}
          onSelectionChange={(_sel, lead) => {
            if (!lead) return;
            if (!lead.file) {
              setDirPick(lead.key);
              return;
            }
            // A pick in the tree shows the file from its top; only F7 / Shift+F7 select a difference.
            setDirPick(null);
            setReveal(null);
            setPrChoice(repo, { file: lead.file.path });
          }}
          onActivate={(n) => n.file && open(n.file)}
          // Rows as in the GitHub pull request's Changes tree (`github/details/ChangesTree.tsx`).
          renderNode={(n) =>
            n.file ? (
              <span
                className={styles.fileRow}
                title={n.file.oldPath ? `${n.file.oldPath} → ${n.file.path}` : n.file.path}
              >
                <Icon name={fileIconName(n.name)} size={16} className={styles.fileIcon} />
                <span className={styles.fileName} style={{ color: KIND_COLOR[n.file.kind] }}>
                  {n.name}
                </span>
                {n.file.oldPath && (
                  <span className={styles.fileDir}>{tx`renamed from ${baseName(n.file.oldPath)}`}</span>
                )}
              </span>
            ) : (
              <span className={styles.fileRow}>
                <Icon name="folder" size={16} className={styles.fileIcon} />
                <span className={styles.fileName}>{n.name}</span>
                <span className={styles.fileDir}>{fileCount(n.count)}</span>
              </span>
            )
          }
          speedSearch
          aria-label={tx("Changed Files")}
          className={styles.prFiles}
        />
      </SplitPanel>
      <SplitHandle />
      <SplitPanel id="diff" minSize="30%">
        <div className={styles.prDiff}>
          <div className={styles.treeBar}>
            <span className={styles.fileDir}>{selected?.path}</span>
            <span className={styles.spacer} />
            <IconButton icon="external-link" title="Open Diff" onClick={() => selected && open(selected)} />
          </div>
          {input && diffViewer ? (
            <Suspense fallback={<Spinner size={16} />}>
              {/* Keyed: reusing one viewer across files rebuilt its panes several times per switch (#226). */}
              <diffViewer.component key={input.key} input={input} />
            </Suspense>
          ) : null}
        </div>
      </SplitPanel>
    </SplitGroup>
  );
}

function PrCommits(p: {
  repo: string;
  base: string;
  head: string;
  total: number;
  firstPage: Commit[];
  snapshot: number;
  resetKey: string;
}) {
  if (!p.total) return <EmptyState title="No commits" className={styles.empty} />;
  return <PrCommitList {...p} />;
}

type ActiveCommit = { key: string; id: string } | { key: string; snapshot: number; pendingIndex: number } | null;

function PrCommitList({
  repo,
  base,
  head,
  total,
  firstPage,
  snapshot,
  resetKey,
}: {
  repo: string;
  base: string;
  head: string;
  total: number;
  firstPage: Commit[];
  snapshot: number;
  resetKey: string;
}) {
  const [extraPages, setExtraPages] = useState<{
    key: string;
    snapshot: number;
    pages: Map<number, Commit[]>;
  }>(() => ({ key: resetKey, snapshot, pages: new Map() }));
  const currentPages = extraPages.key === resetKey && extraPages.snapshot === snapshot ? extraPages.pages : EMPTY_PAGES;

  const commitAt = useCallback(
    (index: number): Commit | undefined => {
      if (index < 0 || index >= total) return undefined;
      if (index < firstPage.length) return firstPage[index];
      const page = Math.floor(index / PR_COMMIT_PAGE);
      return currentPages.get(page)?.[index - page * PR_COMMIT_PAGE];
    },
    [total, firstPage, currentPages],
  );

  const idToIndex = useMemo(() => {
    const map = new Map<string, number>();
    for (let i = 0; i < firstPage.length; i++) map.set(firstPage[i]!.id, i);
    for (const [page, list] of currentPages) {
      const offset = page * PR_COMMIT_PAGE;
      for (let i = 0; i < list.length; i++) map.set(list[i]!.id, offset + i);
    }
    return map;
  }, [firstPage, currentPages]);

  const [activeRow, setActiveRow] = useState<ActiveCommit>(null);
  let active = -1;
  if (activeRow?.key === resetKey) {
    if ("id" in activeRow) active = idToIndex.get(activeRow.id) ?? -1;
    else if (activeRow.snapshot === snapshot && activeRow.pendingIndex < total) active = activeRow.pendingIndex;
  }

  const reveal = useCallback(
    // The repository too: comparing several, the one highlighted may not be the graph's.
    (id: string) => useGraphView.setState({ mode: "graph", repo, selection: { repo, ids: [id] }, panel: "details" }),
    [repo],
  );
  const { scrollRef, rows, height, listProps, rowProps } = usePaneList({
    count: total,
    resetKey,
    version: resetKey,
    active,
    setActive: (index) => {
      const c = commitAt(index);
      setActiveRow(c ? { key: resetKey, id: c.id } : { key: resetKey, snapshot, pendingIndex: index });
    },
    open: (index) => {
      const c = commitAt(index);
      if (c) reveal(c.id);
    },
  });

  const firstRow = rows[0]?.index ?? -1;
  const lastRow = rows[rows.length - 1]?.index ?? -1;
  const neededPages = useMemo(() => {
    const loadedPrefix = Math.max(PR_COMMIT_PAGE, firstPage.length);
    if (total <= loadedPrefix) return EMPTY_PAGE_NUMBERS;
    const pages = new Set<number>();
    const needPage = (p: number) => {
      if (p * PR_COMMIT_PAGE >= firstPage.length && !currentPages.has(p)) pages.add(p);
    };
    if (firstRow >= 0 && lastRow >= firstRow) {
      const from = Math.max(loadedPrefix, firstRow - PR_PREFETCH_MARGIN);
      const to = Math.min(total - 1, lastRow + PR_PREFETCH_MARGIN);
      if (from <= to) {
        const pStart = Math.floor(from / PR_COMMIT_PAGE);
        const pEnd = Math.floor(to / PR_COMMIT_PAGE);
        for (let p = pStart; p <= pEnd; p++) needPage(p);
      }
    }
    if (active >= loadedPrefix && active < total) needPage(Math.floor(active / PR_COMMIT_PAGE));
    return pages.size ? [...pages] : EMPTY_PAGE_NUMBERS;
  }, [total, firstPage.length, firstRow, lastRow, active, currentPages]);

  // Later pages count from the head the first page saw: a branch name would move with new commits
  // and shift every offset until the next refresh (#452).
  const anchor = firstPage[0]?.id ?? head;
  const currentToken = useRef({ key: resetKey, snapshot, alive: true });
  const inFlight = useRef<{ key: string; snapshot: number; pages: Set<number> }>({
    key: resetKey,
    snapshot,
    pages: new Set(),
  });
  useEffect(() => {
    const token = { key: resetKey, snapshot, alive: true };
    currentToken.current = token;
    inFlight.current = { key: resetKey, snapshot, pages: new Set() };
    return () => {
      token.alive = false;
    };
  }, [resetKey, snapshot]);

  useEffect(() => {
    if (!neededPages.length) return;
    const token = currentToken.current;
    if (token.key !== resetKey || token.snapshot !== snapshot) return;
    const flight = inFlight.current;
    for (const page of neededPages) {
      if (flight.pages.has(page)) continue;
      flight.pages.add(page);
      void rangePage(repo, base, anchor, page * PR_COMMIT_PAGE, PR_COMMIT_PAGE).then(
        (list) => {
          flight.pages.delete(page);
          if (!token.alive) return;
          setExtraPages((prev) => {
            const basePages =
              prev.key === resetKey && prev.snapshot === snapshot ? prev.pages : new Map<number, Commit[]>();
            if (basePages.has(page)) return prev;
            const next = new Map(basePages);
            next.set(page, list);
            return { key: resetKey, snapshot, pages: next };
          });
          setActiveRow((cur) => {
            if (!cur || !("pendingIndex" in cur) || cur.key !== resetKey || cur.snapshot !== snapshot) return cur;
            const offset = cur.pendingIndex - page * PR_COMMIT_PAGE;
            const landed = offset >= 0 && offset < list.length ? list[offset] : undefined;
            return landed ? { key: resetKey, id: landed.id } : cur;
          });
        },
        () => {
          flight.pages.delete(page);
        },
      );
    }
  }, [repo, base, anchor, resetKey, snapshot, neededPages]);

  const onMenu = useCallback(
    async (e: ReactMouseEvent, c: Commit) => {
      e.preventDefault();
      const at = { x: e.clientX, y: e.clientY };
      setActiveRow({ key: resetKey, id: c.id });
      const commit = { ...c, repo };
      const items = await gitGraphBridge()?.commitMenu(commit, [commit]);
      if (items?.length) showContextMenu(at, items);
    },
    [repo, resetKey],
  );

  const title = tx("Show in Graph");
  // Rows used to be buttons, which Space activates; keep that by routing Space through the Enter path.
  const onKeyDown = (e: ReactKeyboardEvent) => {
    if (e.key !== " ") return listProps.onKeyDown(e);
    e.preventDefault();
    if (e.repeat) return;
    listProps.onKeyDown({ ...e, key: "Enter" } as ReactKeyboardEvent);
  };
  return (
    <div ref={scrollRef} className={styles.prCommits} aria-label={tx("Commits")} {...listProps} onKeyDown={onKeyDown}>
      <div role="presentation" className={styles.virtualRows} style={{ height }}>
        {rows.map((v) => {
          const c = commitAt(v.index);
          const rp = rowProps(v.index);
          if (!c) {
            return (
              <div
                key={`loading-${v.index}`}
                id={rp.id}
                role="option"
                aria-selected={v.index === active}
                aria-setsize={rp["aria-setsize"]}
                aria-posinset={rp["aria-posinset"]}
                aria-busy="true"
                className={clsx(styles.prCommit, styles.virtualRow, v.index === active && styles.selected)}
                style={{ transform: `translateY(${v.start}px)` }}
              />
            );
          }
          return (
            <PrCommitRow
              key={c.id}
              commit={c}
              id={rp.id}
              posInSet={rp["aria-posinset"]}
              setSize={rp["aria-setsize"]}
              start={v.start}
              selected={v.index === active}
              title={title}
              onReveal={reveal}
              onMenu={onMenu}
            />
          );
        })}
      </div>
    </div>
  );
}

const PrCommitRow = memo(function PrCommitRow({
  commit: c,
  id,
  posInSet,
  setSize,
  start,
  selected,
  title,
  onReveal,
  onMenu,
}: {
  commit: Commit;
  id: string;
  posInSet: number;
  setSize: number;
  start: number;
  selected: boolean;
  title: string;
  onReveal: (id: string) => void;
  onMenu: (e: ReactMouseEvent, commit: Commit) => Promise<void>;
}) {
  return (
    <div
      id={id}
      role="option"
      aria-selected={selected}
      aria-setsize={setSize}
      aria-posinset={posInSet}
      className={clsx(styles.prCommit, styles.virtualRow, selected && styles.selected)}
      style={{ transform: `translateY(${start}px)` }}
      title={title}
      onClick={() => onReveal(c.id)}
      onContextMenu={(e) => void onMenu(e, c)}
    >
      <span className={styles.subject}>{c.summary}</span>
      <span className={styles.prCommitMeta}>{c.author}</span>
      <span className={styles.prCommitMeta}>{c.timeMs ? formatDay(new Date(c.timeMs)) : ""}</span>
      <span className={clsx(styles.prCommitMeta, styles.mono)}>{c.shortId}</span>
    </div>
  );
});
