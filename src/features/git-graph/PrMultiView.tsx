/**
 * The PR view of several repositories, for a release that spans them: one base and head picked for all,
 * each repository's own in its row, the highlighted one's files and commits below, and copies of them all.
 */
import { useCallback, useEffect, useMemo, useState } from "react";
import clsx from "clsx";
import { tx } from "@/platform/i18n";
import { Icon, Spinner, T } from "@/ui";
import { fileCount } from "@/features/vcs/model";
import { notifications } from "@/workbench/contributions";
import { gitGraphBridge } from "@/workbench/gitGraphBridge";
import { PickerPopup, type PickerItem } from "./PickerPopup";
import { hasRef, PrBody, PrHeader, RefButton, refItems, usePrTarget, type PrTarget, type Refs } from "./PrView";
import { repoName, setPrChoice, shortRef } from "./viewState";
import styles from "./GitGraph.module.css";

type Side = "base" | "head";

/** `ref` in a repository, or its `origin` branch when the local one was never checked out there. */
function refIn(refs: Refs | null, ref: string): string | null {
  if (ref === "HEAD") return ref;
  if (!refs) return null;
  if (hasRef(refs, ref)) return ref;
  const remote = ref.replace(/^refs\/heads\//, "refs/remotes/origin/");
  return hasRef(refs, remote) ? remote : null;
}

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
  heads: Record<string, { head: string | null }>;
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
  /** The side's ref when every repository compares the same branch, local or remote. */
  const common = (side: Side): string | null => {
    const names = new Set(
      shown.map((s) => (s.target?.[side] ? shortRef(s.target[side]).replace(/^origin\//, "") : "")),
    );
    return names.size === 1 ? (shown[0]?.target?.[side] ?? null) : null;
  };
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
    for (const repo of only ? [only] : repos) {
      const ref = only ? value : refIn(targets[repo]?.refs ?? null, value);
      // A repository without that branch keeps what it compares.
      if (ref) setPrChoice(repo, { [side]: ref, file: null });
    }
  };
  const pickerItems = useMemo(() => {
    if (!picker) return [];
    if (picker.repo) {
      const target = targets[picker.repo];
      return refItems(target?.refs ?? null, target?.[picker.side] ?? null);
    }
    return sharedRefItems(
      repos.map((r) => targets[r]?.refs ?? null),
      targets[repos[0]!]?.[picker.side] ?? null,
    );
  }, [picker, repos, targets]);

  const headerRef = (side: Side) => {
    const value = common(side);
    return (
      <RefButton
        side={side}
        value={value}
        label={value || loading ? undefined : tx("Mixed")}
        onOpen={(anchor) => openPicker(null, side, anchor)}
      />
    );
  };
  const body = targets[focused];
  return (
    <div className={styles.pr}>
      <PrHeader
        head={headerRef("head")}
        base={headerRef("base")}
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
      <div className={styles.prRepos} role="list" aria-label={tx("Repositories")}>
        {repos.map((repo) => (
          <PrRepoRow
            key={repo}
            repo={repo}
            color={bridge?.repoColor(repo, bridge.state().roots) ?? null}
            current={p.heads[repo]?.head ?? null}
            version={p.version}
            reload={p.reload}
            focused={repo === focused}
            onFocus={onFocus}
            onReport={report}
            onPick={openPicker}
          />
        ))}
      </div>
      {picker ? (
        <PickerPopup
          anchor={picker.anchor}
          items={pickerItems}
          onPick={pick}
          onClose={() => setPicker(null)}
          label="Branches and Tags"
          placeholder="Search branches and tags"
          emptyLabel="No matching branches or tags"
        />
      ) : null}
      {body ? (
        <PrBody
          key={focused}
          repo={focused}
          target={body}
          summary={false}
          // The same tab for all, so moving through the repositories keeps showing files or commits.
          onTab={(tab) => repos.forEach((repo) => setPrChoice(repo, { tab }))}
        />
      ) : null}
    </div>
  );
}

function PrRepoRow(p: {
  repo: string;
  color: string | null;
  current: string | null;
  version: number;
  reload: number;
  focused: boolean;
  onFocus: (repo: string) => void;
  onReport: (repo: string, target: PrTarget) => void;
  onPick: (repo: string, side: Side, anchor: HTMLElement) => void;
}) {
  const { repo, onReport } = p;
  const target = usePrTarget(repo, p.current, p.version, p.reload);
  useEffect(() => onReport(repo, target), [repo, target, onReport]);
  const name = repoName(repo);
  const { base, head } = target;
  return (
    <div
      role="listitem"
      className={clsx(styles.prRepo, p.focused && styles.selected)}
      onClick={() => p.onFocus(repo)}
      title={repo}
    >
      <button type="button" className={styles.prRepoName} aria-current={p.focused || undefined}>
        {p.color ? (
          <span className={styles.repoSwatch} style={{ background: p.color }} aria-hidden="true" />
        ) : (
          <Icon name="folder" size={14} />
        )}
        <span>{name}</span>
      </button>
      <RefButton side="head" value={head} repo={name} onOpen={(anchor) => p.onPick(repo, "head", anchor)} />
      <Icon name="arrow-right" size={12} />
      <RefButton side="base" value={base} repo={name} onOpen={(anchor) => p.onPick(repo, "base", anchor)} />
      <span className={styles.spacer} />
      <span className={styles.prRepoStatus}>
        <PrRepoStatus target={target} />
      </span>
    </div>
  );
}

function PrRepoStatus({ target: { base, data, refs } }: { target: PrTarget }) {
  if (!refs || data?.status === "loading") return <Spinner size={12} />;
  if (!base || !data) return <T>Choose a base branch to compare</T>;
  if (data.status === "same") return <T>Base and head are the same</T>;
  if (data.status === "unrelated") return <T>No common history</T>;
  if (data.status === "error") return <span className={styles.prRepoError}>{data.error}</span>;
  const { ahead, behind } = data;
  return `${tx`Commits: ${ahead} ahead, ${behind} behind ${shortRef(base)}`} · ${fileCount(data.files.length)}`;
}
