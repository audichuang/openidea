/**
 * Fork (#1157): a project window left unfocused for `general.releaseIdleWindowMinutes` drops its
 * page to free the WebView's memory, unless something in it would be lost. The backend keeps the
 * project open and loads the page again when the window is focused (`src-tauri/src/fork_idle_release.rs`).
 */
import { getCurrentWindow } from "@tauri-apps/api/window";
import { call, commands, isTauri, onIdeEvent } from "@/platform/ipc";
import { startupLaunchHandled, useProject } from "@/platform/project";
import { isRemoteWindow } from "@/platform/remote";
import { maybeEditorService, runningAgentTasks, runningProcesses } from "@/workbench/contributions";

/** A window that cannot release now tries again this much later. */
const RETRY_MS = 5 * 60_000;

/** Documents the backend reports dirty in this window, like the close guard tracks them. */
const dirtyDocs = new Set<number>();

export function idleReleaseMinutes(settings: { general?: { releaseIdleWindowMinutes?: number } } | null): number {
  const minutes = settings?.general?.releaseIdleWindowMinutes;
  return typeof minutes === "number" && Number.isFinite(minutes) ? Math.max(0, minutes) : 30;
}

/** Whether nothing in this window would be lost or interrupted by loading it again. */
export async function canRelease(): Promise<boolean> {
  const { project, lightEdit } = useProject.getState();
  if (!project || lightEdit || isRemoteWindow()) return false;
  const editor = maybeEditorService();
  if (dirtyDocs.size || editor?.dirtyDocumentIds?.().length || editor?.untitledDirtyDocumentIds?.().length)
    return false;
  const [processes, agents] = await Promise.all([
    runningProcesses().catch(() => [{ name: "?" }]),
    runningAgentTasks().catch(() => [{ id: "?", title: "?" }]),
  ]);
  if (processes.length || agents.length) return false;
  // A shell running a command would lose its screen; an idle one starts again in the same folder.
  const terminals = await commands.termList().catch(() => null);
  if (!terminals) return false;
  const busy = await Promise.all(terminals.map((t) => call(commands.termIsBusy(t.id)).catch(() => true)));
  return !busy.includes(true);
}

export function activate(): (() => void) | void {
  if (!isTauri()) return;
  const win = getCurrentWindow();
  let timer: ReturnType<typeof setTimeout> | undefined;
  let disposed = false;
  const schedule = (ms?: number) => {
    clearTimeout(timer);
    const minutes = idleReleaseMinutes(useProject.getState().settings);
    if (disposed || !minutes) return;
    timer = setTimeout(() => void attempt(), ms ?? minutes * 60_000);
  };
  const attempt = async () => {
    if (disposed || document.hasFocus()) return;
    if (
      (await canRelease()) &&
      !document.hasFocus() &&
      (await call(commands.windowReleaseWebview()).catch(() => false))
    )
      return;
    schedule(RETRY_MS);
  };
  const offDirty = onIdeEvent("docDirty", (e) => {
    if (e.dirty) dirtyDocs.add(e.doc);
    else dirtyDocs.delete(e.doc);
  });
  const offFocus = win.onFocusChanged(({ payload: focused }) => {
    if (focused) clearTimeout(timer);
    else schedule();
  });
  if (!document.hasFocus()) schedule();
  // Loaded again because the released window was closed: run the close flow once the project is back.
  void commands
    .windowReleaseClosePending()
    .then(async (close) => {
      if (!close) return;
      await startupLaunchHandled();
      await win.close();
    })
    .catch(() => {});
  return () => {
    disposed = true;
    clearTimeout(timer);
    offDirty();
    void offFocus.then((off) => off());
  };
}
