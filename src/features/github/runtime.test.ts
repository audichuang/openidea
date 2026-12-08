import { describe, expect, it, vi } from "vitest";
import { copyClip } from "@/features/vcs/clip";
import { prepareDiff } from "./data/local";
import { runs } from "./runtime";

vi.mock("@/features/vcs/clip", () => ({ copyClip: vi.fn() }));
vi.mock("./data/local", () => ({ prepareDiff: vi.fn() }));
vi.mock("./data/pullRequest", () => ({ loadPullRequestData: vi.fn() }));

describe("GitHub action runtime", () => {
  it("implements the ClipCode pull request actions the menus offer", () => {
    expect(runs["github.pullRequest.clipCopyFiles"]).toBeTypeOf("function");
    expect(runs["github.pullRequest.clipCopyCommits"]).toBeTypeOf("function");
  });

  it("copies PR files relative to the checkout resolved for the PR", async () => {
    const repo = "/project/worktrees/feature";
    vi.mocked(prepareDiff).mockResolvedValue({ root: repo, base: "merge-base", head: "head", files: [] });

    await runs["github.pullRequest.clipCopyFiles"]!({ ctx: {}, arg: 42 });

    expect(copyClip).toHaveBeenLastCalledWith({
      kind: "range",
      repo,
      base: "merge-base",
      tip: "head",
      paths: [],
      repoRelative: true,
    });
    await runs["github.pullRequest.clipCopyCommits"]!({ ctx: {}, arg: 42 });
    expect(copyClip).toHaveBeenLastCalledWith({ kind: "commitRange", repo, base: "merge-base", tip: "head" });
  });
});
