import { describe, expect, it } from "vitest";
import type { ClipPasteFile, ClipScanNode } from "@/bindings";
import { defaultChecked, graft, pathsToCopy, totals } from "../clipCopyPick";
import { buildPasteTree } from "../clipPasteTree";
import { remapsAll, remapsFor } from "../clip";
import { chosenFolder, destinationFolder, destinationInput } from "../ClipDestinationDialog";

const file = (path: string, size: number, tokens: number, extra: Partial<ClipScanNode> = {}): ClipScanNode => ({
  path,
  name: path.split("/").pop()!,
  dir: false,
  size,
  files: 1,
  tokens,
  excluded: null,
  flag: null,
  collapsed: false,
  children: [],
  ...extra,
});

const dir = (path: string, children: ClipScanNode[], extra: Partial<ClipScanNode> = {}): ClipScanNode => ({
  path,
  name: path.split("/").pop()!,
  dir: true,
  size: children.reduce((s, c) => s + (c.size ?? 0), 0),
  files: children.reduce((s, c) => s + c.files, 0),
  tokens: children.reduce((s, c) => s + (c.tokens ?? 0), 0),
  excluded: null,
  flag: null,
  collapsed: false,
  children,
  ...extra,
});

const nodeModules = dir("/p/app/node_modules", [], { excluded: "cache", collapsed: true, size: 900, files: 30 });
const app = dir("/p/app", [
  dir("/p/app/src", [file("/p/app/src/a.ts", 10, 4), file("/p/app/src/b.ts", 20, 6)]),
  nodeModules,
  file("/p/app/.env", 5, 2, { excluded: "ignored" }),
]);

describe("copy picker selection", () => {
  it("leaves caches and ignored paths unticked and copies the ticked files", () => {
    const checked = defaultChecked([app]);
    expect([...checked].sort()).toEqual(["/p/app/src/a.ts", "/p/app/src/b.ts"]);
    // The fully ticked folder goes whole; the folder holding unticked caches goes by its ticked children.
    expect(pathsToCopy([app], checked)).toEqual(["/p/app/src"]);
    expect(totals([app], checked)).toEqual({ files: 2, bytes: 30, tokens: 10, unmeasured: 0, largest: 20 });
  });

  it("copies a folder whose every leaf is ticked as the folder itself", () => {
    const all = new Set(["/p/app/src/a.ts", "/p/app/src/b.ts", "/p/app/node_modules", "/p/app/.env"]);
    expect(pathsToCopy([app], all)).toEqual(["/p/app"]);
    expect(totals([app], all)).toMatchObject({ files: 33, bytes: 935, unmeasured: 1, largest: 900 });
    const partial = new Set(["/p/app/src/a.ts"]);
    expect(pathsToCopy([app], partial)).toEqual(["/p/app/src/a.ts"]);
  });

  it("grafts an opened cache folder and keeps the totals of its ancestors in step", () => {
    const opened = dir("/p/app/node_modules", [file("/p/app/node_modules/x.js", 900, 300)]);
    const [next] = graft([app], "/p/app/node_modules", opened);
    const nm = next!.children.find((c) => c.name === "node_modules")!;
    expect(nm.excluded).toBe("cache");
    expect(nm.collapsed).toBe(false);
    expect(next!.tokens).toBe((app.tokens ?? 0) + 300);
    expect(pathsToCopy([next!], new Set(["/p/app/node_modules/x.js"]))).toEqual(["/p/app/node_modules"]);
  });
});

const paste = (path: string, source: string | null, action = "create", index = 0): ClipPasteFile => ({
  index,
  path,
  source,
  target: `/w/${path}`,
  action,
  reason: null,
  nonText: null,
});

describe("paste Change Destination", () => {
  const files = [
    paste("src/app/feature/a.ts", "src/app/feature/a.ts", "create", 0),
    paste("src/app/feature/sub/b.ts", "src/app/feature/sub/b.ts", "overwrite", 1),
    paste("src/app/feature/gone.ts", null, "delete", 0),
  ];
  const tree = buildPasteTree(files);

  it("moves every entry below a folder, keeping its place, and never a deletion", () => {
    const folder = tree[0]!;
    expect(folder.key).toBe("/src/app/feature");
    expect(remapsFor(folder, "lib/feature")).toEqual([
      ["src/app/feature/sub/b.ts", "lib/feature/sub/b.ts"],
      ["src/app/feature/a.ts", "lib/feature/a.ts"],
    ]);
    expect(remapsFor(folder, "")).toContainEqual(["src/app/feature/a.ts", "a.ts"]);
  });

  it("moves the whole paste under one folder, again from that folder, and never a deletion", () => {
    const top = [...files, paste("README.md", "README.md", "create", 2)];
    expect(remapsAll(top, "", "packages/web")).toEqual([
      ["src/app/feature/a.ts", "packages/web/src/app/feature/a.ts"],
      ["src/app/feature/sub/b.ts", "packages/web/src/app/feature/sub/b.ts"],
      ["README.md", "packages/web/README.md"],
    ]);
    const moved = [paste("packages/web/README.md", "README.md", "create", 0)];
    expect(remapsAll(moved, "packages/web", "docs")).toEqual([["README.md", "docs/README.md"]]);
    expect(remapsAll(moved, "packages/web", "")).toEqual([["README.md", "README.md"]]);
  });

  it("reads the typed destination relative to the destination root", () => {
    expect(destinationInput(" lib/x/ ", "/w")).toBe("lib/x");
    expect(destinationInput("/w/lib/x", "/w")).toBe("lib/x");
    expect(destinationInput("C:\\w\\lib", "C:\\w")).toBe("lib");
    expect(destinationInput("/w", "/w")).toBe("");
    expect(destinationInput("/elsewhere/x", "/w")).toBeNull();
    expect(destinationInput("../x", "/w")).toBeNull();
    expect(destinationInput("D:/x", "C:/w")).toBeNull();
    // A chosen folder is a real path: not trimmed; a Windows root compares without case.
    expect(chosenFolder("/w/Reports ", "/w")).toBe("Reports ");
    expect(chosenFolder("c:\\W\\lib", "C:\\w")).toBe("lib");
    expect(chosenFolder("/W/lib", "/w")).toBeNull();
    expect(chosenFolder("/w", "/w")).toBe("");
    expect(chosenFolder("/wx/lib", "/w")).toBeNull();
    // The folder a new-folder note names: a file's parent, a folder itself.
    expect(destinationFolder("lib/x/a.ts", true)).toBe("lib/x");
    expect(destinationFolder("a.ts", true)).toBe("");
    expect(destinationFolder("lib/x", false)).toBe("lib/x");
  });
});
