/**
 * Fork-owned: provides the Git Graph view's bridge (`workbench/gitGraphBridge.ts`) from the
 * vcs feature's own menus, diff editor, lane layout and state. This file and
 * `gitGraphPresent.ts` (the paged presentation, porting upstream `hideLongEdges`) are the only places
 * the graph depends on vcs internals; `__tests__/gitGraphBridge.test.ts` and
 * `__tests__/gitGraphPresent.test.ts` pin what they rely on.
 */
import type { ChangedFile } from "@/bindings";
import { useContextMenuStore, type MenuItem } from "@/ui";
import {
  provideGitGraphBridge,
  type GitGraphBridge,
  type GraphCommit,
  type GraphLayoutState,
  type GraphRevisionSide,
} from "@/workbench/gitGraphBridge";
import { computeGraph, emptyGraphState, laneColor, type GraphState } from "./graph";
import { createGraphPresenter, presentRows } from "./gitGraphPresent";
import { diffInput, openDiff, withChain, type DiffData, type DiffSide } from "./diffInput";
import { repoColorOf } from "./repoBranches";
import { repositoryPath } from "./repositoryPaths";
import { toLogChanges } from "./logChanges";
import { refLabels } from "./logOptions";
import { currentRepo, focusRepo, repoName, repoOf, useVcs } from "./store";
import { emptyFilters, openLogTab, selectGitTab, setLogFilters, useGitLog } from "./logStore";
import { toolWindowService } from "@/workbench/contributions";
import { mergeIntoCurrent, rebaseOnto } from "./branchOps";
import { rollbackCandidates } from "./changeTargets";
import { runOp } from "./ops";
import { confirmDialog, promptText } from "./dialogs";
import { GraphBranchFilterPopup } from "./gitGraphBranchFilter";
import { call, commands } from "@/platform/ipc";
import { executeAction } from "@/platform/actions";
import { lazyFunction } from "@/platform/lazyFunction";

const changeOps = () => import("./changeOps");
const applyStash = lazyFunction(changeOps, "applyStash");
const dropStash = lazyFunction(changeOps, "dropStash");
const showRollbackDialog = lazyFunction(changeOps, "showRollbackDialog");
const showUnstashDialog = lazyFunction(changeOps, "showUnstashDialog");
const stashChanges = lazyFunction(changeOps, "stashChanges");

/** The Git Log changes menu's ClipCode entry reads the log's selection; point it at the graph's. */
export function retargetClipItems(items: MenuItem[], commits: GraphCommit[]): MenuItem[] {
  return items.map((item) =>
    item.kind === "action" && item.action === "clip.copyLogChanges" && item.arg && typeof item.arg === "object"
      ? { ...item, arg: { ...(item.arg as object), commits } }
      : item,
  );
}

/** Go to Child / Parent move the Git Log's own selection; the graph links parents in its details. */
const LOG_NAVIGATION = new Set(["vcs.log.goToChild", "vcs.log.goToParent"]);

export function withoutLogNavigation(items: MenuItem[]): MenuItem[] {
  return items.filter((i) => i.kind !== "action" || !LOG_NAVIGATION.has(i.action));
}

/**
 * Enables `push` ("Push All up to Here…") once git answers that `commit` is on the current branch and not on its
 * upstream, in the open menu too: on a long history the answer takes a while, and the menu does not
 * wait for it. Without an upstream `@{u}` has no merge base, so any commit of HEAD can be pushed.
 */
async function enablePush(push: MenuItem & { kind: "action" }, commit: GraphCommit) {
  const isOn = async (rev: string) => (await call(commands.vcsMergeBase(commit.repo, commit.id, rev))) === commit.id;
  const [onHead, onUpstream] = await Promise.all([isOn("HEAD"), isOn("@{u}")]);
  if (!onHead || onUpstream) return;
  // Right after a checkout in a terminal the store can still say detached. Asked only then: it counts
  // every unpushed commit.
  if (!useVcs.getState().heads[commit.repo]?.head && !(await call(commands.vcsBranchInfo(commit.repo))).head) return;
  push.disabled = false;
  useContextMenuStore.setState((s) =>
    s.menu?.items.includes(push) ? { menu: { ...s.menu, items: [...s.menu.items] } } : s,
  );
}

/** `file` changed between two revisions (Compare Branches' mapping): added and deleted files get an empty side. */
export function revisionFileDiff(
  repo: string,
  from: GraphRevisionSide,
  to: GraphRevisionSide,
  file: ChangedFile,
): DiffData {
  const missing = (label: string): DiffSide => ({ type: "text", text: "", label });
  return {
    path: repositoryPath(repo, file.path),
    left:
      file.kind === "added" || file.kind === "untracked"
        ? missing("(does not exist)")
        : {
            type: "rev",
            rev: from.rev,
            label: from.label,
            path: file.oldPath ? repositoryPath(repo, file.oldPath) : undefined,
          },
    right: file.kind === "deleted" ? missing("(deleted)") : { type: "rev", rev: to.rev, label: to.label },
  };
}

/** Matches no branch name (git refuses NUL in ref names). */
const NO_REMOTES: ReadonlySet<string> = new Set(["\0"]);

let lastGitRoots: string[] = [];

/** Git Graph reads Git repositories only, not a project's Subversion working copies; stable while unchanged. */
function gitRoots(s: ReturnType<typeof useVcs.getState>): string[] {
  const git = s.roots.filter((root) => (s.kinds[root] ?? "git") === "git");
  if (git.length === s.roots.length) return s.roots;
  if (git.length !== lastGitRoots.length || git.some((root, i) => root !== lastGitRoots[i])) lastGitRoots = git;
  return lastGitRoots;
}

export function createGitGraphBridge(): GitGraphBridge {
  return {
    state() {
      const s = useVcs.getState();
      const roots = gitRoots(s);
      const repo = s.repo && roots.includes(s.repo) ? s.repo : (roots[0] ?? null);
      return { roots, repo, heads: s.heads, operations: s.operations, version: s.version };
    },
    subscribe(listener) {
      return useVcs.subscribe((s, prev) => {
        if (
          s.version !== prev.version ||
          s.roots !== prev.roots ||
          s.kinds !== prev.kinds ||
          s.repo !== prev.repo ||
          s.heads !== prev.heads ||
          s.operations !== prev.operations
        )
          listener();
      });
    },
    layout(commits, state) {
      const prev = (state?._layout as GraphState | undefined) ?? emptyGraphState();
      const { rows, state: next } = computeGraph(commits, prev);
      return { rows, state: { _layout: next } satisfies GraphLayoutState };
    },
    present: presentRows,
    presenter: createGraphPresenter,
    laneColor,
    // The slot the Commit view, branches popup and Git Log give it (linked worktrees share one),
    // counted over all VCS roots like theirs, not the graph's Git-only list.
    repoColor(root) {
      const { roots, branchRoots } = useVcs.getState();
      const slot = repoColorOf(root, roots, branchRoots);
      return slot === null ? null : `var(--repo-color-${slot})`;
    },
    refLabels(refs, remoteBranches) {
      // An empty set makes `refLabels` guess remotes from a `/` in the name (`feature/x`);
      // the graph always knows the repository's remote branches, so never let it guess.
      const remotes = remoteBranches.size ? remoteBranches : NO_REMOTES;
      return refLabels(refs, { compact: false, tagNames: true }, remotes).map((l) => ({
        kind: l.kind,
        name: l.kind === "head" ? "HEAD" : l.title,
      }));
    },
    async commitMenu(commit, selection) {
      const { commitMenu } = await import("./log/commitMenu");
      const items = withoutLogNavigation(commitMenu(commit, selection));
      const push = items.find((i) => i.kind === "action" && i.action === "vcs.log.pushUpToHere");
      if (push?.kind === "action" && !push.disabled) {
        push.disabled = true;
        // Left disabled when git cannot tell.
        void enablePush(push, commit).catch(() => {});
      }
      return items;
    },
    async branchMenu(branch, repo) {
      const { branchMenu, inRepo } = await import("./branchMenu");
      const current = useVcs.getState().heads[repo]?.head ?? null;
      return inRepo(
        repo,
        branchMenu(branch, current, undefined, {
          repo,
          headCommit: useVcs.getState().heads[repo]?.headCommit ?? null,
        }),
      );
    },
    BranchFilterPopup: GraphBranchFilterPopup,
    async tagMenu(tag, repo) {
      const { tagMenu, inRepo } = await import("./branchMenu");
      // Built for the graph's repository: upstream's tag actions capture the repository when the menu is made.
      // No remotes: the graph adds its own Push Tag items (`tagExtras`), so none stays "Loading…".
      return inRepo(repo, tagMenu(tag, undefined, { repo, remotes: [] }));
    },
    async filesMenu(commit, files) {
      const { changesMenu } = await import("./log/CommitDetails");
      return retargetClipItems(changesMenu(toLogChanges(files, commit, commit.repo)), [commit]);
    },
    async openDiff(commit, files: ChangedFile[], index, preview = false) {
      const diffs = toLogChanges(files, commit, commit.repo).map((c) => c.diff);
      if (!diffs[index]) return;
      await openDiff(withChain(diffs, index), preview ? { preview: true, focus: false } : {});
    },
    revisionDiffInput(repo, from, to, file, nav) {
      const embedded = (f: ChangedFile): DiffData => ({
        ...revisionFileDiff(repo, from, to, f),
        embedded: true,
        readOnly: true,
      });
      const index = nav ? nav.files.indexOf(file) : -1;
      if (!nav || index < 0 || nav.files.length < 2) return diffInput(embedded(file));
      const items = nav.files.map(embedded);
      return diffInput({
        ...withChain(items, index),
        reveal: nav.reveal,
        onNeighbour: (next) => {
          const f = nav.files[items.findIndex((d) => d.path === next.path)];
          if (f) nav.onNeighbour(f, next.reveal ?? "first");
        },
      });
    },
    async openRevisionDiff(repo, from, to, files, index) {
      const diffs = files.map((f) => revisionFileDiff(repo, from, to, f));
      if (!diffs[index]) return;
      await openDiff(withChain(diffs, index));
    },
    async copyRange(repo, base, tip) {
      const { copyClip } = await import("./clip");
      return copyClip({ kind: "range", repo, base, tip, paths: [], repoRelative: true });
    },
    async copyRanges(ranges) {
      const { copyClip } = await import("./clip");
      return copyClip({ kind: "ranges", ranges });
    },
    async copyRangesLog(ranges) {
      const { copyRangesLog } = await import("./clip");
      return copyRangesLog(ranges);
    },
    async openRevisionFile(repo, rev, path) {
      await openDiff({
        path: repositoryPath(repo, path),
        left: { type: "rev", rev, label: rev.slice(0, 8) },
        right: { type: "worktree" },
      });
    },
    stashMenu(stash, repo) {
      // Upstream's stash operations check the entry's commit, so an index that moved does not hit another one.
      return [
        { label: "Apply", run: () => void applyStash(stash, false, repo) },
        { label: "Pop", run: () => void applyStash(stash, true, repo) },
        { label: "Unstash…", run: () => void showUnstashDialog(stash.index, repo) },
        { kind: "separator" },
        { label: "Drop", danger: true, icon: "trash", run: () => void dropStash(stash, repo) },
      ];
    },
    // `repo` is passed down: the selection may change while the status refreshes. It is selected
    // too, as `inRepo` does, for the conflicts dialog a refused Continue opens.
    async controlOperation(repo, control, operation) {
      const { controlOperation, inProgress } = await import("./operations");
      await focusRepo(repo);
      await controlOperation(control, inProgress(operation), repo);
    },
    // Reads the selected repository's operation, so `repo` is selected first.
    async resolveConflicts(repo) {
      const { showConflictsDialog } = await import("./conflictsUi");
      await focusRepo(repo);
      if (currentRepo() === repo) showConflictsDialog();
    },
    stashChanges(repo) {
      void stashChanges([], repo);
    },
    rollback(repo) {
      void showRollbackDialog(rollbackCandidates().filter((f) => repoOf(f.path) === repo));
    },
    async showLog(repo) {
      await focusRepo(repo);
      if (currentRepo() !== repo) return;
      // One repository: the main Log is that repository's.
      if (gitRoots(useVcs.getState()).length < 2) return void (await executeAction("vcs.showLog"));
      // Several: a Log tab of its own for the graph's repository, reused on the next click; the
      // main Log keeps the user's filters (#389).
      const existing = useGitLog
        .getState()
        .logTabs.find((t) => t.kind === "log" && t.repositories?.length === 1 && t.repositories[0] === repo);
      if (existing) selectGitTab(existing.id);
      else {
        openLogTab("log", repoName(repo), "toolWindow", [repo]);
        // A new "log" tab starts from the main Log's filters, which may name another repository.
        setLogFilters({ ...emptyFilters(), paths: undefined, repositories: undefined });
      }
      toolWindowService().show("git", true);
    },
    async mergeIntoCurrent(branch, repo, ref) {
      await focusRepo(repo);
      await mergeIntoCurrent(branch, undefined, ref);
    },
    async rebaseCurrentOnto(branch, repo, ref) {
      await focusRepo(repo);
      await rebaseOnto(branch, ref);
    },
    runOp(title, fn, success) {
      return runOp(title, fn, { success });
    },
    confirm(opts) {
      return confirmDialog(opts);
    },
    async prompt(opts) {
      return (await promptText(opts))?.value ?? null;
    },
  };
}

export function activate() {
  return provideGitGraphBridge(createGitGraphBridge());
}
