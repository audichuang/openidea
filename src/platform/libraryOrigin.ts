/**
 * Archive origin metadata for library files materialized on disk by java-analyzer
 * (`java-analyzer/sourceOrigin`): human-readable JAR / JDK module labels and a
 * reactive cache shared by editor banners, tabs and breadcrumbs.
 */
import { useEffect } from "react";
import { create } from "zustand";
import { call, commands, isTauri, onIdeEvent, type LibrarySourceOrigin, type ProjectInfo } from "./ipc";
import { isSameOrInside } from "./paths";
import { useProject } from "./project";
import { isUntitledUri, isVirtualUri } from "./virtualDocs";

function archiveBasename(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts.at(-1) ?? path;
}

function isJdkModularSrcZip(origin: LibrarySourceOrigin): boolean {
  return (
    /(^|[\\/])src\.zip$/i.test(origin.archive) &&
    !!origin.binaryArchive &&
    /(^|[\\/])(modules|ct\.sym)$/i.test(origin.binaryArchive)
  );
}

/**
 * Short human label for the archive behind a materialized Java library file:
 * `commons-lang3-3.20.0.jar` for dependency JARs (using the binary JAR when
 * sources are attached), `java.base` for JDK 9+ `src.zip`, `rt.jar` for JDK 8,
 * or the directory name for class-directory libraries.
 */
export function libraryArchiveLabel(origin: LibrarySourceOrigin): string {
  if (origin.binaryArchive && /\.jar$/i.test(origin.binaryArchive)) {
    return archiveBasename(origin.binaryArchive);
  }
  if (isJdkModularSrcZip(origin)) {
    const slash = origin.entry.indexOf("/");
    if (slash > 0) return origin.entry.slice(0, slash);
  }
  return archiveBasename(origin.archive);
}

/** Dot-separated package name derived from `origin.entry` ("" for default package). */
export function libraryPackageName(origin: LibrarySourceOrigin): string {
  const parts = origin.entry.split("/").filter(Boolean);
  if (parts.length <= 1) return "";
  parts.pop();
  if (isJdkModularSrcZip(origin) && parts.length > 0) parts.shift();
  return parts.join(".");
}

/** Human-readable container label, matching `virtualContainer`: `jar › package` or `module › package`. */
export function libraryOriginContainer(origin: LibrarySourceOrigin): string {
  return [libraryArchiveLabel(origin), libraryPackageName(origin)].filter(Boolean).join(" › ");
}

/** Multi-line tab tooltip for a materialized library file: container label, then its archive path. */
export function libraryOriginTooltip(origin: LibrarySourceOrigin): string {
  return [libraryOriginContainer(origin), origin.binaryArchive ?? origin.archive].filter(Boolean).join("\n");
}

const JDK_ARCHIVE = /(^|[\\/])(rt\.jar|ct\.sym|src\.zip|lib[\\/]modules)$/i;

/** Whether `java-analyzer/attachSources` can attach a sources archive for this stub. */
export function canAttachLibrarySources(origin: LibrarySourceOrigin): boolean {
  if (!origin.decompiled) return false;
  return !JDK_ARCHIVE.test(origin.archive) && !(origin.binaryArchive && JDK_ARCHIVE.test(origin.binaryArchive));
}

function isExternalJavaPath(path: string, project: ProjectInfo | null): boolean {
  if (!project || !path.endsWith(".java") || isVirtualUri(path) || isUntitledUri(path)) return false;
  const folders = project.workspace ? project.workspace.projects : [project.root];
  return !folders.some((root) => isSameOrInside(path, root));
}

interface OriginCacheState {
  projectRoot: string | null;
  version: number;
  entries: Record<string, LibrarySourceOrigin | null>;
}

export const useLibraryOrigins = create<OriginCacheState>(() => ({
  projectRoot: null,
  version: 0,
  entries: {},
}));

const inflight = new Map<string, Promise<void>>();
const subscribers = new Map<string, number>();
const readyServers = new Set<number>();

export type LibraryOriginInvalidation = "all" | "decompiled" | "missing";

/**
 * Drops cached origins so mounted views re-query the server:
 * - `"all"`: drop every entry
 * - `"decompiled"`: drop entries marked `decompiled: true`
 * - `"missing"`: drop negative (`null`) entries and any in-flight lookups
 */
export function invalidateLibraryOrigins(scope: LibraryOriginInvalidation = "all"): void {
  useLibraryOrigins.setState((s) => {
    if (scope === "all") {
      inflight.clear();
      return { version: s.version + 1, entries: {} };
    }
    let changed = false;
    const next: Record<string, LibrarySourceOrigin | null> = {};
    for (const [k, v] of Object.entries(s.entries)) {
      const drop = scope === "decompiled" ? !!v?.decompiled : v === null;
      if (drop) {
        changed = true;
      } else {
        next[k] = v;
      }
    }
    if (!changed && (scope !== "missing" || inflight.size === 0)) return s;
    inflight.clear();
    return { version: s.version + 1, entries: next };
  });
}

/**
 * Clears negative (`null`) origin entries whenever a language server becomes ready for the first
 * time or after a restart/crash (including cold start and upgrading java-analyzer from <= 0.3.13).
 */
export function subscribeLibraryOriginEvents(): () => void {
  const offStatus = onIdeEvent("languageServer", (e) => {
    if (e.status === "starting" || e.status === "stopped" || e.status === "crashed") {
      readyServers.delete(e.server);
      return;
    }
    if (e.status === "ready" && !readyServers.has(e.server)) {
      readyServers.add(e.server);
      invalidateLibraryOrigins("missing");
    }
  });
  const offRemoved = onIdeEvent("languageServerRemoved", (e) => {
    readyServers.delete(e.server);
  });
  return () => {
    offStatus();
    offRemoved();
    readyServers.clear();
  };
}

/** Clears cached origin state between unit tests. */
export function resetLibraryOriginsForTests(): void {
  inflight.clear();
  subscribers.clear();
  readyServers.clear();
  useLibraryOrigins.setState({ projectRoot: null, version: 0, entries: {} });
}

function fetchLibraryOrigin(path: string, project: ProjectInfo, version: number): void {
  if (!isTauri() || !commands.lspLibrarySourceOrigin) return;
  const key = `${project.root}\0${version}\0${path}`;
  if (inflight.has(key)) return;
  const promise = call(commands.lspLibrarySourceOrigin(path))
    .then(
      (origin) => origin,
      () => null,
    )
    .then((origin) => {
      const current = useLibraryOrigins.getState();
      if (current.projectRoot !== project.root || current.version !== version) return;
      if (origin === null && !subscribers.has(path)) return;
      useLibraryOrigins.setState({ entries: { ...current.entries, [path]: origin } });
    })
    .finally(() => {
      if (inflight.get(key) === promise) inflight.delete(key);
    });
  inflight.set(key, promise);
}

/**
 * Resolves `java-analyzer/sourceOrigin` for an external `.java` file opened in the editor.
 * Returns `null` immediately for project files, non-Java files, virtual URIs, and when no
 * running server reports an origin.
 */
export function useLibraryOrigin(path: string | null): LibrarySourceOrigin | null {
  const project = useProject((s) => s.project);
  const projectRoot = project?.root ?? null;
  const eligible = !!path && isExternalJavaPath(path, project);
  const version = useLibraryOrigins((s) => (s.projectRoot === projectRoot ? s.version : 0));
  const cached = useLibraryOrigins((s) =>
    eligible && s.projectRoot === projectRoot && Object.hasOwn(s.entries, path) ? s.entries[path] : undefined,
  );

  useEffect(() => {
    if (!eligible || !project || !path) return;
    subscribers.set(path, (subscribers.get(path) ?? 0) + 1);
    const state = useLibraryOrigins.getState();
    if (state.projectRoot !== project.root) {
      inflight.clear();
      useLibraryOrigins.setState({ projectRoot: project.root, version: 0, entries: {} });
      fetchLibraryOrigin(path, project, 0);
    } else if (!Object.hasOwn(state.entries, path)) {
      fetchLibraryOrigin(path, project, state.version);
    }
    return () => {
      const remaining = (subscribers.get(path) ?? 1) - 1;
      if (remaining > 0) {
        subscribers.set(path, remaining);
        return;
      }
      subscribers.delete(path);
      // Evict negative (`null`) entries once all views for this file unmount so reopening the tab
      // re-queries the server instead of staying stuck on a transient miss.
      const current = useLibraryOrigins.getState();
      if (current.projectRoot === project.root && current.entries[path] === null) {
        const next = { ...current.entries };
        delete next[path];
        useLibraryOrigins.setState({ entries: next });
      }
    };
  }, [eligible, project, path, version]);

  return eligible ? (cached ?? null) : null;
}
