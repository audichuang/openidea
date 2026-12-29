/** What the Git Graph tab shows, kept while the tab is hidden (switching tabs unmounts it). */
import { useMemo } from "react";
import { create } from "zustand";

export interface GraphViewState {
  /** Chosen repository; null: the vcs feature's selected one. */
  repo: string | null;
  /** Branches shown, per repository root (another repository has other branches); absent: every branch. */
  branchFilter: Record<string, string[]>;
  showRemotes: boolean;
  /**
   * Selected commit ids and the repository they belong to. A Shift range runs from `anchor` to `lead`;
   * absent (selected outside the list): the last of `ids`.
   */
  selection: { repo: string | null; ids: string[]; anchor?: string; lead?: string };
  query: string;
  matchIndex: number;
  /** The bottom pane's tab. */
  panel: GraphPanel;
  /** Revision the File Tree tab lists, per repository root; absent or null: the selected commit. */
  treeRev: Record<string, string | null>;
  /** The commit graph or the pull request preview below the toolbar. */
  mode: GraphMode;
  /** The PR view's choices per repository root, so another repository's refs never leak in. */
  pr: Record<string, PrChoice>;
  /** Project root → the repositories the PR view compares together; fewer than two: only the toolbar's. */
  prRepos: Record<string, string[]>;
  /** The branch last picked to go into, in any repository: one where none was picked goes into it too if it has it. */
  prBase: string | null;
}

export type GraphMode = "graph" | "pr";

export interface PrChoice {
  /** Full ref (`refs/heads/…`, `refs/remotes/…`, `refs/tags/…`) or `HEAD` the pull request goes into; null: the default base. */
  base: string | null;
  /** `base` was filled in, not picked: another repository's pick replaces it. */
  baseDefault?: boolean;
  /** Full ref or `HEAD` the pull request comes from; null: the current branch. */
  head: string | null;
  tab: "files" | "commits";
  /** Selected changed file (repository-relative); null: the first one. */
  file: string | null;
}

export type GraphPanel = "details" | "tree" | "reflog" | "stats";

const PR_BASE_KEY = "openidea.gitGraph.prBase.v1";

export const initialGraphView = (): GraphViewState => ({
  repo: null,
  branchFilter: {},
  showRemotes: true,
  selection: { repo: null, ids: [] },
  query: "",
  matchIndex: 0,
  panel: "details",
  treeRev: {},
  mode: "graph",
  pr: {},
  prRepos: {},
  prBase: storedPrBase(),
});

export const useGraphView = create<GraphViewState>(initialGraphView);

/** The folder name a repository is shown by. */
export const repoName = (root: string) =>
  root
    .replace(/[\\/]+$/, "")
    .split(/[\\/]/)
    .pop() ?? root;

const NO_BRANCH_FILTER: string[] = [];

/** `repo`'s branch filter; the same array while it is unset. */
export const branchFilterOf = (s: Pick<GraphViewState, "branchFilter">, repo: string | null): string[] =>
  (repo && s.branchFilter[repo]) || NO_BRANCH_FILTER;

/** The full ref of a branch: a short name is ambiguous when a tag shares it, and git then picks the tag (#1011). */
export const branchRef = (name: string, remote: boolean) => `refs/${remote ? "remotes" : "heads"}/${name}`;

/** The name a ref is shown by: its branch or tag name. */
export const shortRef = (ref: string) => ref.replace(/^refs\/(heads|remotes|tags)\//, "");

const NO_PR_CHOICE: PrChoice = { base: null, head: null, tab: "files", file: null };

// localStorage, one key per repository: every project window has its own store, and a shared key would let one
// window overwrite another's repositories.
const prKey = (repo: string) => `openidea.gitGraph.pr.v1:${repo}`;
const prReposKey = (project: string) => `openidea.gitGraph.prRepos.v1:${project}`;

function readStored(key: string): unknown {
  try {
    return JSON.parse(localStorage.getItem(key) ?? "null");
  } catch {
    return null;
  }
}

function store(key: string, value: unknown) {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {
    // Storage unavailable: the choice lasts for the session only.
  }
}

/** The choices remembered for `repo` from an earlier window or run. */
function storedPrChoice(repo: string): PrChoice {
  const v = readStored(prKey(repo)) as Partial<Record<keyof PrChoice, unknown>> | null;
  if (!v || typeof v !== "object") return NO_PR_CHOICE;
  const ref = (x: unknown) => (typeof x === "string" && x ? x : null);
  return {
    base: ref(v.base),
    baseDefault: v.baseDefault === true,
    head: ref(v.head),
    tab: v.tab === "commits" ? "commits" : "files",
    file: null,
  };
}

function storedPrBase(): string | null {
  const v = readStored(PR_BASE_KEY);
  return typeof v === "string" && v ? v : null;
}

/** Remembers a branch picked to go into for the repositories where none was; `HEAD` and tags belong to one repository. */
export function rememberPrBase(ref: string) {
  if (!/^refs\/(heads|remotes)\//.test(ref)) return;
  useGraphView.setState({ prBase: ref });
  store(PR_BASE_KEY, ref);
}

export function usePrChoice(repo: string): PrChoice {
  const stored = useMemo(() => storedPrChoice(repo), [repo]);
  return useGraphView((s) => s.pr[repo]) ?? stored;
}

/** Updates `repo`'s PR view choices and remembers them. */
export function setPrChoice(repo: string, patch: Partial<PrChoice>) {
  const now = useGraphView.getState().pr[repo] ?? storedPrChoice(repo);
  const next = { ...now, ...(patch.base ? { baseDefault: undefined } : {}), ...patch };
  useGraphView.setState((s) => ({ pr: { ...s.pr, [repo]: next } }));
  store(prKey(repo), { base: next.base, baseDefault: next.baseDefault, head: next.head, tab: next.tab });
}

/** Remembers `base` and `head` for a side nothing was chosen for, as of now: a pick just made stays. */
export function rememberPrDefaults(repo: string, base: string, head: string) {
  // On the base branch itself there is nothing to compare: the next checkout still sets the head.
  if (base === head) return;
  const now = useGraphView.getState().pr[repo] ?? storedPrChoice(repo);
  const fill = !now.base || !!now.baseDefault;
  if ((fill && now.base !== base) || !now.head)
    setPrChoice(repo, { ...(fill ? { base, baseDefault: true } : {}), head: now.head ?? head });
}

function storedPrRepos(project: string): string[] {
  const v = readStored(prReposKey(project));
  return Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : [];
}

/** The repositories the PR view of `project` compares together, among `roots` and in their order. */
export function usePrRepos(project: string | null, roots: readonly string[]): string[] {
  const stored = useMemo(() => (project ? storedPrRepos(project) : []), [project]);
  const chosen = useGraphView((s) => (project ? s.prRepos[project] : undefined)) ?? stored;
  return useMemo(() => {
    const shown = roots.filter((r) => chosen.includes(r));
    return shown.length > 1 ? shown : [];
  }, [roots, chosen]);
}

export function setPrRepos(project: string, repos: string[]) {
  useGraphView.setState((s) => ({ prRepos: { ...s.prRepos, [project]: repos } }));
  store(prReposKey(project), repos);
}

/** Shows `repo` in the PR view, joining the repositories compared together if there are any. */
export function showInPr(repo: string, project: string | undefined) {
  const together = project ? (useGraphView.getState().prRepos[project] ?? storedPrRepos(project)) : [];
  if (project && together.length > 1 && !together.includes(repo)) setPrRepos(project, [...together, repo]);
  useGraphView.setState(together.length > 1 ? { mode: "pr", repo } : { mode: "pr" });
}
