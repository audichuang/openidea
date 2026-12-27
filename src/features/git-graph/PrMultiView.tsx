/**
 * The PR view of several repositories, for a release that spans them: one base and head picked for all and
 * copies of them all at the top, the repositories on the left, the highlighted one's own branches, files and
 * commits on the right. A row names its branches only where they are not the ones at the top.
 */
import { useCallback, useEffect, useState, type ReactNode } from "react";
import clsx from "clsx";
import { tx } from "@/platform/i18n";
import { Icon, Spinner, SplitGroup, SplitHandle, SplitPanel, T } from "@/ui";
import { fileCount } from "@/features/vcs/model";
import { notifications } from "@/workbench/contributions";
import { gitGraphBridge } from "@/workbench/gitGraphBridge";
import { PickerPopup, type PickerItem } from "./PickerPopup";
import { PrBody, PrHeader, RefButton, refIn, refItems, usePrTarget, type PrTarget, type Refs } from "./PrView";
import { rememberPrBase, repoName, setPrChoice, shortRef } from "./viewState";
import styles from "./GitGraph.module.css";

type Side = "base" | "head";

/** A branch by name, the same whether local or `origin`'s. */
const branchName = (ref: string) => shortRef(ref).replace(/^origin\//, "");

/** Every ref of the repositories, those most of them have first; one that some lack says how many have it. */
function sharedRefItems(all: readonly (Refs | null)[], checked: string | null): PickerItem[] {
  const items = new Map<string, PickerItem>();
  for (const refs of all) for (const item of refItems(refs, checked)) items.set(item.value, item);
  const counted = [...items.values()].map((item) => {
    const count = all.filter((refs) => refIn(refs, item.value)).length;
    return { item: count < all.length ? { ...item, label: `${item.label} (${count}/${all.length})` } : item, count };
  });
  const sections = [...new Set(counted.map((c) => c.item.section))];
  return sections.flatMap((section) =>
    counted
      .filter((c) => c.item.section === section)
      .sort((a, b) => b.count - a.count)
      .map((c) => c.item),
  );
}

export function PrMultiView(p: {
  repos: string[];
  /** The repository whose files and commits show below; the toolbar acts on it too. */
  focused: string;
  onFocus: (repo: string) => void;
  heads: Record<string, { head: string | null; shallow?: boolean }>;
  version: number;
  reload: number;
}) {
  const { repos, focused, onFocus } = p;
  const [targets, setTargets] = useState<Record<string, PrTarget>>({});
  const report = useCallback(
    (repo: string, target: PrTarget) => setTargets((prev) => ({ ...prev, [repo]: target })),
    [],
  );
  const [picker, setPicker] = useState<{ side: Side; repo: string | null; anchor: HTMLElement } | null>(null);
  const openPicker = useCallback(
    (repo: string | null, side: Side, anchor: HTMLElement) => setPicker({ side, repo, anchor }),
    [],
  );
  const bridge = gitGraphBridge();

  const shown = repos.map((repo) => ({ repo, target: targets[repo] ?? null }));
  /** The side's branch in most of the repositories, a local one where there is any. */
  const common = (side: Side): string | null => {
    const refs = shown.flatMap((s) => s.target?.[side] ?? []);
    const count = (ref: string) => refs.filter((r) => branchName(r) === branchName(ref)).length;
    const most = Math.max(0, ...refs.map(count));
    const top = refs.find((r) => count(r) === most);
    return top ? (refs.find((r) => branchName(r) === branchName(top) && !r.startsWith("refs/remotes/")) ?? top) : null;
  };
  const head = common("head");
  const base = common("base");
  const loading = shown.some((s) => !s.target || !s.target.refs || s.target.data?.status === "loading");
  const ready = shown.flatMap(({ repo, target }) => {
    const data = target?.data;
    const tip = data?.status === "ready" ? data.commits[0]?.id : undefined;
    return target?.base && data?.status === "ready" && tip
      ? [{ repo, base: target.base, head: target.head, tip, mergeBase: data.mergeBase, files: data.files.length }]
      : [];
  });
  /** Copies, then names the repositories that could not be compared: a release must not lose one silently. */
  const copy = async (run: () => Promise<boolean> | undefined) => {
    const left = shown.filter(({ target }) => !target?.data || /error|unrelated/.test(target.data.status));
    if (!(await run()) || !left.length) return;
    notifications().notify({
      level: "warning",
      title: "Some repositories were not copied",
      body: left.map((s) => repoName(s.repo)).join(", "),
    });
  };
  const withFiles = ready.filter((r) => r.files);

  const pick = (value: string) => {
    if (!picker) return;
    const { side, repo: only } = picker;
    if (side === "base" && !only) rememberPrBase(value);
    for (const repo of only ? [only] : repos) {
      const ref = only ? value : refIn(targets[repo]?.refs ?? null, value);
      // A repository without that branch keeps what it compares.
      if (ref) setPrChoice(repo, { [side]: ref, file: null });
    }
  };
  const pickerItems = (): PickerItem[] => {
    if (!picker) return [];
    if (picker.repo) {
      const target = targets[picker.repo];
      return refItems(target?.refs ?? null, target?.[picker.side] ?? null);
    }
    return sharedRefItems(
      repos.map((r) => targets[r]?.refs ?? null),
      picker.side === "base" ? base : head,
    );
  };
  const body = targets[focused];
  const color = (repo: string) => bridge?.repoColor(repo, bridge.state().roots) ?? null;
  return (
    <div className={styles.pr}>
      <PrHeader
        head={<RefButton side="head" value={head} onOpen={(anchor) => openPicker(null, "head", anchor)} />}
        base={<RefButton side="base" value={base} onOpen={(anchor) => openPicker(null, "base", anchor)} />}
        scope={
          loading ? (
            <Spinner size={12} />
          ) : (
            `${tx`${ready.length} repositories`} · ${fileCount(ready.reduce((n, r) => n + r.files, 0))}`
          )
        }
        onSwap={
          loading
            ? null
            : () => {
                for (const { repo, target } of shown)
                  if (target?.base) setPrChoice(repo, { base: target.head, head: target.base, file: null });
              }
        }
        onCopyFiles={
          loading || !withFiles.length
            ? null
            : () =>
                void copy(() =>
                  bridge?.copyRanges(withFiles.map((r) => ({ repo: r.repo, base: r.mergeBase, tip: r.tip }))),
                )
        }
        onCopyLog={
          loading || !ready.length
            ? null
            : () =>
                void copy(() =>
                  bridge?.copyRangesLog(ready.map(({ repo, base, head, tip }) => ({ repo, base, head, tip }))),
                )
        }
      />
      {picker ? (
        <PickerPopup
          anchor={picker.anchor}
          items={pickerItems()}
          onPick={pick}
          onClose={() => setPicker(null)}
          label="Branches and Tags"
          placeholder="Search branches and tags"
          emptyLabel="No matching branches or tags"
        />
      ) : null}
      <SplitGroup orientation="horizontal" id="git-graph-pr-repos" className={styles.prSplit}>
        <SplitPanel id="repos" defaultSize="20%" minSize="12%">
          <div className={styles.prRepos} role="list" aria-label={tx("Repositories")}>
            {repos.map((repo) => (
              <PrRepoRow
                key={repo}
                repo={repo}
                color={color(repo)}
                current={p.heads[repo]?.head ?? null}
                shallow={p.heads[repo]?.shallow}
                version={p.version}
                reload={p.reload}
                commonHead={head}
                commonBase={base}
                focused={repo === focused}
                onFocus={onFocus}
                onReport={report}
              />
            ))}
          </div>
        </SplitPanel>
        <SplitHandle />
        <SplitPanel id="repo" minSize="40%">
          {body ? (
            <div className={styles.pr}>
              <div className={styles.prRepoBar}>
                <RepoMark color={color(focused)} />
                <strong className={styles.prRepoTitle}>{repoName(focused)}</strong>
                <RefButton
                  quiet
                  side="head"
                  value={body.head}
                  repo={repoName(focused)}
                  onOpen={(anchor) => openPicker(focused, "head", anchor)}
                />
                <Icon name="arrow-right" size={12} />
                <RefButton
                  quiet
                  side="base"
                  value={body.base}
                  repo={repoName(focused)}
                  onOpen={(anchor) => openPicker(focused, "base", anchor)}
                />
                <span className={styles.spacer} />
                {body.base && body.data?.status === "ready" ? (
                  <span className={styles.prRepoStatus} role="status">
                    {tx`Commits: ${body.data.ahead} ahead, ${body.data.behind} behind ${shortRef(body.base)}`}
                  </span>
                ) : null}
              </div>
              <PrBody
                key={focused}
                repo={focused}
                target={body}
                shallow={p.heads[focused]?.shallow}
                summary={false}
                // The same tab for all, so moving through the repositories keeps showing files or commits.
                onTab={(tab) => repos.forEach((repo) => setPrChoice(repo, { tab }))}
              />
            </div>
          ) : null}
        </SplitPanel>
      </SplitGroup>
    </div>
  );
}

function RepoMark({ color }: { color: string | null }) {
  return color ? (
    <span className={styles.repoSwatch} style={{ background: color }} aria-hidden="true" />
  ) : (
    <Icon name="folder" size={14} />
  );
}

function PrRepoRow(p: {
  repo: string;
  color: string | null;
  current: string | null;
  shallow?: boolean;
  version: number;
  reload: number;
  /** The branches at the top, which a row that has them does not repeat. */
  commonHead: string | null;
  commonBase: string | null;
  focused: boolean;
  onFocus: (repo: string) => void;
  onReport: (repo: string, target: PrTarget) => void;
}) {
  const { repo, onReport, commonHead, commonBase } = p;
  const target = usePrTarget(repo, p.current, p.version, p.reload, true);
  useEffect(() => onReport(repo, target), [repo, target, onReport]);
  const { base, head, data } = target;
  const differs =
    data?.status !== "same" &&
    ((commonHead && branchName(head) !== branchName(commonHead)) ||
      (base && commonBase && branchName(base) !== branchName(commonBase)));
  const problem = rowProblem(target, p.shallow);
  return (
    <div role="listitem">
      <button
        type="button"
        className={clsx(styles.prRepo, p.focused && styles.prRepoFocused)}
        aria-label={repoName(repo)}
        aria-current={p.focused || undefined}
        title={repo}
        onClick={() => p.onFocus(repo)}
      >
        <span className={styles.prRepoLine}>
          <RepoMark color={p.color} />
          <span className={styles.prRepoName}>{repoName(repo)}</span>
          {!target.refs || data?.status === "loading" ? <Spinner size={12} /> : null}
          {data?.status === "ready" ? (
            <span className={styles.prRepoStatus}>{fileCount(data.files.length)}</span>
          ) : null}
        </span>
        {differs ? (
          <span className={styles.prRepoNote}>{base ? `${shortRef(head)} → ${shortRef(base)}` : shortRef(head)}</span>
        ) : null}
        {problem ? (
          <span className={clsx(styles.prRepoNote, data?.status === "error" && styles.prRepoError)}>{problem}</span>
        ) : null}
      </button>
    </div>
  );
}

/** Why a repository has nothing to copy, or null. */
function rowProblem({ base, data, refs }: PrTarget, shallow?: boolean): ReactNode {
  if (refs && (!base || !data)) return <T>Choose a base branch to compare</T>;
  if (data?.status === "same") return <T>Base and head are the same</T>;
  if (data?.status === "unrelated")
    return shallow ? <T>This repository is a shallow clone.</T> : <T>No common history</T>;
  return data?.status === "error" ? data.error : null;
}
