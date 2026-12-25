/**
 * Fork-owned features, activated after upstream's (`index.ts` appends this list), so adding
 * one never touches upstream's feature list.
 */
export const forkFeatures: Array<{ name: string; load: () => Promise<{ activate: () => void | (() => void) }> }> = [
  { name: "vcs-git-graph-bridge", load: () => import("./vcs/gitGraphBridge") },
  { name: "git-graph", load: () => import("./git-graph") },
];
