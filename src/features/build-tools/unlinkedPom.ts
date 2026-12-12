import { registerActions } from "@/platform/actions";
import { call, commands } from "@/platform/ipc";
import { useProject } from "@/platform/project";
import { mavenPomAtPath } from "./model";
import { registerEditorBanner, registerMenuGroup, type EditorBanner } from "@/workbench/contributions";
import { addPomAsProject, skipPom, suggestsLoadingPom, unlinkedPom, syncTool, useBuild } from "./store";

/** The model is only loaded for a trusted project, so an untrusted one never shows this. */
function useUnlinkedPomBanner(path: string): EditorBanner | null {
  const pom = useBuild((s) => (s.model && !s.loading ? unlinkedPom(path) : null));
  const skipped = useBuild((s) => s.settings.skippedPoms);
  if (!pom || !suggestsLoadingPom(pom, skipped)) return null;
  return {
    text: "This Maven project is not loaded",
    actions: [
      { label: "Load Maven Project", run: () => void addPomAsProject(path) },
      { label: "Skip", run: () => skipPom(pom) },
    ],
  };
}

function folderRoot() {
  const project = useProject.getState().project;
  const { root, model, syncing } = useBuild.getState();
  return project?.root === root && project.trusted !== false && !project.workspace && model && !syncing.maven
    ? root
    : null;
}

async function loadFolder(root: string, path: string) {
  if (folderRoot() !== root || (await call(commands.fsEntryKind(path)).catch(() => null)) !== "file") return;
  if (folderRoot() !== root) return;
  await addPomAsProject(path);
  // Linking can start the first import itself. A previously synced project
  // instead keeps its old timestamp and marks the expanded model stale.
  const maven = useBuild.getState().model?.maven;
  if (
    folderRoot() === root &&
    maven &&
    (maven.syncedAt === null || maven.stale) &&
    mavenPomAtPath(maven.projects, root, path)
  )
    await syncTool("maven");
}

/** Add as Maven Project (project view) and the banner above an unlinked `pom.xml`. */
export function registerUnlinkedPom(): () => void {
  // The tree builds a fresh context after the bounded menu preparation.
  // Keep the probe on its own selection so a late result cannot replace a newer one.
  type Folder = { root: string; dir: string; pom: string | null };
  let folder: Folder | null = null;
  const disposers = [
    registerEditorBanner({ id: "maven.unlinkedPom", order: 20, useBanner: useUnlinkedPomBanner }),
    registerActions([
      {
        id: "maven.loadFolder",
        title: "Load Maven Project",
        category: "Maven",
        icon: "maven-project",
        hidden: true,
        when: "projectOpen && !workspaceOpen",
        run: async ({ arg }) => {
          const target = arg as { root?: unknown; path?: unknown } | undefined;
          if (typeof target?.root === "string" && typeof target.path === "string")
            await loadFolder(target.root, target.path);
        },
      },
      {
        id: "maven.addFileAsProject",
        title: "Add as Maven Project",
        category: "Maven",
        icon: "plus",
        hidden: true,
        when: "projectOpen && !workspaceOpen",
        run: async ({ arg }) => {
          const path = (arg as { path?: unknown } | undefined)?.path;
          if (typeof path === "string") await addPomAsProject(path);
        },
      },
    ]),
    registerMenuGroup({
      id: "maven.addFileAsProject",
      menus: ["projectView"],
      order: 30,
      prepare: async (_menu, { paths, dirs }) => {
        folder = null;
        const dir = paths.length === 1 && dirs?.[0] ? paths[0] : null;
        if (!dir) return;
        const root = folderRoot();
        if (!root) return;
        const { model } = useBuild.getState();
        const path = `${dir.replace(/\/$/, "")}/pom.xml`;
        if (model?.maven?.syncedAt != null && mavenPomAtPath(model.maven.projects, root, path)) return;
        const selection: Folder = { root, dir, pom: null };
        folder = selection;
        if ((await call(commands.fsEntryKind(path))) === "file") selection.pom = path;
      },
      items: (_menu, { paths, dirs }) => {
        if (dirs?.[0]) {
          if (paths.length !== 1 || folder?.dir !== paths[0] || !folder?.pom) return [];
          const { root, pom } = folder;
          if (folderRoot() !== root) return [];
          return [
            { kind: "action", action: "maven.loadFolder", arg: { root, path: pom }, label: "Load Maven Project" },
          ];
        }
        const path = paths.length === 1 && !dirs?.[0] ? paths[0]! : null;
        if (!path || !unlinkedPom(path)) return [];
        return [{ kind: "action", action: "maven.addFileAsProject", arg: { path }, label: "Add as Maven Project" }];
      },
    }),
  ];
  return () => disposers.forEach((d) => d());
}
