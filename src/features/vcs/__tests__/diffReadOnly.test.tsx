import { beforeEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { Text } from "@codemirror/state";
import type { EditorInput } from "@/workbench/contributions";
import type { FileStatus } from "@/bindings";
import { ContextMenuHost } from "@/ui";

let working = "a\nB\nc\n";
/** In the app a revision's document is read-only; an editable one shows what `data.readOnly` alone blocks. */
let headReadOnly = true;
const HEAD = "a\nb\nc\n";

vi.mock("@/platform/ipc", async (importOriginal) => {
  const real = await importOriginal<typeof import("@/platform/ipc")>();
  return {
    ...real,
    commands: {
      ...real.commands,
      fsProbe: () => Promise.resolve({ status: "ok", data: { size: 3, binary: false, tooLarge: false } }),
      vcsFileAt: () => Promise.resolve({ status: "ok", data: HEAD }),
      fsReadText: () => Promise.resolve({ status: "ok", data: working }),
      vcsDiffHunks: () =>
        Promise.resolve([{ kind: "modified", start: 1, lines: 1, oldStart: 1, oldLines: 1, oldText: "b\n" }]),
    },
  };
});

vi.mock("@/editor/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/editor/api")>()),
  // The HEAD side attaches a revision document, not the file's.
  attachDocument: (path: string) => {
    const text = () => (path === "/p/a.ts" ? working : HEAD);
    return Promise.resolve({
      path,
      text,
      contents: () => Text.of(text().split("\n")),
      lineEnding: () => "\n",
      readOnly: path !== "/p/a.ts" && headReadOnly,
      // Attachment API of upstream v0.1.51's DiffEditor.
      subscribeReadOnly: () => () => {},
      subscribeExternalChanges: () => () => {},
      extension: [],
      context: () => ({
        doc: 1,
        path,
        language: "plaintext",
        uiMode: null,
        readOnly: path !== "/p/a.ts" && headReadOnly,
      }),
      save: () => Promise.resolve(),
      release: () => {},
    });
  },
}));

import { DiffEditor } from "../DiffEditor";
import { useCommit } from "../commitStore";
import { useVcs } from "../store";

const file: FileStatus = { path: "/p/a.ts", relPath: "a.ts", staged: null, unstaged: "modified", renamedFrom: null };
const data = { path: "/p/a.ts", left: { type: "rev", rev: "HEAD" }, right: { type: "worktree" } };
const inputOf = (extra: object = {}) =>
  ({ kind: "diff", key: "diff:ro", data: { ...data, ...extra } }) as unknown as EditorInput;

beforeEach(() => {
  working = "a\nB\nc\n";
  headReadOnly = true;
  // Aligned panes put Revert Change in the left gutter without a hover.
  localStorage.setItem("openidea.vcs.diffOptions", JSON.stringify({ mode: "split", alignChanges: true }));
  useVcs.setState({
    root: "/p",
    roots: ["/p"],
    repo: "/p",
    available: true,
    status: [file],
    byPath: new Map([[file.path, file]]),
  });
});

// The first diff a test file renders takes 0.5–0.8 s on a CI runner, past waitFor's default 1 s on a busy
// one (#1218). The test timeout stays above the wait, so a miss still prints the DOM.
const loaded = { timeout: 10_000 };

const show = (extra?: object) =>
  render(
    <>
      <DiffEditor input={inputOf(extra)} />
      <ContextMenuHost />
    </>,
  );
/** The diff's own menu holds Stage since upstream PR 12343 took it off the toolbar. */
async function contextMenu(container: HTMLElement) {
  fireEvent.contextMenu(container.querySelector(".cm-merge-b .cm-content")!);
  return within(await screen.findByRole("menu", { name: "Context menu" }));
}

describe("DiffEditor readOnly preview", { timeout: 15_000 }, () => {
  it("control: a normal working-copy diff offers hunk inclusion, Revert and Stage", async () => {
    const { container } = show();
    await waitFor(() => expect(container.querySelector(".cm-include-hunk")).not.toBeNull(), loaded);
    expect(await screen.findByRole("button", { name: "Revert Change" })).toBeTruthy();
    expect(container.querySelector("[aria-label='Revert Change']")).not.toBeNull();
    const menu = await contextMenu(container);
    expect(menu.getByRole("menuitem", { name: "Stage Change (git add hunk)" })).toBeTruthy();
  });

  it("renders no inclusion checkbox, Revert, Stage or arrows, and leaves useCommit alone", async () => {
    headReadOnly = false;
    const before = useCommit.getState();
    const { container } = show({ readOnly: true });
    await waitFor(() => expect(container.querySelectorAll(".cm-editor").length).toBeGreaterThan(0), loaded);
    await new Promise((r) => setTimeout(r, 50));
    const menu = await contextMenu(container);
    expect(menu.getByRole("menuitem", { name: "Refresh" })).toBeTruthy();
    expect(menu.queryByRole("menuitem", { name: "Stage Change (git add hunk)" })).toBeNull();
    expect(container.querySelector(".cm-include-hunk")).toBeNull();
    expect(container.querySelector(".cm-include-gutter")).toBeNull();
    // By label: the gutters stay aria-hidden here, so a role query would miss a button in them.
    expect(container.querySelector("[aria-label='Revert Change']")).toBeNull();
    expect(container.querySelector("[aria-label='Stage Change (git add hunk)']")).toBeNull();
    expect(container.querySelector("[aria-label^='Apply change to the']")).toBeNull();
    expect(container.querySelector(".cm-diffArrow")).toBeNull();
    expect(screen.queryByRole("button", { name: /^Revert$/ })).toBeNull();
    expect(container.querySelector(".cm-content[contenteditable='true']")).toBeNull();
    expect(useCommit.getState()).toBe(before);
  });
});
