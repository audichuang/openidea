/**
 * The xterm.js-backed part of the terminal (`runtime.ts`) loads on first use:
 * xterm is ~100 KB gzip that start-up does not need. No terminal session can
 * exist before it has loaded.
 */
import type * as Runtime from "./runtime";
import { commandSession } from "@/platform/hostCommands";
import { useProject } from "@/platform/project";
import { leavesForHost, projectLocation } from "@/platform/remote";

export type TerminalRuntime = typeof Runtime;

let loaded: TerminalRuntime | null = null;
let pending: Promise<TerminalRuntime> | null = null;

/** The runtime if it has been loaded, else `null`. */
export function terminalRuntime(): TerminalRuntime | null {
  return loaded;
}

/**
 * The runtime for opening a tab: a hibernated tab's terminals come back first. `null` when the window shows
 * another project or host by then.
 */
export function runtimeForNewTab(): Promise<TerminalRuntime | null> {
  if (loaded && !loaded.isWaking()) return loadTerminalRuntime();
  const where = () => projectLocation(useProject.getState().project?.root);
  const [before, host] = [where(), commandSession()];
  return loadTerminalRuntime().then(async (rt) => {
    if (!rt.isWaking()) return rt;
    await rt.waitForTerminalRestore();
    return where() === before && commandSession() === host ? rt : null;
  });
}

export function loadTerminalRuntime(): Promise<TerminalRuntime> {
  return (pending ??= import("./runtime").then((m) => {
    const root = useProject.getState().project?.root ?? null;
    m.syncTerminalProject(leavesForHost(root) ? null : root);
    return (loaded = m);
  }));
}
