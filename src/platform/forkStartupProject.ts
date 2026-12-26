// fork: window groups are restored once `main` knows its startup project, also when it stays on
// Welcome (the user's call, 2026-12-13; FORK.md, window groups). Upstream restores only after
// `main` opened a project.

let decide: () => void = () => {};
const decided = new Promise<void>((resolve) => {
  decide = resolve;
});

/** Called once this window knows the project it starts with: launched, reopened, or none (welcome). */
export function startupProjectDecided(): void {
  decide();
}

/** Settles after `startupProjectDecided`. */
export function startupProjectKnown(): Promise<void> {
  return decided;
}
