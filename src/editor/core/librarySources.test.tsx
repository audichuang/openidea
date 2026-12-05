import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { executeAction } from "@/platform/actions";
import { emitLocalIdeEvent } from "@/platform/ipc";
import { useProject } from "@/platform/project";
import type { EditorService } from "@/workbench/contributions";
import * as contributions from "@/workbench/contributions";
import { invalidateVirtualDocument } from "@/platform/virtualDocs";
import { resetLibraryOriginsForTests } from "@/platform/libraryOrigin";
import { registerLibrarySourcesActions } from "./librarySources";
import { JavaLibraryBanner, VirtualBanner } from "./view/Banner";

const ipc = vi.hoisted(() => ({
  support: vi.fn(),
  sources: vi.fn(),
  cancel: vi.fn(),
  choose: vi.fn(),
  origin: vi.fn(),
}));
vi.mock("@/platform/ipc", async (original) => ({
  ...(await original<typeof import("@/platform/ipc")>()),
  isTauri: () => true,
  commands: {
    lspCanDownloadSources: ipc.support,
    lspLibrarySources: ipc.sources,
    lspLibrarySourceOrigin: ipc.origin,
    cancelRequest: ipc.cancel,
  },
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: ipc.choose }));
vi.mock("@/platform/virtualDocs", async (original) => ({
  ...(await original<typeof import("@/platform/virtualDocs")>()),
  invalidateVirtualDocument: vi.fn(),
}));

const path = "jdt://contents/lib-1.jar/p/Lib.class?=demo/escaped-jar-path";
let active = path;
let openPaths = [path];
const openFile = vi.fn(async (p: string) => {
  active = p;
});
const closePath = vi.fn(async () => true);
let off: () => void;

beforeEach(() => {
  ipc.support.mockResolvedValue({ status: "ok", data: true });
  ipc.origin.mockResolvedValue({ status: "ok", data: null });
  ipc.cancel.mockResolvedValue(undefined);
  active = path;
  openPaths = [path];
  resetLibraryOriginsForTests();
  useProject.setState({ project: { root: "/p", trusted: true } as never });
  vi.spyOn(contributions, "maybeEditorService").mockReturnValue({
    activePath: () => active,
    activeCursor: () => ({ path: active, line: 8, col: 12 }),
    openPaths: () => openPaths,
    openFile,
    closePath,
  } as unknown as EditorService);
  off = registerLibrarySourcesActions();
});

afterEach(() => {
  off();
  resetLibraryOriginsForTests();
  useProject.setState({ project: null });
  vi.restoreAllMocks();
  vi.clearAllMocks();
});

const banner = (uri = path, decompiled = true) =>
  render(<VirtualBanner path={uri} decompiled={decompiled} description="lib-1.jar" />);

it("downloads with progress, cancellation and the declaration position, then replaces the decompiled tab", async () => {
  let finish!: (value: unknown) => void;
  ipc.sources.mockImplementation(
    () =>
      new Promise((resolve) => {
        finish = resolve;
      }),
  );
  banner();
  fireEvent.click(await screen.findByRole("button", { name: "Download Sources" }));
  await waitFor(() => expect(ipc.sources).toHaveBeenCalled());
  expect(screen.getByText("Loading library sources…")).toBeTruthy();
  const request = ipc.sources.mock.calls[0]![0];
  expect(ipc.sources).toHaveBeenCalledWith(request, path, { line: 8, col: 12 }, null);
  fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  await waitFor(() => expect(ipc.cancel).toHaveBeenCalledWith(request));
  const source = "jar:file:///m2/lib-1-sources.jar!/p/Lib.java";
  await act(async () => finish({ status: "ok", data: { path: source, range: { start: { line: 24, col: 5 } } } }));
  await waitFor(() => expect(openFile).toHaveBeenCalledWith(source, { selection: { line: 24, col: 5 } }));
  expect(closePath).toHaveBeenCalledWith(path);
  expect(invalidateVirtualDocument).toHaveBeenCalledWith(path);
});

it("keeps the decompiled view and offers a retry when sources do not exist", async () => {
  ipc.sources.mockResolvedValue({ status: "ok", data: null });
  banner();
  fireEvent.click(await screen.findByRole("button", { name: "Download Sources" }));
  expect(await screen.findByText("Sources not found")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Download Sources" })).toBeTruthy();
  expect(openFile).not.toHaveBeenCalled();
});

it("shows download errors and clears progress", async () => {
  const notify = vi.fn();
  vi.spyOn(contributions, "notifications").mockReturnValue({ notify } as never);
  ipc.sources.mockResolvedValue({ status: "error", error: { kind: "unavailable", message: "repository offline" } });
  banner();
  fireEvent.click(await screen.findByRole("button", { name: "Download Sources" }));
  expect(await screen.findByText("Cannot load library sources")).toBeTruthy();
  expect(notify).toHaveBeenCalledWith(expect.objectContaining({ body: expect.stringContaining("repository offline") }));
  expect(screen.queryByText("Loading library sources…")).toBeNull();
});

it("does not offer JVM actions on source or assembly documents", () => {
  const first = banner("jdt://contents/lib.jar/p/Lib.class", false);
  expect(screen.queryByRole("button")).toBeNull();
  first.unmount();
  banner("csharp:/p/App.csproj/decompiled/Lib.cs");
  expect(screen.queryByRole("button")).toBeNull();
  expect(ipc.support).not.toHaveBeenCalled();
});

it("chooses an archive for a library without a supported download", async () => {
  ipc.support.mockResolvedValue({ status: "ok", data: false });
  ipc.choose.mockResolvedValue("/tmp/library-sources.zip");
  ipc.sources.mockResolvedValue({ status: "ok", data: null });
  banner();
  fireEvent.click(screen.getByRole("button", { name: "Choose Sources…" }));
  await waitFor(() =>
    expect(ipc.sources).toHaveBeenCalledWith(
      expect.any(Number),
      path,
      { line: 8, col: 12 },
      "/tmp/library-sources.zip",
    ),
  );
  expect(screen.queryByRole("button", { name: "Download Sources" })).toBeNull();
});

it("cancels on project change and ignores the previous project's result", async () => {
  let finish!: (value: unknown) => void;
  ipc.sources.mockImplementation(
    () =>
      new Promise((resolve) => {
        finish = resolve;
      }),
  );
  const running = executeAction("editor.downloadSources", path);
  await waitFor(() => expect(ipc.sources).toHaveBeenCalled());
  act(() => useProject.setState({ project: null }));
  expect(ipc.cancel).toHaveBeenCalled();
  finish({ status: "ok", data: null });
  await running;
  expect(openFile).not.toHaveBeenCalled();
});

it("shows the decompiled banner for a java-analyzer stub, downloads in place, and clears the banner", async () => {
  const stubPath = "/cache/java-analyzer/sources/stubs/0123456789abcdef/org/apache/commons/lang3/StringUtils.java";
  active = stubPath;
  openPaths = [stubPath];
  let decompiled = true;
  ipc.origin.mockImplementation(async () => ({
    status: "ok",
    data: decompiled
      ? {
          archive: "/m2/org/apache/commons/commons-lang3/3.20.0/commons-lang3-3.20.0.jar",
          entry: "org/apache/commons/lang3/StringUtils.class",
          binaryArchive: null,
          decompiled: true,
        }
      : {
          archive: "/m2/org/apache/commons/commons-lang3/3.20.0/commons-lang3-3.20.0-sources.jar",
          entry: "org/apache/commons/lang3/StringUtils.java",
          binaryArchive: "/m2/org/apache/commons/commons-lang3/3.20.0/commons-lang3-3.20.0.jar",
          decompiled: false,
        },
  }));
  ipc.sources.mockImplementation(async () => {
    decompiled = false;
    return { status: "ok", data: { path: stubPath, range: { start: { line: 42, col: 4 } } } };
  });

  render(<JavaLibraryBanner path={stubPath} />);
  expect(await screen.findByRole("status")).toBeTruthy();
  expect(screen.getByText("Decompiled .class file: sources are not available.")).toBeTruthy();
  expect(screen.getByTitle("commons-lang3-3.20.0.jar")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Choose Sources…" })).toBeTruthy();

  fireEvent.click(await screen.findByRole("button", { name: "Download Sources" }));
  await waitFor(() => expect(openFile).toHaveBeenCalledWith(stubPath, { selection: { line: 42, col: 4 } }));
  // In-place stub replacement must NOT close the tab.
  expect(closePath).not.toHaveBeenCalled();
  // Banner clears once sourceOrigin reports decompiled === false.
  await waitFor(() => expect(screen.queryByRole("status")).toBeNull());
});

it("offers Choose Sources on a java-analyzer stub even when Maven download is unavailable", async () => {
  const stubPath = "/cache/java-analyzer/sources/stubs/fedcba9876543210/com/example/Lib.java";
  active = stubPath;
  openPaths = [stubPath];
  ipc.support.mockResolvedValue({ status: "ok", data: false });
  ipc.origin.mockResolvedValue({
    status: "ok",
    data: {
      archive: "/gradle/caches/files-2.1/com.example/lib/1.0/hash/lib-1.0.jar",
      entry: "com/example/Lib.class",
      binaryArchive: null,
      decompiled: true,
    },
  });
  ipc.choose.mockResolvedValue("/downloads/lib-1.0-sources.jar");
  ipc.sources.mockResolvedValue({ status: "ok", data: null });

  render(<JavaLibraryBanner path={stubPath} />);
  const chooseBtn = await screen.findByRole("button", { name: "Choose Sources…" });
  expect(screen.queryByRole("button", { name: "Download Sources" })).toBeNull();
  fireEvent.click(chooseBtn);
  await waitFor(() =>
    expect(ipc.sources).toHaveBeenCalledWith(
      expect.any(Number),
      stubPath,
      { line: 8, col: 12 },
      "/downloads/lib-1.0-sources.jar",
    ),
  );
  expect(await screen.findByText("Sources not found")).toBeTruthy();
});

it("hides JavaLibraryBanner for project files and non-decompiled java-analyzer sources", async () => {
  const { rerender } = render(<JavaLibraryBanner path="/p/src/Main.java" />);
  expect(screen.queryByRole("status")).toBeNull();
  expect(ipc.origin).not.toHaveBeenCalled();

  const srcPath = "/cache/java-analyzer/sources/src/0123456789abcdef/org/demo/Foo.java";
  ipc.origin.mockResolvedValue({
    status: "ok",
    data: {
      archive: "/m2/demo-1.0-sources.jar",
      entry: "org/demo/Foo.java",
      binaryArchive: "/m2/demo-1.0.jar",
      decompiled: false,
    },
  });
  rerender(<JavaLibraryBanner path={srcPath} />);
  await waitFor(() => expect(ipc.origin).toHaveBeenCalledWith(srcPath));
  expect(screen.queryByRole("status")).toBeNull();
});

it("re-queries negative origin cache when a language server becomes ready or restarts", async () => {
  const stubPath = "/cache/java-analyzer/sources/stubs/1111222233334444/org/demo/Startup.java";
  active = stubPath;
  openPaths = [stubPath];
  const decompiledOrigin = {
    archive: "/m2/demo-1.0.jar",
    entry: "org/demo/Startup.class",
    binaryArchive: null,
    decompiled: true,
  };
  // Cold start: server is not ready yet, so the initial lookup returns null.
  ipc.origin.mockResolvedValueOnce({ status: "ok", data: null });
  render(<JavaLibraryBanner path={stubPath} />);
  await waitFor(() => expect(ipc.origin).toHaveBeenCalledTimes(1));
  expect(screen.queryByRole("status")).toBeNull();

  // Server becomes ready: negative cache clears and the banner appears.
  ipc.origin.mockResolvedValueOnce({ status: "ok", data: decompiledOrigin });
  act(() => {
    emitLocalIdeEvent({ type: "languageServer", server: 1, name: "java-analyzer", status: "ready", message: null });
  });
  expect(await screen.findByRole("status")).toBeTruthy();
  expect(screen.getByTitle("demo-1.0.jar")).toBeTruthy();
  expect(ipc.origin).toHaveBeenCalledTimes(2);
});

it("re-queries negative origin cache after a server restart (e.g. upgrading from 0.3.13)", async () => {
  const stubPath = "/cache/java-analyzer/sources/stubs/5555666677778888/org/demo/Upgraded.java";
  active = stubPath;
  openPaths = [stubPath];
  // Old server (0.3.13) is already ready and does not advertise sourceOrigin -> null.
  act(() => {
    emitLocalIdeEvent({ type: "languageServer", server: 2, name: "java-analyzer", status: "ready", message: null });
  });
  ipc.origin.mockResolvedValue({ status: "ok", data: null });
  render(<JavaLibraryBanner path={stubPath} />);
  await waitFor(() => expect(ipc.origin).toHaveBeenCalledTimes(1));
  expect(screen.queryByRole("status")).toBeNull();

  // Normal busy -> ready transition on the same already-ready server does not spam re-queries.
  act(() => {
    emitLocalIdeEvent({ type: "languageServer", server: 2, name: "java-analyzer", status: "busy", message: null });
    emitLocalIdeEvent({ type: "languageServer", server: 2, name: "java-analyzer", status: "ready", message: null });
  });
  expect(ipc.origin).toHaveBeenCalledTimes(1);

  // Restarting (upgraded to 0.3.14) clears negative results when the new run becomes ready.
  ipc.origin.mockResolvedValue({
    status: "ok",
    data: {
      archive: "/m2/upgraded-1.0.jar",
      entry: "org/demo/Upgraded.class",
      binaryArchive: null,
      decompiled: true,
    },
  });
  act(() => {
    emitLocalIdeEvent({ type: "languageServer", server: 2, name: "java-analyzer", status: "stopped", message: null });
    emitLocalIdeEvent({ type: "languageServer", server: 2, name: "java-analyzer", status: "starting", message: null });
    emitLocalIdeEvent({ type: "languageServer", server: 2, name: "java-analyzer", status: "ready", message: null });
  });
  expect(await screen.findByRole("status")).toBeTruthy();
  expect(screen.getByTitle("upgraded-1.0.jar")).toBeTruthy();
  expect(ipc.origin).toHaveBeenCalledTimes(2);
});

it("evicts negative origin cache when a tab closes so reopening it re-queries", async () => {
  const stubPath = "/cache/java-analyzer/sources/stubs/9999aaaabbbbcccc/org/demo/Reopened.java";
  active = stubPath;
  openPaths = [stubPath];
  ipc.origin.mockResolvedValueOnce({ status: "ok", data: null });
  const first = render(<JavaLibraryBanner path={stubPath} />);
  await waitFor(() => expect(ipc.origin).toHaveBeenCalledTimes(1));
  expect(screen.queryByRole("status")).toBeNull();

  // Closing the tab unmounts all consumers and evicts the negative entry.
  first.unmount();

  // Reopening the tab re-queries and displays the banner once the server answers.
  ipc.origin.mockResolvedValueOnce({
    status: "ok",
    data: {
      archive: "/m2/reopened-1.0.jar",
      entry: "org/demo/Reopened.class",
      binaryArchive: null,
      decompiled: true,
    },
  });
  render(<JavaLibraryBanner path={stubPath} />);
  expect(await screen.findByRole("status")).toBeTruthy();
  expect(screen.getByTitle("reopened-1.0.jar")).toBeTruthy();
  expect(ipc.origin).toHaveBeenCalledTimes(2);
});

it("shows the decompiled notice for JDK 8 rt.jar without Download or Choose Sources buttons", async () => {
  const stubPath = "/cache/java-analyzer/sources/stubs/jdk8rtjar1234567/java/lang/String.java";
  active = stubPath;
  openPaths = [stubPath];
  ipc.origin.mockResolvedValue({
    status: "ok",
    data: {
      archive: "/jdk8/jre/lib/rt.jar",
      entry: "java/lang/String.class",
      binaryArchive: null,
      decompiled: true,
    },
  });
  render(<JavaLibraryBanner path={stubPath} />);
  expect(await screen.findByRole("status")).toBeTruthy();
  expect(screen.getByText("Decompiled .class file: sources are not available.")).toBeTruthy();
  expect(screen.getByTitle("rt.jar")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Download Sources" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Choose Sources…" })).toBeNull();
  expect(ipc.support).not.toHaveBeenCalled();
});
