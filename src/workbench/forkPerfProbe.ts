/**
 * The fork's hooks for its perf scenarios (`perf/forkScenarios.ts`), merged into `window.__openideaPerf`
 * by `installPerfProbe`; kept out of `perfProbe.ts` so upstream changes there merge cleanly.
 */
import { setContext } from "@/platform/context";
import { documentSynced, editorsFor } from "@/editor/api";
import { docBackend, type MemoryBackend } from "@/editor/core/backend";
import type {
  Branch,
  ChangedFile,
  Commit,
  FileMatches,
  HttpExchange,
  HttpHistoryEntry,
  LogQuery,
  SearchQuery,
  SearchSummary,
} from "@/bindings";
import { useProject } from "@/platform/project";
import { nextRequestId } from "@/platform/ipc";
import { editorService } from "./contributions";
import { gitGraphBridge, provideGitGraphBridge, type GitGraphBridge } from "./gitGraphBridge";

export interface ForkPerfProbe {
  /**
   * Answers the Git Graph PR view with `commits` generated commits between `main`
   * and `feature`. `0` commits removes it and restores the real bridge.
   */
  fakePrCommits(commits: number): void;
  /**
   * Answers the Git Graph PR view with `ahead` commits in `main..feature` and
   * `behind` commits in `feature..main`, supporting triggered vcs refreshes and
   * fetch-count stats. Both `0` removes it and restores the real bridge.
   */
  fakePrRefresh(ahead: number, behind: number): void;
  /** Bumps the fake PR bridge's vcs version (like a file save / git refresh). */
  triggerPrRefresh(): void;
  /** Fetch and refresh counters collected by `fakePrRefresh`. */
  prRefreshStats(): { logCalls: number; commitsFetched: number; countCalls: number; diffCalls: number };
  resetPrRefreshStats(): void;
  /**
   * Opens a Find tool window tab whose search streams `files` generated files
   * with `hitsPerFile` matching lines of about `lineLength` characters each, one
   * file per task as the backend's channel delivers them, at most 4 files a
   * millisecond (a backend that finds 4,000 files in about a second). Resolves
   * once the last file and the summary were delivered (or the search was cancelled).
   */
  fakeFindStream(files: number, hitsPerFile?: number, lineLength?: number): Promise<void>;
  /**
   * Adds one HTTP Client history entry whose response body is ~`bytes` of
   * generated `shape` text (single-line JSON, deeply nested JSON, XML or plain
   * text lines), ending in `last-item`. `0` bytes removes it.
   */
  fakeHttpResponse(shape: HttpBodyShape, bytes: number): void;
  /**
   * Opens an all-in-one diff of `files` generated files, answering the Git and file reads its
   * blocks make. By default builds mixed data: small edits between two revisions, every 25th
   * file binary (except the last), every 100th one of 2,000 lines, one of `bigLines` changed
   * lines, and editable working files half-way down and at the end. With `options.allEditable`,
   * every file is an editable working-tree `.ts` file seeded in the in-memory backend.
   */
  openCombinedDiffFixture(
    files: number,
    bigLines: number,
    options?: { allEditable?: boolean; lines?: number; tag?: string },
  ): Promise<{ first: string; big: string; editable: string; last: string; binary: string; paths: string[] }>;
  /** Whether a mounted editor handle exists for `path`. */
  hasEditor(path: string): boolean;
  /**
   * Appends `marker` to a mounted worktree diff editor for `path`, waits for sync, reads back
   * editor text and dirty state, then saves so the block can unmount cleanly and returns the
   * persisted backend text.
   */
  editAndSaveDiff(path: string, marker: string): Promise<{ text: string; unsaved: boolean; savedText: string }>;
  /** Whether a document of `path` shown in a view (an editor, a diff pane) has unsaved changes. */
  unsaved(path: string): boolean;
  /**
   * Loads `commits` synthetic commits directly into the active Git Log (bypassing
   * pagination) and routes detail/change commands so multi-selection details can
   * be measured at large scales. `0` removes the route.
   */
  fakeGitLogLoaded(commits: number): Promise<void>;
  /**
   * Installs a linear commit history of `commits` commits for interactive rebase
   * and returns the oldest commit (the target to rebase from). `0` removes it.
   */
  fakeInteractiveRebase(commits: number): Commit | null;
  /** Makes `commits` new commits on top of the fake Git Log's newest one, which hands them its refs. */
  fakeGitLogCommit(commits: number): void;
  /**
   * A Git Log of `total` commits on `lanes` long-lived branches that merge into each other (the
   * `graph-extreme` fixture's shape), the newest a merge on the checked-out branch that is not
   * made yet: `vcs_log` answers without it and `loaded` of its commits are put in the log at
   * once. `fakeGitLogMergeOnTop` then makes that merge, as a commit or a fetch would.
   */
  fakeGitLogBranches(total: number, lanes: number, loaded: number): Promise<void>;
  /** Makes the merge `fakeGitLogBranches` held back; its summary is `merge on top`. */
  fakeGitLogMergeOnTop(): void;
}

export type HttpBodyShape = "json" | "nested" | "xml" | "text";

/** The sample project the perf build opens (`registerDevSamples`). */
const PERF_ROOT = "/dev/acme-api";

/** ~`bytes` of response body text of `shape`; the last record is named `last-item`. */
function httpBody(shape: HttpBodyShape, bytes: number): string {
  const parts: string[] = [];
  let size = 0;
  const push = (s: string) => {
    parts.push(s);
    size += s.length;
  };
  const record = (i: number) =>
    `{"id":${i},"name":"item-${i}","price":${(i * 1.25).toFixed(2)},"tags":["a","b"],"owner":{"id":${i % 97},"active":${i % 2 === 0}}}`;
  switch (shape) {
    case "json":
      for (let i = 0; size < bytes; i++) push((i ? "," : "[") + record(i));
      return `${parts.join("")},{"name":"last-item"}]`;
    case "nested": {
      // Records 40 levels deep, side by side.
      const depth = 40;
      const open = Array.from({ length: depth }, (_, d) => `{"level${d}":`).join("");
      const close = "}".repeat(depth);
      for (let i = 0; size < bytes; i++) push(`${i ? "," : "["}${open}${record(i)}${close}`);
      return `${parts.join("")},{"name":"last-item"}]`;
    }
    case "xml":
      for (let i = 0; size < bytes; i++)
        push(
          `<item id="${i}"><name>item-${i}</name><price>${(i * 1.25).toFixed(2)}</price><tags><tag>a</tag></tags></item>`,
        );
      return `<root>${parts.join("")}<item><name>last-item</name></item></root>`;
    case "text":
      for (let i = 0; size < bytes; i++) push(`${i} INFO  order-service  processed order item-${i} in ${i % 50} ms\n`);
      return `${parts.join("")}last-item`;
  }
}

/** `lines` lines of a generated source file; `rev` changes every 7th line (all of them with `all`). */
function combinedSource(n: number, lines: number, rev: string, all = false): string {
  const out: string[] = [];
  for (let i = 0; i < lines; i++)
    out.push(
      all || i % 7 === 3
        ? `export const value${n}_${i} = compute("${rev}", ${i}); // ${rev}`
        : `export const value${n}_${i} = compute("base", ${i});`,
    );
  return out.join("\n");
}

type Route = (cmd: string, args: unknown) => Promise<unknown> | null;
/** The fake Git Log's history, newest first (`fakeGitLog`). */
let fakeLog: Commit[] = [];
/** `fakeGitLogBranches`' history without and with the merge made on top. */
let branchesLog: { before: Commit[]; after: Commit[]; merged: boolean } | null = null;

/**
 * Records the history `fakeGitLog` installed, for `fakeGitLogCommit`, after turning its newest
 * `longBranches` commits into tips of branches forked from its oldest ones.
 */
export function setFakeLog(commits: Commit[], longBranches: number) {
  fakeLog = commits;
  // Short merges alone miss the cost of several long-lived lanes crossing the same rows.
  for (let i = 0; i < longBranches; i++) {
    const tip = commits[i]!;
    const base = commits[commits.length - longBranches + i]!;
    tip.parents = [base.id];
    tip.refs = [`branch-${i}`];
  }
}

export function installForkPerfProbe(deps: {
  setRoute: (name: string, next: Route | null) => void;
  commit: (i: number, count: number) => Commit;
}): { methods: ForkPerfProbe; dispose: () => void } {
  const { setRoute, commit } = deps;
  let restorePrBridge: (() => void) | null = null;
  let bumpPrRefresh: (() => void) | null = null;
  let prStats = { logCalls: 0, commitsFetched: 0, countCalls: 0, diffCalls: 0 };
  const methods: ForkPerfProbe = {
    async fakeFindStream(files, hitsPerFile = 1, lineLength = 80) {
      // Dev / perf builds only: the harness needs a Find tab without a Tauri channel.
      const { openInFindWindow } = await import("@/features/search/find/windowStore");
      const filler = "x".repeat(Math.max(0, lineLength - 24));
      // Synthetic source lines as search reports them (code, not UI text).
      const lineText = (line: number) => `    val needle${line} = "${filler}"`;
      const file = (i: number): FileMatches => {
        const relPath = `src/module${i % 40}/pkg${i % 7}/Orders${i}.kt`;
        return {
          path: `/dev/acme-api/${relPath}`,
          relPath,
          matches: Array.from({ length: hitsPerFile }, (_, line) => ({
            line,
            text: lineText(line),
            ranges: [[8, 14]],
            textOffset: 0,
          })),
        };
      };
      const query: SearchQuery = {
        pattern: "needle",
        isRegex: false,
        caseSensitive: false,
        wholeWord: false,
        include: [],
        exclude: [],
        scope: { kind: "project" },
        maxMatches: 0,
      };
      await new Promise<void>((delivered) => {
        let cancelled = false;
        openInFindWindow(query, "needle", {
          deps: {
            validate: async () => {},
            nextRequestId,
            cancel: () => void (cancelled = true),
            start: (_request, _query, onFile) =>
              new Promise((resolve) => {
                // One message per file, each in its own task, like a Tauri channel.
                const port = new MessageChannel();
                const start = performance.now();
                let i = 0;
                const finish = (summary: SearchSummary | null) => {
                  port.port1.close();
                  resolve(summary);
                  delivered();
                };
                port.port1.onmessage = () => {
                  if (cancelled) return finish(null);
                  const wait = start + i / 4 - performance.now();
                  if (wait > 0) return void setTimeout(() => port.port2.postMessage(0), wait);
                  onFile(file(i++));
                  if (i < files) port.port2.postMessage(0);
                  else
                    finish({
                      files,
                      matches: files * hitsPerFile,
                      limitHit: false,
                      cancelled: false,
                      elapsedMs: 0,
                    });
                };
                port.port2.postMessage(0);
              }),
          },
        });
      });
    },
    async fakeGitLogLoaded(count) {
      if (!count) {
        setRoute("gitLogMultiSelect", null);
        return;
      }
      const commits = Array.from({ length: count }, (_, i) => {
        const base = commit(i, count);
        if (i % 3 !== 0) return base;
        const summary = `${base.summary} — adjust retry backoff, batching and validation across multiple lines`;
        return { ...base, summary, message: summary };
      });
      const sampleChanges = Array.from({ length: 5 }, (_, i) => ({
        path: `src/orders/OrderStep${i}.kt`,
        kind: i === 0 ? "added" : "modified",
        oldPath: null,
        before: i === 0 ? null : commits[count - 1]!.id,
        after: commits[0]!.id,
      }));
      setRoute("gitLogMultiSelect", (cmd, args) => {
        if (cmd === "vcs_commits_changes") return Promise.resolve(sampleChanges);
        if (cmd === "vcs_commit_files")
          return Promise.resolve([{ path: "src/orders/OrderService.kt", kind: "modified", oldPath: null }]);
        if (cmd === "vcs_log_details_batch") {
          const ids = (args as { commits?: string[] })?.commits ?? [];
          return Promise.resolve(
            ids.map((id) => ({
              message: ["Commit", id].join(" "),
              containingBranches: ["main"],
              signature: "N",
              signer: "",
              key: "",
              fingerprint: "",
            })),
          );
        }
        return null;
      });
      const [{ useGitLog }, { commitKey }] = await Promise.all([
        import("@/features/vcs/logStore"),
        import("@/features/vcs/multiRoot"),
      ]);
      const firstKey = commitKey(commits[0]!);
      useGitLog.setState({
        commits,
        done: true,
        loading: false,
        error: null,
        selected: firstKey,
        selection: [firstKey],
      });
    },
    fakeInteractiveRebase(count) {
      if (!count) {
        setRoute("interactiveRebase", null);
        setContext("vcsAvailable", false);
        return null;
      }
      const hex = (n: number) => n.toString(16).padStart(8, "0").padEnd(40, "a");
      const baseId = hex(0);
      // Oldest commit is index 0 in chronological order; git log returns newest first.
      const chronological: Commit[] = Array.from({ length: count }, (_, idx) => {
        const id = hex(idx + 1);
        const parent = idx === 0 ? baseId : hex(idx);
        const time = Date.UTC(2026, 10, 5) - (count - idx) * 60_000;
        const summary = `Commit ${idx}: update order pipeline step ${idx}`;
        return {
          id,
          shortId: id.slice(0, 8),
          parents: [parent],
          author: "Ada Lovelace",
          email: "ada@acme.dev",
          committer: "CI",
          committerEmail: "ci@acme.dev",
          timeMs: time,
          commitTimeMs: time,
          summary,
          message: summary,
          messageTruncated: false,
          refs: idx === count - 1 ? ["HEAD -> main"] : [],
        };
      });
      const history = [...chronological].reverse();
      setContext("vcsAvailable", true);
      setRoute("interactiveRebase", (cmd) => {
        if (cmd === "vcs_log") return Promise.resolve(history);
        if (cmd === "vcs_branch_info") {
          return Promise.resolve({
            head: "main",
            headCommit: history[0]!.id,
            upstream: null,
            ahead: count,
            behind: 0,
            operation: null,
          });
        }
        if (cmd === "vcs_roots" || cmd === "vcs_status" || cmd === "vcs_branches" || cmd === "vcs_stashes") {
          return Promise.resolve([]);
        }
        return null;
      });
      return chronological[0]!;
    },
    async fakeGitLogBranches(total, lanes, loaded) {
      const id = (n: number) => n.toString(16).padStart(40, "0");
      let seed = 11;
      const random = () => {
        seed = (seed + 0x6d2b79f5) >>> 0;
        let t = seed;
        t = Math.imul(t ^ (t >>> 15), t | 1);
        t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
        return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
      };
      // Oldest first, as `mk-batch-fixtures.py` makes them: a commit on a random branch, about
      // one in five also merging another branch's tip.
      const tips = new Map<string, number>();
      const made: Array<{ branch: string; parents: number[] }> = [];
      for (let i = 1; i <= total; i++) {
        const lane = i <= lanes ? (i - 1) % lanes : Math.floor(random() * lanes);
        const branch = lane ? `feature/${lane}` : "main";
        const parents = i > 1 ? [tips.get(branch) ?? 1] : [];
        const last = i === total;
        if (tips.size > 3 && i > lanes && (last || random() < 0.19)) {
          const others = [...tips.values()].filter((t) => !parents.includes(t));
          parents.push(others[Math.floor(random() * others.length)]!);
        }
        made.push({ branch, parents });
        tips.set(branch, i);
      }
      const moving = made[total - 1]!.branch;
      const toCommit = (i: number, refs: string[]): Commit => {
        const { branch, parents } = made[i - 1]!;
        const time = Date.UTC(2026, 10, 5) - (total - i) * 60_000;
        const summary = i === total ? "merge on top" : `${branch} work ${i}`;
        return {
          id: id(i),
          shortId: id(i).slice(-8),
          parents: parents.map(id),
          author: "Perf",
          email: "p@x",
          committer: "Perf",
          committerEmail: "p@x",
          timeMs: time,
          commitTimeMs: time,
          summary,
          message: summary,
          messageTruncated: false,
          refs,
        };
      };
      const history = (withTop: boolean) => {
        const refs = new Map<number, string[]>();
        for (const [branch, tip] of tips) {
          const at = branch === moving && !withTop ? made[total - 1]!.parents[0]! : tip;
          refs.set(at, [...(refs.get(at) ?? []), branch === moving ? `HEAD -> ${branch}` : branch]);
        }
        const out: Commit[] = [];
        for (let i = withTop ? total : total - 1; i >= 1; i--) out.push(toCommit(i, refs.get(i) ?? []));
        return out;
      };
      branchesLog = { before: history(false), after: history(true), merged: false };
      setRoute("gitLog", null);
      setRoute("gitLogBranches", (cmd, args) => {
        if (cmd !== "vcs_log" || !branchesLog) return null;
        const { skip, limit, range } = (args as { query: LogQuery }).query;
        if (range) return Promise.resolve([]);
        const commits = branchesLog.merged ? branchesLog.after : branchesLog.before;
        return Promise.resolve(commits.slice(skip, limit ? skip + limit : undefined));
      });
      const [{ useGitLog }, { commitKey }] = await Promise.all([
        import("@/features/vcs/logStore"),
        import("@/features/vcs/multiRoot"),
      ]);
      const commits = branchesLog.before.slice(0, loaded);
      const firstKey = commitKey(commits[0]!);
      useGitLog.setState({
        commits,
        done: false,
        loading: false,
        error: null,
        selected: firstKey,
        selection: [firstKey],
      });
    },
    fakeGitLogMergeOnTop() {
      if (!branchesLog) throw new Error("fakeGitLogBranches first");
      branchesLog.merged = true;
    },
    fakeGitLogCommit(made) {
      const top = fakeLog[0];
      if (!top) throw new Error("fakeGitLog first");
      // Ids above every generated one.
      const id = (k: number) => (fakeLog.length + made - k).toString(16).padStart(40, "0");
      const added = Array.from({ length: made }, (_, k) => {
        const summary = `feat(orders): new work ${k}`;
        const time = (top.timeMs ?? 0) + (made - k) * 60_000;
        return {
          ...top,
          id: id(k),
          shortId: id(k).slice(-8),
          parents: [k + 1 < made ? id(k + 1) : top.id],
          refs: k ? [] : top.refs,
          timeMs: time,
          commitTimeMs: time,
          summary,
          message: summary,
        };
      });
      fakeLog[0] = { ...top, refs: [] };
      fakeLog.unshift(...added);
    },
    fakePrCommits(count) {
      restorePrBridge?.();
      restorePrBridge = null;
      if (!count) {
        setRoute("prCommits", null);
        return;
      }
      const commits = Array.from({ length: count }, (_, i) => commit(i, count));
      const mergeBase = (count + 1).toString(16).padStart(40, "0");
      const repo = "/dev/acme-api";
      const branches: Branch[] = [
        {
          name: "feature",
          remote: false,
          current: true,
          upstream: null,
          ahead: count,
          behind: 0,
          lastCommitMs: commits[0]?.timeMs ?? null,
        },
        {
          name: "main",
          remote: false,
          current: false,
          upstream: null,
          ahead: 0,
          behind: 0,
          lastCommitMs: commits[count - 1]?.timeMs ?? null,
        },
      ];
      const realBridge = gitGraphBridge();
      if (realBridge) {
        const fakeState = {
          roots: [repo],
          repo,
          heads: { [repo]: { head: "feature", headCommit: commits[0]?.id ?? null } },
          operations: {},
          version: 1,
        };
        const wrapped: GitGraphBridge = {
          ...realBridge,
          state: () => fakeState,
          subscribe: () => () => {},
        };
        const withdraw = provideGitGraphBridge(wrapped);
        restorePrBridge = () => {
          withdraw();
          provideGitGraphBridge(realBridge);
        };
      }
      setRoute("prCommits", (cmd, args) => {
        if (cmd === "vcs_branches") return Promise.resolve(branches);
        if (cmd === "vcs_tags") return Promise.resolve([]);
        if (cmd === "vcs_merge_base") return Promise.resolve(mergeBase);
        if (cmd === "vcs_diff_revisions") return Promise.resolve([]);
        if (cmd === "vcs_remotes") return Promise.resolve([]);
        if (cmd === "graph_stashes") return Promise.resolve([]);
        if (cmd === "graph_working_state")
          return Promise.resolve({ staged: 0, unstaged: 0, untracked: 0, conflicted: 0, files: 0 });
        if (cmd === "graph_bisect_state")
          return Promise.resolve({ active: false, current: null, culprit: null, output: "" });
        if (cmd === "graph_rev_counts") return Promise.resolve({ ahead: count, behind: 0 });
        if (cmd === "vcs_log") {
          const { skip, limit, range } = (args as { query: LogQuery }).query;
          if (range === "main..feature") return Promise.resolve(commits.slice(skip, limit ? skip + limit : undefined));
          if (range === "feature..main") return Promise.resolve([]);
          return Promise.resolve(commits.slice(skip, limit ? skip + limit : undefined));
        }
        return null;
      });
    },
    fakePrRefresh(ahead, behind) {
      restorePrBridge?.();
      restorePrBridge = null;
      bumpPrRefresh = null;
      prStats = { logCalls: 0, commitsFetched: 0, countCalls: 0, diffCalls: 0 };
      if (!ahead && !behind) {
        setRoute("prRefresh", null);
        return;
      }
      const repo = "/dev/acme-api";
      const mergeBase = (ahead + behind + 1).toString(16).padStart(40, "0");
      const headCommit = ahead > 0 ? (0).toString(16).padStart(40, "0") : mergeBase;
      const branches: Branch[] = [
        {
          name: "feature",
          remote: false,
          current: true,
          upstream: null,
          ahead,
          behind,
          lastCommitMs: Date.UTC(2026, 10, 5),
        },
        {
          name: "main",
          remote: false,
          current: false,
          upstream: null,
          ahead: 0,
          behind: 0,
          lastCommitMs: Date.UTC(2026, 10, 5),
        },
      ];
      const files: ChangedFile[] = Array.from({ length: 10 }, (_, i) => ({
        path: `src/module${i}/OrderService${i}.ts`,
        kind: i % 3 === 0 ? "added" : "modified",
        oldPath: null,
      }));
      const listeners = new Set<() => void>();
      let version = 1;
      const realBridge = gitGraphBridge();
      if (realBridge) {
        let fakeState = {
          roots: [repo],
          repo,
          heads: { [repo]: { head: "feature", headCommit } },
          operations: {},
          version,
        };
        const wrapped: GitGraphBridge = {
          ...realBridge,
          state: () => fakeState,
          subscribe: (fn) => {
            listeners.add(fn);
            return () => listeners.delete(fn);
          },
        };
        const withdraw = provideGitGraphBridge(wrapped);
        bumpPrRefresh = () => {
          version += 1;
          fakeState = { ...fakeState, version };
          listeners.forEach((fn) => fn());
        };
        restorePrBridge = () => {
          listeners.clear();
          withdraw();
          provideGitGraphBridge(realBridge);
        };
      }
      setRoute("prRefresh", (cmd, args) => {
        if (cmd === "vcs_branches") return Promise.resolve(branches);
        if (cmd === "vcs_tags") return Promise.resolve([]);
        if (cmd === "vcs_merge_base") return Promise.resolve(mergeBase);
        if (cmd === "vcs_diff_revisions") {
          prStats.diffCalls += 1;
          return Promise.resolve(files.map((f) => ({ ...f })));
        }
        if (cmd === "graph_rev_counts") {
          prStats.countCalls += 1;
          const { base, head } = args as { base: string; head: string };
          if (base === "main" && head === "feature") return Promise.resolve({ ahead, behind });
          if (base === "feature" && head === "main") return Promise.resolve({ ahead: behind, behind: ahead });
          return Promise.resolve({ ahead: 0, behind: 0 });
        }
        if (cmd === "vcs_remotes") return Promise.resolve([]);
        if (cmd === "graph_stashes") return Promise.resolve([]);
        if (cmd === "graph_working_state")
          return Promise.resolve({ staged: 0, unstaged: 0, untracked: 0, conflicted: 0, files: 0 });
        if (cmd === "graph_bisect_state")
          return Promise.resolve({ active: false, current: null, culprit: null, output: "" });
        if (cmd === "vcs_log") {
          const { skip, limit, range } = (args as { query: LogQuery }).query;
          if (!range) {
            const graphTotal = Math.min(ahead, 300);
            const start = Math.min(skip, graphTotal);
            const end = limit > 0 ? Math.min(graphTotal, start + limit) : graphTotal;
            return Promise.resolve(Array.from({ length: end - start }, (_, i) => commit(start + i, graphTotal)));
          }
          prStats.logCalls += 1;
          const total = range === "main..feature" ? ahead : range === "feature..main" ? behind : 0;
          const start = Math.min(skip, total);
          const end = limit > 0 ? Math.min(total, start + limit) : total;
          const page = Array.from({ length: end - start }, (_, i) => commit(start + i, total));
          prStats.commitsFetched += page.length;
          return Promise.resolve(page);
        }
        return null;
      });
    },
    triggerPrRefresh() {
      bumpPrRefresh?.();
    },
    prRefreshStats: () => ({ ...prStats }),
    resetPrRefreshStats() {
      prStats = { logCalls: 0, commitsFetched: 0, countCalls: 0, diffCalls: 0 };
    },
    fakeHttpResponse(shape, bytes) {
      if (!bytes) return setRoute("http", null);
      const body = httpBody(shape, bytes);
      const contentType = shape === "xml" ? "application/xml" : shape === "text" ? "text/plain" : "application/json";
      const url = `http://localhost:8080/api/${shape}`;
      const entry: HttpHistoryEntry = {
        id: `perf-${shape}-${bytes}`,
        timeMs: Date.UTC(2026, 10, 5),
        name: null,
        method: "GET",
        url,
        status: 200,
        totalMs: 120,
        file: null,
        error: null,
      };
      const exchange: HttpExchange = {
        entry,
        request: { name: null, method: "GET", url, headers: [], body: null },
        response: {
          status: 200,
          statusText: "OK",
          version: "HTTP/1.1",
          headers: [["content-type", contentType]],
          contentType,
          body,
          size: body.length,
          truncated: false,
          ttfbMs: 40,
          totalMs: 120,
        },
      };
      setRoute("http", (cmd) => {
        if (cmd === "http_history") return Promise.resolve([entry]);
        if (cmd === "http_history_get") return Promise.resolve(exchange);
        return null;
      });
    },
    async openCombinedDiffFixture(files, bigLines, options) {
      const allEditable = !!options?.allEditable;
      const dir = (i: number) => `${PERF_ROOT}/src/gen/pkg${Math.floor(i / 50)}`;
      const bigAt = Math.floor(files / 3);
      const editAt = Math.floor(files / 2);
      const lastAt = files - 1;
      const path = (i: number) =>
        allEditable
          ? `${dir(i)}/File${i}.ts`
          : i === bigAt
            ? `${dir(i)}/Generated${i}.ts`
            : i % 25 === 24 && i !== lastAt
              ? `${dir(i)}/image${i}.png`
              : `${dir(i)}/File${i}.ts`;
      const first = path(0);
      const big = path(bigAt);
      const editable = path(editAt);
      const last = path(lastAt);
      const binary = !allEditable && files > 25 ? path(24) : "";
      const lines = (i: number) =>
        allEditable ? (options?.lines ?? 6) : i === bigAt ? bigLines : i % 100 === 50 ? 2_000 : 40;
      const index = new Map(Array.from({ length: files }, (_, i) => [path(i), i]));
      const items = Array.from({ length: files }, (_, i) => {
        const p = path(i);
        const worktree = allEditable || i === editAt || i === lastAt || p.endsWith(".png");
        return {
          path: p,
          left: { type: "rev", rev: "HEAD~1" },
          right: worktree ? { type: "worktree" } : { type: "rev", rev: "HEAD" },
        };
      });
      const backend = docBackend() as Partial<MemoryBackend>;
      if (!backend.files) throw new Error("openCombinedDiffFixture() needs the in-memory backend");
      // Disable blur-autosave so the scenario exercises the unsaved-edits keep-mounted guard after blurring.
      useProject.setState((s) => ({
        settings: { ...(s.settings ?? ({} as never)), files: { ...s.settings?.files, autoSave: false } } as never,
      }));
      if (allEditable) {
        for (let i = 0; i < files; i++) backend.files.set(items[i]!.path, combinedSource(i, lines(i), "HEAD"));
      } else {
        backend.files.set(editable, combinedSource(editAt, lines(editAt), "HEAD"));
        backend.files.set(last, combinedSource(lastAt, lines(lastAt), "HEAD"));
        for (const item of items)
          if (item.path.endsWith(".png")) backend.files.set(item.path, "\u0089PNG\r\n\u001a\n\u0000");
      }
      setRoute("combinedDiff", (cmd, args) => {
        const { path: p, rev } = (args ?? {}) as { path?: string; rev?: string | null };
        const i = p == null ? undefined : index.get(p);
        if (i === undefined) return null;
        if (cmd === "vcs_file_mode") return Promise.resolve("100644");
        if (cmd === "fs_probe") return Promise.resolve({ size: 1024, binary: p!.endsWith(".png"), tooLarge: false });
        if (cmd === "vcs_file_at")
          return Promise.resolve(
            p!.endsWith(".png")
              ? "\u0089PNG\r\n\u001a\n\u0000"
              : combinedSource(
                  i,
                  lines(i),
                  rev === "HEAD" ? "HEAD" : "base",
                  !allEditable && i === bigAt && rev === "HEAD",
                ),
          );
        return null;
      });
      const tag = options?.tag ?? (allEditable ? "editable" : "mixed");
      await editorService().openInput({
        kind: "combined-diff",
        key: `combined-diff:perf:${tag}:${files}`,
        path: items[0]?.path ?? "",
        data: { items, title: "Combined Changes Diff" },
      });
      return { first, big, editable, last, binary, paths: items.map((item) => item.path) };
    },
    hasEditor(path) {
      return editorsFor(path).length > 0;
    },
    async editAndSaveDiff(path, marker) {
      const backend = docBackend() as Partial<MemoryBackend>;
      if (!backend.files) throw new Error("editAndSaveDiff() needs the in-memory backend");
      const handle = editorsFor(path)[0];
      if (!handle) throw new Error(`no mounted editor for ${path}`);
      const { view, ctx } = handle;
      if (view.state.readOnly) throw new Error(`editor for ${path} is read-only`);
      const end = view.state.doc.length;
      view.dispatch({ changes: { from: end, insert: marker }, userEvent: "input" });
      await view.state.facet(documentSynced)?.();
      const text = view.state.doc.toString();
      const dirty = new Set(editorService().dirtyDocumentIds?.() ?? []).has(ctx.doc);
      await docBackend().save(ctx.doc);
      const savedText = backend.files.get(path) ?? "";
      return { text, unsaved: dirty, savedText };
    },
    unsaved(path) {
      const dirty = new Set(editorService().dirtyDocumentIds?.() ?? []);
      return editorsFor(path).some((e) => dirty.has(e.ctx.doc));
    },
  };
  return {
    methods,
    dispose: () => {
      restorePrBridge?.();
      restorePrBridge = null;
    },
  };
}
