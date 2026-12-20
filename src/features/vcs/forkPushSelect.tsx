/**
 * Fork decision (#224, FORK.md): the multi-repository Push dialog starts with nothing checked, Commit
 * and Push included, and offers Select All / Select None above its tree. Kept out of `remoteUi.tsx`.
 */
import { Button } from "@/ui";
import { forkPushChecked } from "./forkPushChecked";
import type { RepoPush } from "./remoteUi";
import styles from "./forkPushSelect.module.css";

/**
 * Checked by default: nothing, so pushing one of many repositories needs no unchecking (fork
 * decision, #224); with `only` (Push… from one repository's branch menu), that repository.
 */
export function defaultPushChecked(repos: readonly RepoPush[], only?: string): Set<string> {
  return new Set(repos.filter((r) => r.root === only).map((r) => r.root));
}

/**
 * The dialog's first checked set, or null where upstream's preselection runs (`forkPushChecked`):
 * Push… from one repository's branch menu (`only`) checks it unless it is up to date, and a branch
 * picked in several repositories checks those.
 */
export function forkInitialPushChecked(
  list: readonly RepoPush[],
  repositories: readonly string[] | undefined,
  only: string | undefined,
  upToDate: (r: RepoPush) => boolean,
): Set<string> | null {
  if (forkPushChecked.upstream) return null;
  return repositories
    ? new Set(list.map((r) => r.root))
    : defaultPushChecked(
        list.filter((r) => !upToDate(r)),
        only,
      );
}

/**
 * Commit and Push opens with nothing checked here, so upstream's first selected row (one of the
 * checked committed repositories, upstream PR 11643) would be none: a committed repository counts too.
 */
export function forkPreselectable(
  root: string,
  selected: readonly (string | null)[] | undefined,
  current: string | null | undefined,
): boolean {
  if (forkPushChecked.upstream || !selected) return false;
  return selected.includes(root) || (selected.includes(null) && root === current);
}

/** Select All / Select None above the tree (as WorkspaceDialog's project list), for two or more repositories. */
export function ForkPushSelect({
  repos,
  upToDate,
  onCheck,
}: {
  repos: readonly RepoPush[] | null;
  upToDate: (r: RepoPush) => boolean;
  onCheck: (checked: Set<string>) => void;
}) {
  if (!repos || repos.length < 2) return null;
  return (
    <div className={styles.actions}>
      <Button size="small" onClick={() => onCheck(new Set(repos.filter((r) => !upToDate(r)).map((r) => r.root)))}>
        Select All
      </Button>
      <Button size="small" onClick={() => onCheck(new Set())}>
        Select None
      </Button>
    </div>
  );
}
