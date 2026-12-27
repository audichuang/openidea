/**
 * ClipCode / snip-sync clipboard transfer: copies files, changes, commits or a
 * pull request's changes as the text ClipCode (IntelliJ, VS Code) and snip-sync
 * restore, and pastes such text back after a preview. The payload is built and
 * applied by the backend (`ide-clip`); this module owns the clipboard and the UI.
 */
import { useMemo, useState } from "react";
import clsx from "clsx";
import type {
  ClipBranchRestore,
  ClipBranchSeries,
  ClipCopyResult,
  ClipCopySource,
  ClipPasteFile,
  ClipPastePreview,
  ClipPasteRemap,
  ClipPasteResult,
  ClipScanNode,
  ClipLog,
  ClipText,
  Commit,
  RequestId,
} from "@/bindings";
import { hasDesktopClipboard, readClipboardText } from "@/platform/clipboard";
import { tx } from "@/platform/i18n";
import { call, commands, IpcError, isTauri, nextRequestId } from "@/platform/ipc";
import { loadSettings, useProject } from "@/platform/project";
import { hasInvokeRoute } from "@/platform/tauriCore";
import { workflowSettings, type ClipCodeSettingsValid } from "@/platform/workflowSettings";
import { registerActions, type Action } from "@/platform/actions";
import { Button, Checkbox, Dialog, Icon, ProgressBar, T, Tree } from "@/ui";
import { copyText } from "@/ui/selectableText";
import { editorService, notifications, registerMenuGroup } from "@/workbench/contributions";
import type { GraphLogRange } from "@/workbench/gitGraphBridge";
import { confirmDialog, openDialog, promptText } from "./dialogs";
import type { LogChange } from "./logChanges";
import { logOptions } from "./logOptions";
import { useGitLog } from "./logStore";
import { commitRepo } from "./multiRoot";
import { commitsArg } from "./historyActions";
import { baseName } from "./model";
import { runOp, saveAll } from "./ops";
import { refreshNow, useVcs } from "./store";
import { compressionSummary } from "./clipCompression";
import { ClipPastePane } from "./ClipPastePane";
import { CheckMark } from "./ClipCheckMark";
import { openCommitPicker, openCopyPicker, type ConfirmedPick } from "./ClipCopyPicker";
import { askDestination, chosenFolder } from "./ClipDestinationDialog";
import {
  askNonText,
  errorLineText,
  formatBytes,
  isCorruptRow,
  isUnchanged,
  needsCopyConfirm,
  pasteRowNote,
  pasteRowTitle,
  replayFileNote,
  resolveNonText,
  namedSkips,
  nothingCopiedWhy,
  skipReasonText,
} from "./clipNonText";
import { NameText, PathText } from "./PathText";
import { buildPasteTree, fileKey, filesUnder, rowKey, type PasteNode } from "./clipPasteTree";
import styles from "./clip.module.css";

const grouped = (n: number) => n.toLocaleString("en-US");

/**
 * The ClipCode plugins' copy notification: what was copied and skipped, then the
 * clipboard's chars · lines · words · ~tokens; a warning from 1,000,000 tokens and an
 * error from 2,000,000 (pasting that much into a chat model fails).
 */
function notifyCopied(r: ClipCopyResult, included = false) {
  const parts: string[] = [];
  if (r.mode === "commits") {
    const { commits, files } = r;
    parts.push(tx`${commits} commits copied (${files} files).`);
    if (r.skipped) {
      const skipped = r.skipped;
      parts.push(tx`Not copied (non-text files, not UTF-8 or a symlink): ${skipped}.`);
    }
  } else {
    const files = r.files;
    if (r.skippedSize) {
      const skipped = r.skippedSize;
      parts.push(tx`${files} files copied (${skipped} skipped: size exceeded).`);
    } else parts.push(tx`${files} files copied.`);
    if (r.nonTextCopied) {
      const carried = r.nonTextCopied;
      parts.push(tx`Non-text files copied as Base64: ${carried}.`);
    }
    if (r.skippedUnreadable) {
      const skipped = r.skippedUnreadable;
      // After Include no non-text file was left out for being non-text, so only unreadable ones remain.
      parts.push(included ? tx`Unreadable: ${skipped}.` : tx`Skipped (non-text file or unreadable): ${skipped}.`);
    }
    if (r.skippedUnportable) {
      const skipped = r.skippedUnportable;
      parts.push(tx`Name not portable: ${skipped}.`);
    }
    if (r.skippedSymlinkDirs) {
      const skipped = r.skippedSymlinkDirs;
      parts.push(tx`Symlinked folder not followed: ${skipped}.`);
    }
  }
  const [chars, lines, words, tokens] = [r.chars, r.lines, r.words, r.tokens].map(grouped);
  let body = tx`${chars} chars · ${lines} lines · ${words} words · ~${tokens} tokens.`;
  const level = r.tokens >= 2_000_000 ? "error" : r.tokens >= 1_000_000 ? "warning" : "info";
  if (level === "error") body += ` ${tx("Over 2,000,000 tokens.")}`;
  else if (level === "warning") body += ` ${tx("Over 1,000,000 tokens.")}`;
  if (r.mode !== "commits") body += namedSkips(r);
  if (!r.notify && level === "info") return;
  notifications().notify({ group: "clipcode", level, title: parts.join(" "), body });
}

/** Longer text without a compression estimate does not pass through the window either. */
const HOLD_LOG_OVER = 1024 * 1024;
/** Only this computer's own backend can put a text it holds on this computer's clipboard. */
const holdOver = (length: number) => (hasDesktopClipboard() && !hasInvokeRoute() ? length : null);

type Clip = Pick<ClipText, "text" | "held">;
type Keep = <C extends Clip>(copied: Promise<C>) => Promise<C>;

/** Runs a copy; the texts the backend holds for it (each `keep`) are freed however it ends. */
async function withHeld<T>(copy: (keep: Keep) => Promise<T>): Promise<T> {
  const held: number[] = [];
  try {
    return await copy(async (copied) => {
      const clip = await copied;
      if (clip.held != null) held.push(clip.held);
      return clip;
    });
  } finally {
    if (held.length) void commands.clipCopyDiscard(held).catch(() => {});
  }
}

const logClip = async (log: Promise<ClipLog>): Promise<Clip> => {
  const copied = await log;
  return typeof copied === "string" ? { text: copied, held: null } : { text: "", held: copied.held };
};

/** Puts `parts` on the clipboard as one text. */
async function writeClip(parts: readonly Clip[]) {
  if (parts.every((p) => p.held == null)) await copyText(parts.map((p) => p.text).join(""));
  else await call(commands.clipboardWriteClip(parts.map(({ text, held }) => ({ text, held }))));
}

// A dismissed preview must not open later or replace the user's clipboard.
async function preparing<T>(title: string, start: (request: () => RequestId) => Promise<T>): Promise<T | null> {
  let discarded = false;
  let running: RequestId | undefined;
  // Called once per step of the work, so a discarded copy does not start its next one.
  const work = start(() => {
    if (discarded) throw new Error("discarded");
    return (running = nextRequestId());
  });
  let close: (() => void) | undefined;
  const timer = setTimeout(() => {
    close = openDialog((dismiss) => (
      <Dialog
        open
        title={title}
        width={420}
        onClose={() => {
          discarded = true;
          // What it still runs would hold up the next copy.
          if (running) void commands.cancelRequest(running).catch(() => {});
          dismiss();
        }}
        buttons={[{ label: "Discard result", role: "cancel" }]}
      >
        <ProgressBar aria-label={title} />
      </Dialog>
    ));
  }, 300);
  try {
    const result = await work;
    return discarded ? null : result;
  } catch (error) {
    if (discarded) return null;
    throw error;
  } finally {
    clearTimeout(timer);
    close?.();
  }
}

/**
 * The largest text estimated without being asked, so the cost stays bounded: Kanzi takes about 0.5 s of CPU per MB
 * and 600 MB of memory. A larger copy gets no estimate; the picker's Estimate compression measures any size.
 * Compared with UTF-16 length, so up to 24 MB of Chinese still gets the Brotli estimate (1.3 s).
 */
const AUTO_ESTIMATE_MAX = 8 * 1024 * 1024;
let latestCopy = 0;
async function reportCompression(text: string, id: number) {
  const body = await compressionSummary(text, false, { kanziMax: AUTO_ESTIMATE_MAX });
  if (id !== latestCopy) return;
  notifications().notify({
    group: "clipcode",
    key: "clipcode.compression",
    level: "info",
    title: tx("Compression estimate for copied text"),
    body,
  });
}

function notifyCopyFailed(e: unknown) {
  // A commit with no net file changes is not a failure (IntelliJ: information, clipboard untouched).
  if (e instanceof IpcError && e.data?.type === "noNetChanges") {
    notifications().notify({ group: "clipcode", level: "info", title: e.message });
    return;
  }
  notifications().notify({ group: "clipcode", level: "warning", title: "ClipCode copy failed", body: String(e) });
}

/** What was picked cannot change before it is copied: commits are immutable. */
const PICKED_FROM_COMMITS: ConfirmedPick = { files: Infinity, largest: Infinity };

/** Copies commits after the user picks among the files they touch; one file copies at once. */
export async function copyCommitsPicked(source: ClipCopySource & { paths?: string[] }): Promise<boolean> {
  let tree: ClipScanNode | null;
  try {
    tree = await preparing(tx("Reading the files of the commits…"), (request) =>
      call(commands.clipCopyScanCommits(request(), source)),
    );
  } catch (e) {
    notifyCopyFailed(e);
    return false;
  }
  if (!tree) return false;
  if (tree.files <= 1) return copyClip(source);
  const root = tree.path;
  // Everything ticked is the copy without a filter.
  const picked = await openCommitPicker(tree, (paths) => ({ ...source, paths: paths[0] === root ? [] : paths }));
  return picked ? copyClip(picked, PICKED_FROM_COMMITS) : false;
}

/**
 * Builds the payload for `source` and puts it on the clipboard, reporting what was copied. `confirmed`: what
 * the copy picker showed when Copy was pressed; a copy within it skips the large-copy confirm.
 */
export const copyClip = (source: ClipCopySource, confirmed: ConfirmedPick | null = null): Promise<boolean> =>
  withHeld((keep) => copyClipHeld(source, confirmed, keep));

async function copyClipHeld(source: ClipCopySource, confirmed: ConfirmedPick | null, keep: Keep): Promise<boolean> {
  const over = holdOver(AUTO_ESTIMATE_MAX);
  let result: ClipCopyResult;
  try {
    const prepared = await preparing(tx("Preparing clipboard text…"), (request) =>
      keep(call(commands.clipCopy(request(), source, "exclude", over))),
    );
    if (!prepared) return false;
    result = prepared;
  } catch (e) {
    notifyCopyFailed(e);
    return false;
  }
  const first = result;
  const chosen = await resolveNonText(result, askNonText, async () => {
    try {
      return await preparing(tx("Including non-text files…"), (request) =>
        keep(call(commands.clipCopy(request(), source, "include", over))),
      );
    } catch (e) {
      notifications().notify({ group: "clipcode", level: "warning", title: "ClipCode copy failed", body: String(e) });
      return null;
    }
  });
  if (!chosen) return false;
  result = chosen;
  // A files copy that kept no file is Nothing to copy, even when a size placeholder fills the text.
  if (result.files === 0 && (result.mode === "files" || (result.text === "" && result.held == null))) {
    // Not a failure: name what was refused (a symlinked folder, a non-portable name) so the user sees why.
    const named = (
      namedSkips(result) + (result.mode === "files" ? nothingCopiedWhy(result, source.kind === "files") : "")
    ).trim();
    notifications().notify({
      group: "clipcode",
      level: "warning",
      title: "Nothing to copy",
      body: named || undefined,
    });
    return false;
  }
  // A folder copied whole is walked again: what appeared since the picker is confirmed like any copy.
  const seen =
    confirmed != null && result.files <= confirmed.files && (result.largestFileBytes ?? 0) <= confirmed.largest;
  if (!seen && needsCopyConfirm(result)) {
    const files = result.files;
    const largest = formatBytes(result.largestFileBytes);
    const ok = await confirmDialog({
      title: "Copy large selection?",
      message: tx`Files to copy: ${files}, largest file: ${largest}. Copy to the clipboard?`,
      okLabel: "Copy",
    });
    if (!ok) return false;
  }
  try {
    await writeClip([result]);
  } catch (e) {
    notifications().notify({
      group: "clipcode",
      level: "warning",
      title: "Cannot access the clipboard",
      body: String(e),
    });
    return false;
  }
  notifyCopied(result, result !== first);
  const id = ++latestCopy;
  if (result.notify && isTauri() && result.text.length && result.text.length <= AUTO_ESTIMATE_MAX) {
    void reportCompression(result.text, id).catch(() => {
      if (id === latestCopy)
        notifications().notify({ group: "clipcode", level: "warning", title: tx("Compression estimate unavailable") });
    });
  }
  return true;
}

const repoOf = (c: Commit) => commitRepo(c) ?? useVcs.getState().repo ?? useVcs.getState().root ?? "";

/**
 * The loaded log's `parents` are not the commits' real ones: No Merges and the date filter hide
 * commits and rewrite the parents of the shown ones past them (like git's parent rewriting).
 */
function logRewritesParents(): boolean {
  const date = useGitLog.getState().filters.date;
  return logOptions().noMerges || date != null;
}

/**
 * True when `cs` (newest first) is one first-parent chain: each commit's first parent is the
 * next one. Never true while the log rewrites parents, since an unselected commit may sit between.
 */
export function isFirstParentChain(cs: readonly Commit[]): boolean {
  if (logRewritesParents()) return false;
  return cs.every((c, i) => i === cs.length - 1 || c.parents[0] === cs[i + 1]!.id);
}

/**
 * Copy Full Source of commits (newest first): one commit's files; a contiguous first-parent
 * chain as the range from the oldest commit's parent (the empty tree for a root commit); any
 * other selection as the union of what each selected commit changed, so unselected commits
 * in between are left out.
 */
export function commitFilesSource(cs: readonly Commit[], paths: string[] = []): ClipCopySource | null {
  if (!cs.length) return null;
  const repo = repoOf(cs[0]!);
  const tip = cs[0]!.id;
  if (cs.length === 1) return { kind: "commitFiles", repo, rev: tip, paths };
  if (!isFirstParentChain(cs)) return { kind: "commitList", repo, revs: cs.map((c) => c.id), paths };
  const base = cs[cs.length - 1]!.parents[0];
  return base ? { kind: "range", repo, base, tip, paths } : { kind: "rootRange", repo, tip, paths };
}

/** Copy Commits: the selection (newest first) as a replayable commit payload. */
export function commitsSource(cs: readonly Commit[]): ClipCopySource | null {
  if (!cs.length) return null;
  return { kind: "commits", repo: repoOf(cs[0]!), tip: cs[0]!.id, selected: cs.map((c) => c.id) };
}

/** Nothing is said of a copy the user discarded. */
const LOG_COPIED = (copied: boolean) => (copied ? "Log and diff copied to the clipboard" : "");

/**
 * Copy Log and Diff: the selection (newest first) as `git show` text, oldest first, so a merge reads
 * as git prints it (its parents, a combined diff). Plain text for reading, not a ClipCode payload.
 */
export async function copyCommitsLog(cs: readonly Commit[]) {
  if (!cs.length) return;
  await runOp(
    tx("Copy log and diff"),
    () =>
      withHeld(async (keep) => {
        const oldestFirst = [...cs].reverse();
        const over = holdOver(HOLD_LOG_OVER);
        const texts = await preparing(tx("Preparing clipboard text…"), async (request) => {
          const texts: Clip[] = [];
          for (const repo of new Set(oldestFirst.map(repoOf))) {
            const ids = oldestFirst.filter((c) => repoOf(c) === repo).map((c) => c.id);
            // oxlint-disable-next-line no-await-in-loop -- each already uses several threads
            texts.push(await keep(logClip(call(commands.clipCopyCommitsLog(request(), repo, ids, over)))));
          }
          return texts;
        });
        if (!texts) return false;
        await writeClip(texts.flatMap((clip, i) => (i ? [{ text: "\n", held: null }, clip] : [clip])));
        return true;
      }),
    { success: LOG_COPIED, refresh: false },
  );
}

/**
 * Copy Log and Diff of pull requests: every commit message, then one diff, per repository. Several
 * repositories each start with a line naming the repository and what goes where.
 */
export async function copyRangesLog(ranges: readonly GraphLogRange[]): Promise<boolean> {
  const short = (ref: string) => ref.replace(/^refs\/(heads|remotes|tags)\//, "");
  const done = await runOp(
    tx("Copy log and diff"),
    () =>
      withHeld(async (keep) => {
        const over = holdOver(HOLD_LOG_OVER);
        const parts = await preparing(tx("Preparing clipboard text…"), async (request) => {
          const parts: Clip[] = [];
          for (const { repo, base, head, tip } of ranges) {
            // oxlint-disable-next-line no-await-in-loop -- each already uses several threads
            const clip = await keep(logClip(call(commands.clipCopyRangeLog(request(), repo, base, tip, over))));
            const title = `===== ${baseName(repo)} (${short(head)} -> ${short(base)}) =====`;
            if (ranges.length > 1) parts.push({ text: `${parts.length ? "\n" : ""}${title}\n\n`, held: null });
            parts.push(clip);
          }
          return parts;
        });
        if (!parts) return false;
        await writeClip(parts);
        return true;
      }),
    { success: LOG_COPIED, refresh: false },
  );
  return done ?? false;
}

/** The Git Log changes browser's files (their commit selection given), as Copy Full Source. */
export function logChangesSource(commits: readonly Commit[], changes: readonly LogChange[]): ClipCopySource | null {
  const root = changes[0]?.repo ?? (commits[0] ? repoOf(commits[0]) : "");
  const paths = changes.map((c) => `${root}/${c.path}`);
  return commitFilesSource(commits, paths);
}

// ---------------------------------------------------------------------------
// Paste

/**
 * Where a paste lands: files resolve from the project root (as ClipCode's PasteAndRestoreFilesAction,
 * and copies are spelled relative to it), commits replay into the selected repository.
 */
export interface PasteTarget {
  dest: string | null;
  repo: string | null;
}

export const pasteTarget = (): PasteTarget => ({
  dest: useProject.getState().project?.root ?? null,
  repo: currentRepoPath() || null,
});

/** The first line of `git format-patch` text: a commit id and a date that is always the same. */
export const isBranchSeries = (text: string) => /^From [0-9a-f]{40,64} Mon Sep 17 00:00:00 2001\r?(\n|$)/.test(text);

/** The folder a paste starts in, relative to the destination root, and the remaps that put it there. */
interface PasteStart {
  folder: string;
  remaps: [string, string][];
}

/**
 * ClipCode: Paste and Restore Files — previews the clipboard payload, then writes what is confirmed.
 * Invoked on a `folder`, the preview opens with the files moved there, as Move All To would.
 */
export async function pasteClip(target: PasteTarget = pasteTarget(), folder: string | null = null) {
  const text = await readClipboardText();
  if (!text.trim()) {
    notifications().notify({ group: "clipcode", level: "info", title: "The clipboard is empty" });
    return;
  }
  if (isBranchSeries(text)) return pasteBranchSeries(text);
  // Save dirty editors first: the preview snapshots the targets' freshness, and the blur autosave
  // when the dialog takes focus would otherwise change them and fail Restore's revalidation.
  await saveAll();
  let start: PasteStart | undefined;
  let planned: ClipPastePreview | null = null;
  const preview = await preparing(tx("Preparing paste preview…"), async () => {
    const atRoot = await loadPreview(text, target, false, []);
    const to = folder && target.dest ? chosenFolder(folder, target.dest) : null;
    planned = atRoot;
    if (!atRoot || !to || !target.dest) return atRoot;
    const remaps = folderRemaps(atRoot.files, to, target.dest);
    start = { folder: remaps.length ? to : "", remaps };
    if (!remaps.length) return atRoot;
    const moved = await loadPreview(text, target, false, asRemaps(remaps));
    planned = moved ?? atRoot;
    return moved;
  });
  if (!preview) {
    // Discarded while it was being prepared, or planning it in the folder failed.
    if (planned) discardPreview(planned);
    return;
  }
  openDialog((close) => (
    <PastePreviewDialog text={text} target={target} initial={preview} start={start} onClose={close} />
  ));
}

/** A row across previews: a write stays one when its target appears or vanishes; roots sharing a path stay apart. */
const refreshKey = (f: ClipPasteFile) => `${f.action === "delete" ? "delete" : "write"}:${f.target ?? f.path}`;

/** An entry across destinations. The backend names no source for a deletion, only its place. */
const entryKey = (f: ClipPasteFile) =>
  f.action === "delete" ? `delete:${f.target ?? f.path}` : `write:${f.source ?? f.path}`;

const asRemaps = (entries: Iterable<[string, string]>): ClipPasteRemap[] =>
  [...entries].map(([from, to]) => ({ from, to }));

/** Releases a preview that will not be applied: the backend holds its files until then. */
const discardPreview = (p: ClipPastePreview) => void call(commands.clipPasteDiscard(p.id)).catch(() => {});

async function loadPreview(
  text: string,
  target: PasteTarget,
  adjust: boolean,
  remaps: ClipPasteRemap[],
  quiet = false,
): Promise<ClipPastePreview | null> {
  try {
    return await call(
      commands.clipPastePreview(text, target.dest, target.repo, adjust, [...useVcs.getState().roots], remaps),
    );
  } catch (e) {
    if (!quiet)
      notifications().notify({ group: "clipcode", level: "warning", title: "Nothing to paste", body: String(e) });
    return null;
  }
}

export function reportPaste(r: ClipPasteResult, commits: boolean) {
  const created = r.commits.length;
  const title = commits
    ? tx`${created} commits created`
    : tx`Restored: ${r.created} created, ${r.overwritten} overwritten, ${r.deleted} deleted, ${r.skipped} skipped`;
  const lines = [
    ...r.notCreated.map((c) => {
      const [number, subject, reason] = [c.number, c.subject, skipReasonText(c.reason)];
      return tx`Commit ${number} (${subject}) not created: ${reason}`;
    }),
    ...r.errors.map(errorLineText),
  ];
  if (r.unchanged) {
    const unchanged = r.unchanged;
    lines.push(tx`Non-text files already identical, left unchanged: ${unchanged}.`);
  }
  if (r.corruptNonText.length) {
    const shown = r.corruptNonText.slice(0, 3).join(", ");
    const count = r.corruptNonText.length;
    lines.push(tx`Corrupt non-text files skipped (${count}): ${shown}`);
  }
  const failed = !!(r.errors.length || r.notCreated.length || r.corruptNonText.length);
  notifications().notify({
    group: "clipcode",
    level: failed ? "warning" : "info",
    // The title is the same as a full success's: muting that one must not drop the failures too.
    userInitiated: failed,
    suppressGroupAction: failed ? false : undefined,
    title,
    body: lines.length ? lines.join("\n") : undefined,
  });
}

/**
 * Sent, but the web connection ended before the answer (the web bridge's two reasons). A remote host's
 * "Lost the connection to …" is left out: it also covers requests that were never sent.
 */
const LOST_ANSWER = /^(Connection to OpenIDEA server closed|Session opened in another browser tab)$/;

/** Reports an answer lost with the connection; false for any other error. The backend may have done all of it. */
function reportLostAnswer(e: unknown, commits: boolean): boolean {
  if (!(e instanceof IpcError && LOST_ANSWER.test(e.message))) return false;
  notifications().notify({
    group: "clipcode",
    level: "warning",
    userInitiated: true,
    title: "Paste result unknown",
    body: commits
      ? tx("The connection was lost before the result arrived. Check the Git log for the commits before pasting again.")
      : tx("The connection was lost before the result arrived. Check the files before pasting again."),
  });
  return true;
}

/** Whether a Markdown code block encloses the whole payload: its closing fence can then end up in the last file. */
export function wrappedInFence(text: string): boolean {
  const body = text.trim();
  return body.startsWith("```") && /^\s*`{3,}$/.test(body.slice(body.lastIndexOf("\n") + 1)) && body.includes("\n");
}

function movedFrom(path: string): string {
  return tx`from ${path}`;
}

const ACTION_LABEL: Record<string, string> = {
  create: "Create",
  overwrite: "Overwrite",
  delete: "Delete",
  skip: "Skip",
};

/**
 * Rows on until chosen otherwise: new files, deletions and unchanged targets (never overwrites). Once a
 * destination was changed, deletions are off too: they stay where the payload put them. `declined` holds the
 * payload entries (`entryKey`) turned off by hand, which stay off wherever they go; a deletion that moved cannot
 * be told apart, so one turned off keeps them all off.
 */
const defaultChecks = (files: readonly ClipPasteFile[], moved: boolean, declined: readonly string[] = []) => {
  const off = new Set(declined);
  const deletions = !moved && !declined.some((k) => k.startsWith("delete:"));
  return new Set(
    files
      .filter((f) => f.action === "create" || (f.action === "delete" && deletions) || isUnchanged(f))
      .filter((f) => !off.has(entryKey(f)))
      .map((f) => rowKey(f.action, f.index)),
  );
};

/**
 * The remaps that put the whole paste under `to` (relative to the destination root): each entry keeps its path
 * below `from`, the folder the paste was moved to before (`""` at first). Deletions stay, and so does a path
 * that climbs: the backend refuses the whole paste for one.
 */
export function remapsAll(files: readonly ClipPasteFile[], from: string, to: string): [string, string][] {
  return files.flatMap((f): [string, string][] => {
    if (!f.source || f.action === "delete" || f.reason === "ALREADY_ABSENT") return [];
    if (f.path.split(/[\\/]/).includes("..")) return [];
    const rest = from && f.path.startsWith(`${from}/`) ? f.path.slice(from.length + 1) : f.path;
    return [[f.source, to ? `${to}/${rest}` : rest]];
  });
}

/**
 * The remaps of a paste invoked on `folder` of `root`: none when the whole payload lands inside it already.
 * A file of another project root shows its path in that root, so its label comes from the payload's spelling.
 */
export function folderRemaps(files: readonly ClipPasteFile[], folder: string, root: string): [string, string][] {
  const spelled = files.map((f) => {
    const source = f.source?.replace(/\\/g, "/").replace(/^(\.\/)+/, "");
    return source?.endsWith(`/${f.path}`) && !isFilesystemPath(source) ? { ...f, path: source } : f;
  });
  const below = (path: string) => !!chosenFolder(path, `${root}/${folder}`);
  const movable = spelled.filter((f) => remapsAll([f], "", folder).length > 0);
  // An ambiguous row (such as a deletion two roots could take) lands nowhere, so it decides only when alone.
  const decided = movable.filter((f) => f.reason !== "AMBIGUOUS_PATH");
  const named = (f: ClipPasteFile) => below(`${root}/${f.path}`);
  if (!(decided.length ? decided : movable).every(named)) return remapsAll(movable, "", folder);
  const inside = movable.filter(named);
  // Already spelled inside the folder: they move only when one would land in another root, all to one spelling.
  if (!inside.some((f) => (f.target ? !below(f.target) : f.reason === "AMBIGUOUS_PATH"))) return [];
  return remapsAll(
    inside.map((f) => ({ ...f, path: f.path.slice(folder.length + 1) })),
    "",
    folder,
  );
}

/** Folders open, and the first file to restore selected, so the pane shows something at once. */
function initialSelection(files: readonly ClipPasteFile[]): string | null {
  const first = files.find((f) => f.action !== "skip") ?? files[0];
  return first ? fileKey(first) : null;
}

function folderKeys(nodes: readonly PasteNode[]): string[] {
  return nodes.flatMap((n) => (n.children ? [n.key, ...folderKeys(n.children)] : []));
}

export function PastePreviewDialog({
  text,
  target,
  initial,
  start,
  onClose,
}: {
  text: string;
  target: PasteTarget;
  initial: ClipPastePreview;
  /** Set when invoked on a folder, and already applied to `initial`: deletions then start off. */
  start?: PasteStart;
  onClose: () => void;
}) {
  const [preview, setPreview] = useState(initial);
  // Overwrites are off until chosen, as in ClipCode; new files and deletions are on.
  const [checked, setChecked] = useState<Set<string>>(() => defaultChecks(initial.files, !!start));
  // Payload entry → destination path (Move All To, or the folder the paste was invoked on).
  const [remaps, setRemaps] = useState<ReadonlyMap<string, string>>(() => new Map(start?.remaps));
  // The folder the whole paste was put in, relative to the destination root.
  const [base, setBase] = useState(start?.folder ?? "");
  const [allowOverwrite, setAllowOverwrite] = useState(false);
  const [busy, setBusy] = useState<"preview" | "apply" | null>(null);
  const tree = useMemo(() => buildPasteTree(preview.files), [preview.files]);
  const [selectedKey, setSelectedKey] = useState(() => initialSelection(initial.files));
  const selectedFile = preview.files.find((f) => fileKey(f) === selectedKey) ?? null;
  const [declined, setDeclined] = useState<ReadonlySet<string>>(new Set());
  const tick = (files: readonly ClipPasteFile[], on: boolean) => {
    const set = (keys: ReadonlySet<string>, changed: string[], add: boolean) => {
      const next = new Set(keys);
      for (const k of changed) {
        if (add) next.add(k);
        else next.delete(k);
      }
      return next;
    };
    const rows = files.filter((f) => f.action !== "skip");
    setChecked((s) =>
      set(
        s,
        rows.map((f) => rowKey(f.action, f.index)),
        on,
      ),
    );
    setDeclined((s) => set(s, files.map(entryKey), !on));
  };
  const toggleFiles = (files: readonly ClipPasteFile[]) =>
    tick(files, !files.every((f) => f.action === "skip" || checked.has(rowKey(f.action, f.index))));
  const commits = preview.mode === "commits";
  const fenced = useMemo(() => wrappedInFence(text), [text]);
  // An identical non-text target is left untouched: it is no overwrite and needs no permission.
  const overwrites = preview.files.filter((f) => f.action === "overwrite" && !isUnchanged(f));
  const overwriteKeys = overwrites.map((f) => rowKey(f.action, f.index));
  const overwriteCount = overwriteKeys.length;
  const existing = preview.commits.reduce((n, c) => n + c.files.filter((f) => f.overwrites).length, 0);

  /** `kept`: after a refused Restore, the rows (`refreshKey`) the user had checked. */
  const replan = async (
    on: boolean,
    nextRemaps: ReadonlyMap<string, string>,
    kept?: ReadonlySet<string>,
  ): Promise<boolean> => {
    // Restore stays off until the new plan is shown: the old one must not be applied meanwhile.
    setBusy("preview");
    const next = await loadPreview(text, target, on, asRemaps(nextRemaps), !!kept);
    setBusy(null);
    if (!next) return false;
    setPreview(next);
    setRemaps(nextRemaps);
    // An adjusted paste already sits in the suggestion's folder: Move All To moves it from there.
    if (nextRemaps.size === 0) setBase(next.adjusted ? (next.suggestionFolder ?? "") : "");
    setSelectedKey(initialSelection(next.files));
    // After a refused Restore only creates still checked at the same target stay checked; the rest is chosen again.
    const checks = kept
      ? new Set(
          next.files
            .filter((f) => f.action === "create" && kept.has(refreshKey(f)))
            .map((f) => rowKey(f.action, f.index)),
        )
      : defaultChecks(next.files, !!start || nextRemaps.size > 0 || (on && remaps.size > 0), [...declined]);
    if (kept) setAllowOverwrite(false);
    setChecked(checks);
    return true;
  };
  // The suggestion replaces a chosen folder: remaps win over it, so ticking it would move only the deletions.
  const adjust = (on: boolean) => replan(on, on ? new Map() : remaps);

  const moveAll = async () => {
    const to = await askDestination(preview.destination, base);
    if (to == null) return;
    const next = new Map(remapsAll(preview.files, base, to));
    if (next.size === 0) return;
    if (await replan(preview.adjusted, next)) setBase(to);
  };

  const apply = async () => {
    setBusy("apply");
    try {
      const creates = preview.files.filter((f) => f.action === "create" || f.action === "overwrite");
      const deletes = preview.files.filter((f) => f.action === "delete");
      const result = await call(
        commands.clipPasteApply({
          id: preview.id,
          overwrite: creates
            .filter((f) => f.action === "overwrite" && checked.has(rowKey(f.action, f.index)))
            .map((f) => f.index),
          uncheckedCreates: creates.filter((f) => !checked.has(rowKey(f.action, f.index))).map((f) => f.index),
          uncheckedDeletes: deletes.filter((f) => !checked.has(rowKey(f.action, f.index))).map((f) => f.index),
          overwriteExisting: allowOverwrite,
        }),
      );
      reportPaste(result, commits);
      onClose();
      void refreshNow();
    } catch (e) {
      // A fresh preview would offer to create the same commits again.
      if (reportLostAnswer(e, commits)) {
        onClose();
        return;
      }
      // The backend drops the preview whatever failed: preview again so Restore works without pasting again.
      const kept = new Set(
        preview.files.filter((f) => f.action !== "skip" && checked.has(rowKey(f.action, f.index))).map(refreshKey),
      );
      const refreshed = await replan(preview.adjusted, remaps, kept);
      // Refused because the destination (a file, HEAD, the branch or the index) changed after the preview.
      const stale = e instanceof IpcError && /^stale (source|destination) in /.test(e.message);
      notifications().notify(
        refreshed && stale
          ? {
              group: "clipcode",
              level: "warning",
              title: "The target files changed on disk. The preview was refreshed.",
              body: e.message,
            }
          : { group: "clipcode", level: "error", title: "Paste failed", body: String(e) },
      );
      if (!refreshed) onClose();
    }
  };

  const actionable = commits
    ? preview.commits.length > 0 && (!existing || allowOverwrite)
    : preview.files.some((f) => f.action !== "skip" && checked.has(rowKey(f.action, f.index)));

  return (
    <Dialog
      open
      title={commits ? "Paste Commits" : "Paste and Restore Files"}
      onClose={() => {
        if (busy) return;
        discardPreview(preview);
        onClose();
      }}
      width={commits ? 720 : 960}
      resizable="both"
      buttons={[
        {
          label: commits ? "Replay Commits" : "Restore",
          role: "default",
          disabled: !!busy || !actionable,
          onClick: () => void apply(),
        },
        { label: "Cancel", role: "cancel", disabled: !!busy },
      ]}
      footerStart={
        busy ? (
          <div role="status">
            {busy === "apply" ? tx("Applying changes…") : tx("Preparing paste preview…")}
            <ProgressBar />
          </div>
        ) : commits ? (
          existing ? (
            <Checkbox
              checked={allowOverwrite}
              onChange={setAllowOverwrite}
              label={tx`Overwrite ${existing} existing files`}
            />
          ) : undefined
        ) : (
          <>
            {overwriteKeys.length > 0 && (
              <Checkbox
                checked={overwriteKeys.every((k) => checked.has(k))}
                disabled={!!busy}
                onChange={(on) => tick(overwrites, on)}
                label={tx`Overwrite all ${overwriteCount} existing files`}
              />
            )}
            {preview.suggestion && (
              <Checkbox
                checked={preview.adjusted}
                disabled={!!busy}
                onChange={(v) => void adjust(v)}
                label={tx`Restore under ${preview.suggestion}`}
              />
            )}
            <Button
              size="small"
              disabled={!!busy || !preview.files.some((f) => f.source && f.action !== "delete")}
              onClick={() => void moveAll()}
            >
              Move All To…
            </Button>
            {remaps.size > 0 && (
              <Button size="small" disabled={!!busy} onClick={() => void replan(preview.adjusted, new Map())}>
                Reset Destinations
              </Button>
            )}
          </>
        )
      }
    >
      <div className={clsx(styles.body, !commits && styles.bodyTall)}>
        <div className={styles.destination}>
          <T>Destination:</T>{" "}
          <span className={styles.path}>
            {base ? `${preview.destination.replace(/[\\/]+$/, "")}/${base}` : preview.destination}
          </span>
        </div>
        {fenced && !commits && (
          <div className={clsx(styles.warn, styles.previewNote)} role="note">
            {tx(
              "The copied text is wrapped in a Markdown code block. Its closing ``` may end up in the last file: check that file.",
            )}
          </div>
        )}
        {commits ? (
          <div className={styles.list} role="list" aria-label={tx("Commits")}>
            {preview.commits.map((c, i) => (
              <div key={`${c.authorDate}\n${c.authorEmail}\n${c.message}`} className={styles.commit} role="listitem">
                <div className={styles.subject}>
                  {i + 1}. {c.message.split("\n")[0]}
                  {c.refused && <span className={styles.refused}>{tx`refused: ${c.refused}`}</span>}
                </div>
                <div className={styles.meta}>
                  {c.authorName} &lt;{c.authorEmail}&gt; · {c.authorDate}
                </div>
                {c.files.map((f) => (
                  <div key={f.path} className={styles.file}>
                    {f.reason === "CORRUPT_NON_TEXT" ? (
                      <span className={styles.badge} data-action="corrupt" title={tx("Corrupt non-text file")}>
                        {tx("Corrupt")}
                      </span>
                    ) : (
                      <span className={styles.badge} data-change={f.change}>
                        {f.change}
                      </span>
                    )}
                    <PathText path={f.oldPath ? `${f.oldPath} → ${f.path}` : f.path} />
                    {f.overwrites && <span className={styles.note}>{tx("overwrites")}</span>}
                    {replayFileNote(f) && <span className={styles.note}>{replayFileNote(f)}</span>}
                  </div>
                ))}
              </div>
            ))}
          </div>
        ) : (
          <div className={styles.split}>
            <div className={styles.treePane}>
              <Tree<PasteNode>
                // Expansion is only a default: a new preview's folders would start closed.
                key={preview.id}
                roots={tree}
                getKey={(n) => n.key}
                getLabel={(n) => n.name}
                getChildren={(n) => n.children}
                isExpandable={(n) => !!n.children}
                defaultExpanded={folderKeys(tree)}
                selected={new Set(selectedKey ? [selectedKey] : [])}
                onSelectionChange={(_, lead) => {
                  if (lead?.file) setSelectedKey(lead.key);
                }}
                aria-label={tx("Files")}
                renderNode={(n) => {
                  const files = filesUnder(n);
                  const keys = files.filter((f) => f.action !== "skip").map((f) => rowKey(f.action, f.index));
                  const on = keys.filter((k) => checked.has(k)).length;
                  return (
                    <span className={styles.nodeRow}>
                      <span className={styles.nodeMain}>
                        <CheckMark
                          checked={keys.length > 0 && on === keys.length}
                          indeterminate={on > 0 && on < keys.length}
                          disabled={!!busy || keys.length === 0}
                          label={n.file ? tx`Restore ${n.file.path}` : tx`Restore the files in ${n.name}`}
                          onToggle={() => toggleFiles(files)}
                        />
                        <span
                          className={styles.nodeName}
                          data-action={n.file?.action}
                          title={
                            n.file && isCorruptRow(n.file) ? `${n.file.path}\n${pasteRowTitle(n.file)}` : n.file?.path
                          }
                        >
                          <NameText name={n.name} />
                        </span>
                        {n.file?.source && remaps.has(n.file.source) && (
                          <span
                            className={styles.movedMark}
                            title={movedFrom(n.file.source)}
                            aria-label={movedFrom(n.file.source)}
                            role="img"
                          >
                            <Icon name="arrow-right" size={12} />
                          </span>
                        )}
                      </span>
                      {n.file ? (
                        isCorruptRow(n.file) ? (
                          <span
                            className={styles.badge}
                            data-action="corrupt"
                            title={pasteRowTitle(n.file) ?? undefined}
                          >
                            {tx("Corrupt")}
                          </span>
                        ) : (
                          <span
                            className={styles.badge}
                            data-action={isUnchanged(n.file) ? "unchanged" : n.file.action}
                          >
                            {tx(isUnchanged(n.file) ? "Unchanged" : (ACTION_LABEL[n.file.action] ?? n.file.action))}
                          </span>
                        )
                      ) : (
                        <span className={styles.count}>{files.length}</span>
                      )}
                      {n.file?.source && remaps.has(n.file.source) && (
                        <span className={styles.nodeNote} title={n.file.source}>
                          {movedFrom(n.file.source)}
                        </span>
                      )}
                      {n.file && pasteRowNote(n.file) && (
                        <span className={styles.nodeNote} title={pasteRowTitle(n.file) ?? undefined}>
                          {pasteRowNote(n.file)}
                        </span>
                      )}
                    </span>
                  );
                }}
              />
            </div>
            <ClipPastePane previewId={preview.id} file={selectedFile} />
          </div>
        )}
      </div>
    </Dialog>
  );
}

// ---------------------------------------------------------------------------
// Branch series (ClipCode for VS Code)

const currentRepoPath = () => useVcs.getState().repo ?? useVcs.getState().root ?? "";

/** What the copied commits do not carry as they were. */
function branchCopyNotes({ cut, lossy, flattened, squashed }: ClipBranchSeries): string[] {
  const named = (ids: string[]) => ids.slice(0, 5).join(", ") + (ids.length > 5 ? "…" : "");
  const [cutIds, lossyIds] = [named(cut), named(lossy)];
  return [
    flattened ? tx("Merges become a straight line of commits when restored; the final files are the same.") : "",
    squashed
      ? tx(
          "The commits do not apply one after another, so each merge was copied as one commit with everything it merged.",
        )
      : "",
    cut.length
      ? tx`Other tools cut the message of ${cutIds} at a line such as “---”, and may apply a patch it quotes. OpenIDEA restores it whole.`
      : "",
    lossy.length ? tx`The message of ${lossyIds} is not UTF-8 text; unreadable characters were replaced.` : "",
  ].filter(Boolean);
}

/** What the text did not say about itself, so parts of it may be missing. */
export function branchRestoreNotes({ maybeMissing, openEnd, unnumbered }: ClipBranchRestore): string[] {
  const [first, missing] = [maybeMissing + 1, maybeMissing];
  return [
    missing
      ? tx`The commits are numbered from ${first}. If the text was part of a longer series, the ${missing} commits before were not restored.`
      : "",
    openEnd
      ? tx(
          "Nothing in the text marks where its last commit ends, so a cut there does not show. Compare the last commit with its source.",
        )
      : "",
    unnumbered ? tx("The commits are not numbered, so the text does not say how many there should be.") : "",
  ].filter(Boolean);
}

/** Copy Branch Commits: `branch` since its fork point from main / master / develop… (or its entire history). */
export async function copyBranchSeries(branch: string, full: boolean) {
  try {
    const r = await withHeld(async (keep) => {
      const over = holdOver(HOLD_LOG_OVER);
      const series = await keep(call(commands.clipCopyBranchSeries(currentRepoPath(), branch, null, full, over)));
      await writeClip([series]);
      return series;
    });
    const { commits } = r;
    const base = r.base?.slice(0, 8);
    notifications().notify({
      group: "clipcode",
      level: "info",
      title: base
        ? tx`Copied ${commits} commits from ${branch}. Restoring needs commit ${base} on the other side.`
        : tx`Copied ${commits} commits from ${branch}, self-contained: restores into any repository.`,
      body: branchCopyNotes(r).join("\n") || undefined,
    });
  } catch (e) {
    notifications().notify({
      group: "clipcode",
      level: "warning",
      title: "Nothing copied",
      body: String(e),
      actions: full ? undefined : [{ label: "Copy Entire History", run: () => void copyBranchSeries(branch, true) }],
    });
  }
}

/** Paste Branch Commits: restores the clipboard's mbox as a new branch (`git am --3way`). */
async function pasteBranchSeries(text: string) {
  const name = await promptText({
    title: "Paste Branch Commits",
    label: "New branch name",
    okLabel: "Restore",
  });
  if (!name?.value.trim()) return;
  const restore = async (onHead: boolean): Promise<void> => {
    try {
      const r = await call(commands.clipPasteBranchSeries(currentRepoPath(), text, name.value.trim(), onHead));
      const { branch, commits } = r;
      notifications().notify({
        group: "clipcode",
        // One patch has no number, so that alone is no reason to worry.
        level: r.maybeMissing || r.openEnd ? "warning" : "info",
        title: tx`Restored ${commits} commits as the branch ${branch}.`,
        body: branchRestoreNotes(r).join("\n") || undefined,
      });
      void refreshNow();
    } catch (e) {
      if (reportLostAnswer(e, true)) return;
      const message = String(e);
      if (!onHead && message.includes("not in this repository")) {
        const ok = await confirmDialog({
          title: "Base Commit Missing",
          message,
          okLabel: "Try on Current HEAD",
        });
        if (ok) return restore(true);
        return;
      }
      notifications().notify({
        group: "clipcode",
        level: "error",
        title: "Paste Branch Commits failed",
        body: message,
      });
    }
  };
  await restore(false);
}

// ---------------------------------------------------------------------------
// Ignore When Copying

/**
 * ClipCode: Ignore When Copying (IntelliJ): adds (or re-enables) an exclude path rule
 * per selected path, project-relative when inside the project, and switches the
 * exclude rules on (include rules off when filtering was off), as the plugin does.
 */
export function withIgnoredPaths(
  c: ClipCodeSettingsValid,
  paths: readonly string[],
  root: string | null,
): ClipCodeSettingsValid {
  const rules = [...c.filterRules];
  for (const path of paths) {
    const value = root && path.startsWith(`${root}/`) ? path.slice(root.length + 1) : path;
    const at = rules.findIndex((r) => r.type === "PATH" && r.action === "EXCLUDE" && r.value === value);
    if (at >= 0) rules[at] = { ...rules[at]!, enabled: true };
    else rules.push({ type: "PATH", action: "EXCLUDE", value, enabled: true });
  }
  return {
    ...c,
    useFilters: true,
    useExcludeFilters: true,
    useIncludeFilters: c.useFilters ? c.useIncludeFilters : false,
    filterRules: rules,
  };
}

async function ignorePaths(paths: readonly string[]) {
  const root = useProject.getState().project?.root ?? null;
  const next = withIgnoredPaths(workflowSettings().vcs.clipCode, paths, root);
  await call(commands.settingsSet("project", "vcs.clipCode", JSON.stringify(next)));
  await loadSettings();
  const count = paths.length;
  notifications().notify({
    group: "clipcode",
    level: "info",
    title: tx`Ignored ${count} selected paths when copying with ClipCode.`,
  });
}

// ---------------------------------------------------------------------------
// Actions

const VCS = "vcsAvailable && !gitDisabled";

/** Paths an action got as its argument: a path or a list of them. */
function pathsArg(arg: unknown): string[] {
  if (typeof arg === "string") return [arg];
  if (Array.isArray(arg)) return arg.filter((p): p is string => typeof p === "string");
  return [];
}

/** Local filesystem paths only: not `jdt://` or other virtual documents. */
function isFilesystemPath(p: string): boolean {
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
        const source = commitFilesSource(commitsArg(arg));
        if (source) void copyCommitsPicked(source);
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
        const source = a && logChangesSource(a.commits, a.changes);
        if (source) void copyClip(source);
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
        const source = commitsSource(commitsArg(arg));
        if (source) void copyCommitsPicked(source);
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
      run: ({ arg }) => void pasteClip(pasteTarget(), typeof arg === "string" ? arg : null),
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
