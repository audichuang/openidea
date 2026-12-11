/** Which "New › Package" flavour a folder offers, from the project's roots. */
import { rootFor, type RootFolder } from "@/platform/languageSettings";
import { isJvmSourcePackage } from "@/ui/folderPresentation";
import type { PackageKind } from "./paths";

const PY_BUILD = /(^|\/)(pyproject\.toml|setup\.py|setup\.cfg|Pipfile|requirements\.txt)$/;

const moduleDir = (buildFile: string) =>
  buildFile.includes("/") ? buildFile.slice(0, buildFile.lastIndexOf("/")) : "";
const within = (rel: string, dir: string) => !dir || rel === dir || rel.startsWith(`${dir}/`);

/**
 * `jvm` inside a Java / Kotlin source or test root (IDEA shows "Package" there
 * instead of "Directory"); `python` inside a Python module (PyCharm's "Python Package").
 */
export function packageKindAt(
  rel: string,
  roots: readonly RootFolder[],
  detected: readonly RootFolder[] = [],
): PackageKind | null {
  if (rootFor(roots, rel)?.kind === "excluded") return null;
  if (isJvmSourcePackage(rel, roots)) return "jvm";
  // The innermost module wins: a Python file at the repo root must not claim
  // `frontend/` when `frontend/package.json` is the deeper recognised module. A module that
  // only excludes folders (a Django app's `node_modules`) claims nothing (upstream #6028).
  let python = -1;
  let other = -1;
  // Upstream's test for the jvm fallback below: a detected non-Python root that holds the folder.
  let otherRoot = -1;
  for (const r of [...roots, ...detected]) {
    if (!r.detectedFrom) continue;
    if (!PY_BUILD.test(r.detectedFrom) && within(rel, r.path)) otherRoot = Math.max(otherRoot, r.path.length);
    if (r.kind === "excluded" && !PY_BUILD.test(r.detectedFrom)) continue;
    const dir = moduleDir(r.detectedFrom);
    if (!within(rel, dir)) continue;
    if (PY_BUILD.test(r.detectedFrom)) python = Math.max(python, dir.length);
    else other = Math.max(other, dir.length);
  }
  if (python >= 0 && python >= other) return "python";
  const source = rootFor(roots, rel);
  // A source root in an empty project has no build file to identify its language yet.
  if (source?.detectedFrom === null && (source.kind === "source" || source.kind === "test") && otherRoot < 0)
    return "jvm";
  return null;
}
