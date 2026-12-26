import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { PREPEND_SCRIPT } from "simple-git-hooks";
import pkg from "../../package.json" with { type: "json" };

const git = (...args) => execFileSync("git", args, { cwd: import.meta.dirname, encoding: "utf8" }).trim();
const hooks = git("rev-parse", "--path-format=absolute", "--git-common-dir") + "/fork-hooks";

// simple-git-hooks 2.14.0 looks up core.hooksPath with --local, which skips includes.
// Git follows them when running hooks, so upstream installs write only to the inactive .git/hooks.
const current = git("config", "--default", "", "--get", "core.hooksPath");
if ((current && current !== hooks) || git("config", "--local", "--default", "", "--get", "core.hooksPath")) {
  throw new Error("Existing core.hooksPath conflicts with the shared fork hooks");
}

mkdirSync(hooks, { recursive: true });
writeFileSync(`${hooks}/pre-commit`, PREPEND_SCRIPT + pkg["simple-git-hooks"]["pre-commit"], { mode: 0o755 });
git("config", "--file", `${hooks}/config`, "core.hooksPath", hooks);
const include = "fork-hooks/config";
git("config", "--local", "--fixed-value", "--replace-all", "include.path", include, include);
console.log(git("rev-parse", "--git-path", "hooks/pre-commit"));
