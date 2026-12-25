/** The Git Graph tab's toolbar: repository, branch filter, find, and the remote / commit actions. */
import { useState, type ReactNode } from "react";
import clsx from "clsx";
import type { Branch } from "@/bindings";
import { tx } from "@/platform/i18n";
import { Icon, IconButton, SearchField, Spinner, T } from "@/ui";
import { gitGraphBridge } from "@/workbench/gitGraphBridge";
import { PickerPopup } from "./PickerPopup";
import { repoName, type GraphMode } from "./viewState";
import styles from "./GitGraph.module.css";

interface ToolbarProps {
  mode: GraphMode;
  onMode: (mode: GraphMode) => void;
  roots: string[];
  repo: string | null;
  onRepo: (r: string) => void;
  /** The repositories the PR view compares together; empty: only `repo`. */
  prRepos: string[];
  onPrRepos: (repos: string[]) => void;
  branches: Branch[];
  branchFilter: string[];
  onBranchFilter: (b: string[]) => void;
  showRemotes: boolean;
  onShowRemotes: (v: boolean) => void;
  query: string;
  onQuery: (q: string) => void;
  matchText: string;
  onStep: (dir: 1 | -1) => void;
  loading: boolean;
  onRefresh: () => void;
  operation: string | null;
}

/** The repository picker's entry for all of them. */
const EVERY = "*";

export function Toolbar(p: ToolbarProps) {
  const [branchAnchor, setBranchAnchor] = useState<HTMLElement | null>(null);
  const BranchFilterPopup = gitGraphBridge()?.BranchFilterPopup;
  const toggleBranch = (name: string) =>
    p.onBranchFilter(
      p.branchFilter.includes(name) ? p.branchFilter.filter((b) => b !== name) : [...p.branchFilter, name],
    );
  const repoColor = (root: string) => gitGraphBridge()?.repoColor(root, p.roots) ?? null;
  const swatch = (root: string) => {
    const color = repoColor(root);
    return color ? <span className={styles.repoSwatch} style={{ background: color }} aria-hidden="true" /> : null;
  };
  const [repoAnchor, setRepoAnchor] = useState<HTMLElement | null>(null);
  const pr = p.mode === "pr";
  const compared = p.prRepos.length ? p.prRepos : p.repo ? [p.repo] : [];
  const toggleRepo = (value: string) => {
    if (value === EVERY) {
      p.onPrRepos(compared.length === p.roots.length ? [] : p.roots);
      return;
    }
    const next = p.roots.filter((r) => (r === value ? !compared.includes(r) : compared.includes(r)));
    if (next.length) p.onPrRepos(next);
  };
  const repoItems = p.roots.map((root) => ({
    value: root,
    label: repoName(root),
    icon: swatch(root) ?? <Icon name="folder" size={14} />,
    checked: pr ? compared.includes(root) : root === p.repo,
  }));
  const several = pr && p.prRepos.length > 1;
  const count = p.prRepos.length;
  const branchLabel = p.branchFilter.length
    ? p.branchFilter.length === 1
      ? p.branchFilter[0]!
      : tx`${p.branchFilter.length} branches`
    : tx("All branches");
  const graph = p.mode === "graph";
  const modeTab = (mode: GraphMode, label: ReactNode) => (
    <button
      type="button"
      role="tab"
      aria-selected={p.mode === mode}
      className={clsx(styles.paneTab, p.mode === mode && styles.paneTabActive)}
      onClick={() => p.onMode(mode)}
    >
      {label}
    </button>
  );
  return (
    <div className={styles.toolbar} role="toolbar" aria-label={tx("Git Graph")}>
      <span className={styles.modeSwitch} role="tablist" aria-label={tx("Git Graph View")}>
        {modeTab("graph", <T>Graph</T>)}
        {/* An abbreviation every locale keeps as is. */}
        {modeTab("pr", "PR")}
      </span>
      {p.roots.length > 1 && p.repo ? (
        <button
          type="button"
          className={styles.dropdown}
          onClick={(e) => setRepoAnchor(e.currentTarget)}
          aria-label={tx("Repository")}
          aria-haspopup="dialog"
        >
          {(several ? null : swatch(p.repo)) ?? <Icon name="folder" size={14} />}
          <span>{several ? tx`${count} repositories` : repoName(p.repo)}</span>
          <Icon name="chevron-down" size={12} />
        </button>
      ) : null}
      {repoAnchor ? (
        <PickerPopup
          anchor={repoAnchor}
          items={
            pr
              ? [
                  {
                    value: EVERY,
                    label: tx("All repositories"),
                    icon: <Icon name="folder" size={14} />,
                    checked: compared.length === p.roots.length,
                  },
                  ...repoItems,
                ]
              : repoItems
          }
          onPick={(value) => {
            if (value === EVERY) return p.onPrRepos(p.roots);
            if (pr) p.onPrRepos([value]);
            else p.onRepo(value);
          }}
          onToggle={pr ? toggleRepo : undefined}
          onClose={() => setRepoAnchor(null)}
          label="Repositories"
          placeholder="Search repositories"
          emptyLabel="No matching repositories"
        />
      ) : null}
      {graph ? (
        <>
          <button
            type="button"
            className={styles.dropdown}
            onClick={(e) => {
              const anchor = e.currentTarget;
              setBranchAnchor((open) => (open ? null : anchor));
            }}
            aria-label={tx("Branches")}
            aria-haspopup="dialog"
          >
            <Icon name="branch" size={14} />
            <span>{branchLabel}</span>
            <Icon name="chevron-down" size={12} />
          </button>
          {p.branchFilter.length ? (
            <IconButton icon="close" title="Show All Branches" onClick={() => p.onBranchFilter([])} />
          ) : null}
          <IconButton
            icon="web"
            title="Show Remote Branches"
            pressed={p.showRemotes}
            onClick={() => p.onShowRemotes(!p.showRemotes)}
          />
          {branchAnchor && BranchFilterPopup ? (
            <BranchFilterPopup
              anchor={branchAnchor}
              repo={p.repo ?? ""}
              branches={p.branches}
              selected={p.branchFilter}
              onSelect={(branch) => {
                toggleBranch(branch);
                setBranchAnchor(null);
              }}
              onSelectMany={p.onBranchFilter}
              onClose={() => setBranchAnchor(null)}
            />
          ) : null}
          <SearchField
            className={styles.search}
            value={p.query}
            onChange={p.onQuery}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                p.onStep(e.shiftKey ? -1 : 1);
              }
            }}
            placeholder={tx("Find commit (message, author, hash)")}
            aria-label={tx("Find commit")}
          />
          {p.matchText ? <span className={styles.matchText}>{p.matchText}</span> : null}
          <IconButton icon="arrow-up" title="Previous Match" onClick={() => p.onStep(-1)} disabled={!p.query} />
          <IconButton icon="arrow-down" title="Next Match" onClick={() => p.onStep(1)} disabled={!p.query} />
        </>
      ) : null}
      <span className={styles.spacer} />
      {p.repo && p.operation && !/bisect/i.test(p.operation) ? (
        <OperationBar operation={p.operation} repo={p.repo} />
      ) : null}
      {p.loading ? <Spinner size={14} /> : null}
      <IconButton icon="refresh" title="Refresh" onClick={p.onRefresh} />
      {/* The graph's repository, not the editor's or the primary one (Fetch too: every repository only without a picker). */}
      <IconButton
        icon="git-fetch"
        title="Fetch"
        action="vcs.fetch"
        actionArg={several ? { repos: p.prRepos } : p.repo ? { repo: p.repo } : undefined}
      />
      <IconButton icon="git-pull" title="Pull…" action="vcs.pull" actionArg={p.repo ? { repo: p.repo } : undefined} />
      <IconButton icon="git-push" title="Push…" action="vcs.push" actionArg={p.repo ? { repo: p.repo } : undefined} />
      <IconButton icon="commit" title="Commit…" action="vcs.commit" />
      <IconButton
        icon="history"
        title="Show Git Log"
        action="vcs.showLog"
        onClick={(e) => {
          if (!p.repo) return;
          // The bridge selects the graph's repository first; the action only supplies the tooltip.
          e.preventDefault();
          void gitGraphBridge()?.showLog(p.repo);
        }}
      />
    </div>
  );
}

/** Continue / Abort for a merge, rebase, cherry-pick or revert in progress in `repo`, the graph's repository. */
function OperationBar({ operation, repo }: { operation: string; repo: string }) {
  const bridge = gitGraphBridge();
  const op = operation.toLowerCase();
  const kind = op.includes("rebase")
    ? "rebase"
    : op.includes("cherry")
      ? "cherryPick"
      : op.includes("revert")
        ? "revert"
        : op.includes("merge")
          ? "merge"
          : null;
  return (
    <span className={styles.operation} role="status">
      <Icon name="warning" size={14} />
      <span>{operation}</span>
      {kind && kind !== "merge" ? (
        <button
          type="button"
          className={styles.opButton}
          onClick={() => void bridge?.controlOperation(repo, "continue", operation)}
        >
          <T>Continue</T>
        </button>
      ) : null}
      {kind === "merge" ? (
        <button type="button" className={styles.opButton} onClick={() => void bridge?.resolveConflicts(repo)}>
          <T>Resolve Conflicts…</T>
        </button>
      ) : null}
      {kind ? (
        <button
          type="button"
          className={styles.opButton}
          onClick={() => void bridge?.controlOperation(repo, "abort", operation)}
        >
          <T>Abort</T>
        </button>
      ) : null}
    </span>
  );
}
