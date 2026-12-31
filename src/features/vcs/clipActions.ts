/** The ClipCode actions and menu entries. What they do, and its dialogs, load on first use. */
import type { Commit } from "@/bindings";
import { registerActions, type Action } from "@/platform/actions";
import { readClipboardText } from "@/platform/clipboard";
import { lazyFunction } from "@/platform/lazyFunction";
import { editorService, notifications, registerMenuGroup } from "@/workbench/contributions";
import { commitsArg } from "./historyActions";
import type { LogChange } from "./logChanges";
import { useVcs } from "./store";

const clip = () => import("./clip");
const copyClip = lazyFunction(clip, "copyClip");
const copyCommitsLog = lazyFunction(clip, "copyCommitsLog");
const copyBranchBundle = lazyFunction(clip, "copyBranchBundle");
const copyBranchSeries = lazyFunction(clip, "copyBranchSeries");
const ignorePaths = lazyFunction(clip, "ignorePaths");
const pasteClip = lazyFunction(clip, "pasteClip");
const openCopyPicker = lazyFunction(() => import("./ClipCopyPicker"), "openCopyPicker");

const VCS = "vcsAvailable && !gitDisabled";

/** Paths an action got as its argument: a path or a list of them. */
function pathsArg(arg: unknown): string[] {
  if (typeof arg === "string") return [arg];
  if (Array.isArray(arg)) return arg.filter((p): p is string => typeof p === "string");
  return [];
}

/** Local filesystem paths only: not `jdt://` or other virtual documents. */
export function isFilesystemPath(p: string): boolean {
  return p.startsWith("/") || /^[A-Za-z]:[\\/]/.test(p);
}

export function registerClipActions(): () => void {
  const actions: Action[] = [
    {
      id: "clip.copyFiles",
      title: "ClipCode: Copy to Clipboard",
      category: "Git",
      icon: "copy",
      description: "Copy the selected files and folders in the ClipCode format",
      run: ({ arg }) => {
        let paths = pathsArg(arg);
        // From the command palette: the focused editor's file.
        if (!paths.length) {
          const active = editorService().activePath();
          if (active && isFilesystemPath(active)) paths = [active];
        }
        if (!paths.length) {
          notifications().notify({ group: "clipcode", level: "info", title: "No files selected." });
          return;
        }
        // A folder or several paths: pick what to copy first (sizes, tokens, caches left out).
        void openCopyPicker(paths).then(
          (pick) => pick && copyClip({ kind: "files", paths: pick.paths }, pick.confirmed),
        );
      },
    },
    {
      id: "clip.copyChanges",
      title: "ClipCode: Copy Full Source",
      category: "Git",
      icon: "copy",
      when: VCS,
      // Only its context menus pass the selection, so it is not offered for a shortcut.
      hidden: true,
      run: ({ arg }) => {
        const a = (arg ?? {}) as { paths?: string[]; side?: "working" | "staged" | "unstaged" };
        const paths = a.paths ?? [];
        if (paths.length) void copyClip({ kind: "changes", paths, side: a.side ?? "working" });
      },
    },
    {
      id: "clip.copyCommitFiles",
      title: "ClipCode: Copy Full Source",
      category: "Git",
      icon: "copy",
      when: VCS,
      // Only its context menus pass the selection, so it is not offered for a shortcut.
      hidden: true,
      run: ({ arg }) => {
        const cs = commitsArg(arg);
        void clip().then(({ commitFilesSource, copyCommitsPicked }) => {
          const source = commitFilesSource(cs);
          return source && copyCommitsPicked(source);
        });
      },
    },
    {
      id: "clip.copyLogChanges",
      title: "ClipCode: Copy Full Source",
      category: "Git",
      icon: "copy",
      when: VCS,
      hidden: true,
      run: ({ arg }) => {
        const a = arg as { commits: Commit[]; changes: LogChange[] } | undefined;
        if (!a) return;
        void clip().then(({ copyClip, logChangesSource }) => {
          const source = logChangesSource(a.commits, a.changes);
          return source && copyClip(source);
        });
      },
    },
    {
      id: "clip.copyCommits",
      title: "Copy Commits",
      category: "Git",
      icon: "copy",
      description: "Copy the selected commits so snip-sync or OpenIDEA can replay them in another repository",
      when: VCS,
      run: ({ arg }) => {
        const cs = commitsArg(arg);
        void clip().then(({ commitsSource, copyCommitsPicked }) => {
          const source = commitsSource(cs);
          return source && copyCommitsPicked(source);
        });
      },
    },
    {
      id: "clip.copyCommitsLog",
      title: "Copy Log and Diff",
      category: "Git",
      icon: "copy",
      description: "Copy the selected commits' messages and diffs as text",
      when: VCS,
      run: ({ arg }) => void copyCommitsLog(commitsArg(arg)),
    },
    {
      id: "clip.copyBranchSeries",
      title: "ClipCode: Copy Branch Commits",
      category: "Git",
      icon: "copy",
      when: VCS,
      run: ({ arg }) => {
        const branch = (arg as { branch?: string } | undefined)?.branch ?? useVcs.getState().branch?.head;
        if (branch) void copyBranchSeries(branch, false);
      },
    },
    {
      id: "clip.copyBranchSeriesFull",
      title: "ClipCode: Copy Branch Commits (Entire History)",
      category: "Git",
      icon: "copy",
      when: VCS,
      run: ({ arg }) => {
        const branch = (arg as { branch?: string } | undefined)?.branch ?? useVcs.getState().branch?.head;
        if (branch) void copyBranchSeries(branch, true);
      },
    },
    ...[false, true].map((full): Action => ({
      id: full ? "clip.copyBranchBundleFull" : "clip.copyBranchBundle",
      title: full ? "ClipCode: Copy Exact Branch (Entire History)" : "ClipCode: Copy Exact Branch",
      category: "Git",
      icon: "copy",
      description: "Copy a branch with its merges and commit ids unchanged, for another OpenIDEA",
      when: VCS,
      run: ({ arg }) => {
        const branch = (arg as { branch?: string } | undefined)?.branch ?? useVcs.getState().branch?.head;
        if (branch) void copyBranchBundle(branch, full);
      },
    })),
    {
      id: "clip.copyOpenTabs",
      title: "ClipCode: Copy All Open Tabs",
      category: "Git",
      icon: "copy",
      run: () => {
        const paths = (editorService().openPaths?.() ?? []).filter(isFilesystemPath);
        if (!paths.length) {
          notifications().notify({ group: "clipcode", level: "info", title: "No open tabs found to copy." });
          return;
        }
        void copyClip({ kind: "files", paths });
      },
    },
    {
      id: "clip.ignorePaths",
      title: "ClipCode: Ignore When Copying",
      category: "Git",
      run: ({ arg }) => {
        const paths = pathsArg(arg);
        if (paths.length) void ignorePaths(paths);
      },
    },
    {
      id: "clip.paste",
      title: "ClipCode: Paste and Restore Files",
      category: "Git",
      icon: "paste",
      description: "Restore files or replay commits copied by ClipCode or snip-sync",
      // The Project view passes the clicked folder; the shortcut and the editor menu start at the project root.
      // Read before the code loads: a browser allows it only right after the click or key press.
      run: ({ arg }) => void pasteClip(undefined, typeof arg === "string" ? arg : null, readClipboardText()),
    },
  ];
  const unregister = [
    registerActions(actions),
    // The plugin's EditorTabPopupMenu / ProjectViewPopupMenu entries.
    registerMenuGroup({
      id: "clipcode",
      menus: ["editorTab", "projectView", "editor"],
      order: 40,
      items: (menu, { paths }) => {
        const files = paths.filter(isFilesystemPath);
        // The plugin's CutCopyPasteGroup entries, acting on the current file.
        if (menu === "editor") {
          return files.length
            ? [
                { kind: "action" as const, action: "clip.copyFiles", arg: files },
                { kind: "action" as const, action: "clip.paste" },
              ]
            : [];
        }
        return [
          ...(menu === "editorTab"
            ? [{ kind: "action" as const, action: "clip.copyOpenTabs", label: "ClipCode: Copy All Open Tabs" }]
            : []),
          ...(files.length ? [{ kind: "action" as const, action: "clip.ignorePaths", arg: files }] : []),
        ];
      },
    }),
  ];
  return () => unregister.forEach((u) => u());
}
