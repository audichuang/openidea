/** Where a project opens when this window already has one: System Settings › Project › "Open project in". */
import { t, tx } from "@/platform/i18n";
import { call, commands, type RemoteTarget } from "@/platform/ipc";
import { confirmLeaveProject, useProject } from "@/platform/project";
import { connectRemote, isRemoteWindow } from "@/platform/remote";
import { isMacHost } from "@/platform/keymap";
import { ask } from "./messages";
import { maybeEditorService } from "./contributions";
import { forkProjectTabs } from "./forkProjectTabs";

/** The window a modifier key picks for opening a recent project, whatever "Open project in" says. */
export type ProjectWindowOverride = "new" | "same";

/** The modifier keys of a click or a key press. */
export type ModifierKeys = Pick<KeyboardEvent | MouseEvent, "altKey" | "ctrlKey" | "metaKey" | "shiftKey">;

/**
 * The window a recent project opens in when it is picked with a modifier key, as in IntelliJ IDEA:
 * Shift or Ctrl (⌘ on macOS, where Ctrl+click is a right-click) is a new window, Alt this one.
 * `null`: no modifier, so "Open project in" decides.
 */
export function projectWindowOverride(e: ModifierKeys): ProjectWindowOverride | null {
  if (e.shiftKey || e.ctrlKey || (isMacHost() && e.metaKey)) return "new";
  return e.altKey ? "same" : null;
}

/** Where a project opens; Attach is offered for one open and never remembered. */
export type OpenMode = "new" | "tab" | "same" | "attach";

/** "Open project in": `new` | `tab` | `same` | `ask`. */
export function openPolicy(): "ask" | Exclude<OpenMode, "attach"> {
  const v = useProject.getState().settings?.general?.openProjectIn;
  return v === "new" || v === "tab" || v === "same" ? v : "ask";
}

/**
 * The window to open project `name` in: this one when it has no project (or LightEdit session), else
 * per "Open project in", asking when set to (and remembering "Don't ask again").
 * `null`: cancelled.
 */
export async function chooseProjectWindow(name: string, allowAttach = true): Promise<OpenMode | null> {
  if (forkProjectTabs.upstream) return chooseProjectWindowUpstream(name, allowAttach);
  const { project, lightEdit } = useProject.getState();
  if (!project && !lightEdit) return "same";
  // Attach and New Tab need a local project here and a local project to open: workspaces and
  // saved tab groups hold local paths only.
  const canAttach = allowAttach && !!project && !isRemoteWindow();
  const policy = openPolicy();
  const mode = policy === "tab" && !canAttach ? "ask" : policy;
  if (mode !== "ask") return mode;
  const r = await ask({
    title: t("app.window.askTitle"),
    width: canAttach ? 720 : undefined,
    body: t("app.window.askBody", { name }),
    buttons: [
      { id: "cancel", label: t("common.cancel") },
      ...(canAttach ? [{ id: "attach", label: t("app.window.askAttach") }] : []),
      { id: "new", label: t("app.window.askNew") },
      ...(canAttach ? [{ id: "tab", label: t("app.window.askTab") }] : []),
      { id: "same", label: t("app.window.askThis"), primary: true },
    ],
    checkbox: t("app.window.askRemember"),
  });
  if (r.button !== "same" && r.button !== "new" && r.button !== "tab" && r.button !== "attach") return null;
  if (r.checked && r.button !== "attach") {
    try {
      useProject.setState({
        settings: await call(commands.settingsSet("global", "general.openProjectIn", JSON.stringify(r.button))),
      });
    } catch {
      /* the choice still applies to this open */
    }
  }
  return r.button;
}

/** Upstream's prompt (l0ng-ai/openidea#4508, #4700), behind `forkProjectTabs.upstream`. */
async function chooseProjectWindowUpstream(name: string, allowAttach: boolean): Promise<OpenMode | null> {
  const { project, lightEdit } = useProject.getState();
  if (!project && !lightEdit) return "same";
  // Attach adds a local folder to this local window's workspace; a project tab is a window of its
  // own joined to this one's group, so it takes remote projects and remote windows too.
  const canTab = !!project;
  const canAttach = allowAttach && canTab && !isRemoteWindow();
  const mode = openPolicy();
  // A project tab needs this window's project beside it; without one, a new window is the closest.
  if (mode === "tab") return canTab ? "tab" : "new";
  if (mode !== "ask") return mode;
  const r = await ask({
    title: t("app.window.askTitle"),
    // Leave room for all four (or five) actions, including New Tab for remote projects.
    width: canTab ? 640 : undefined,
    body: canAttach
      ? tx`Projects can be opened in a new window, replace the current project, be attached to the already opened projects, or open as a new tab of this window.\nHow would you like to open "${name}"?`
      : canTab
        ? tx`Projects can be opened in a new window, replace the current project, or open as a new tab of this window.\nHow would you like to open "${name}"?`
        : t("app.window.askBody", { name }),
    buttons: [
      { id: "cancel", label: t("common.cancel") },
      ...(canAttach ? [{ id: "attach", label: t("app.window.askAttach") }] : []),
      ...(canTab ? [{ id: "tab", label: tx`New Tab` }] : []),
      { id: "new", label: t("app.window.askNew") },
      { id: "same", label: t("app.window.askThis"), primary: true },
    ],
    checkbox: t("app.window.askRemember"),
  });
  // "Attach" is one-off, as in IDEA: "Open project in" has no value for it, so Don't ask again ignores it.
  if (r.button !== "same" && r.button !== "new" && r.button !== "attach" && r.button !== "tab") return null;
  if (r.checked && r.button !== "attach") {
    try {
      useProject.setState({
        settings: await call(commands.settingsSet("global", "general.openProjectIn", JSON.stringify(r.button))),
      });
    } catch {
      /* the choice still applies to this open */
    }
  }
  return r.button;
}

/**
 * Opens folder `path` of `target` (an SSH host or a WSL distribution): focuses the
 * window that has it, else opens it in a new window, a project tab of this window or
 * (`here`) this one per "Open project in", or where `override` says. `false`: cancelled.
 */
export async function openRemoteProject(
  target: RemoteTarget,
  path: string,
  here: () => Promise<unknown> = () => connectRemote(target, path),
  override?: ProjectWindowOverride | null,
): Promise<boolean> {
  if ((await call(commands.windowOpenRemote(target, path, false))).kind === "focused") return true;
  const mode = override ?? (await chooseProjectWindow(path.replace(/\/+$/, "").split("/").pop() || path, false));
  if (!mode) return false;
  // Upstream's remote project tab (l0ng-ai/openidea#7017) joins the group after opening, behind the same switch.
  if (mode === "new" || (mode === "tab" && forkProjectTabs.upstream)) {
    const outcome = await call(commands.windowOpenRemote(target, path, true));
    // As a local project tab: the window holding the project, new or focused, joins this one's group.
    if (mode === "tab" && outcome.kind !== "current") await call(commands.windowGroupJoin(outcome.label));
    return true;
  }
  // The remote host's project doesn't take this window's untitled buffers.
  if (!(await confirmLeaveProject(false))) return false;
  try {
    await here();
    return true;
  } catch (e) {
    maybeEditorService()?.cancelClose?.();
    throw e;
  }
}
