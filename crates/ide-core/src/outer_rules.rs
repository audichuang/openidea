//! Independent repositories in an opened folder that the ignore files above that folder hide.
//!
//! `/proj/*` or `/proj/lib/` in an outer repository says that it doesn't track the repository
//! `proj/lib`, not that a user who opens `proj` doesn't want to see it. A walk of `proj` stops at
//! that rule, so it takes [`hidden_repositories`] as further roots: below each, the rules are those
//! of any other repository. A rule for a name in any folder (`build/`, `**/vcpkg/`) hides a
//! repository too, and an ordinary folder is governed by the outer repository, as in Git.

use crate::ignored::inside_git_repo;
use crate::project_roots::{is_linked_worktree, repository_git_dir};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::{IncrementalIgnore, Match, WalkBuilder};
use std::path::{Path, PathBuf};

/// The repositories in `root` that a walk of it leaves out only because of where the ignore files
/// above the `project` say they are. `root` is the project's folder or a content root in it.
/// Only the folders that `enter` accepts are looked into.
pub fn hidden_repositories(project: &Path, root: &Path, mut enter: impl FnMut(&Path) -> bool) -> Vec<PathBuf> {
    let Some(rules) = RulesAbove::read(project, root) else { return Vec::new() };
    let roots = [root.to_owned()];
    let mut project_rules = WalkBuilder::new(root);
    project_rules.hidden(false).parents(false);
    let mut project_rules = IgnoreMatcher::of(&project_rules, &roots);
    let mut walked = IgnoreMatcher::new(&roots);
    let mut found = Vec::new();
    // Each folder, and whether the walk leaves it out.
    let mut folders = vec![(root.to_owned(), false)];
    while let Some((folder, left_out)) = folders.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let dir = entry.path();
            if !entry.file_type().is_ok_and(|t| t.is_dir())
                || entry.file_name() == ".git"
                || !enter(&dir)
                || project_rules.ignores(&dir, true)
            {
                continue;
            }
            let ignored = walked.ignores(&dir, true);
            let left_out = left_out || ignored;
            if is_repository(&dir) {
                if left_out && !is_linked_worktree(&dir) && !rules.hide(&dir, |rules| &rules.repositories) {
                    found.push(dir);
                }
            } else if !(ignored && rules.hide(&dir, |rules| &rules.folders)) {
                folders.push((dir, left_out));
            }
        }
    }
    found.sort();
    found
}

/// Whether `a` and `b` are the same folder or one lies in the other.
pub fn on_one_path(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

/// Tells what a walk of `roots` leaves out, for a path found in another way. A root inside the
/// first one, a [hidden repository](hidden_repositories), has its own rules.
#[derive(Clone)]
pub struct IgnoreMatcher(Vec<(PathBuf, IncrementalIgnore)>);

impl IgnoreMatcher {
    pub fn new(roots: &[PathBuf]) -> Self {
        let Some((first, rest)) = roots.split_first() else { return Self(Vec::new()) };
        let mut walk = WalkBuilder::new(first);
        for root in rest {
            walk.add(root);
        }
        walk.hidden(false).require_git(inside_git_repo(first));
        Self::of(&walk, roots)
    }

    /// The matchers of `walk`, whose roots are `roots`.
    pub fn of(walk: &WalkBuilder, roots: &[PathBuf]) -> Self {
        Self(roots.iter().cloned().zip(walk.build_matchers()).collect())
    }

    pub fn is_root(&self, path: &Path) -> bool {
        self.0.iter().any(|(root, _)| root == path)
    }

    /// Whether an ignore file matches `path`.
    pub fn ignores(&mut self, path: &Path, is_dir: bool) -> bool {
        self.0
            .iter_mut()
            .rev()
            .find_map(|(root, rules)| Some((path.strip_prefix(root).ok()?, rules)))
            .is_some_and(|(rel, rules)| !rel.as_os_str().is_empty() && rules.matched(rel, is_dir).is_ignore())
    }
}

/// The ignore files above a content root.
struct RulesAbove {
    root: PathBuf,
    real_root: PathBuf,
    /// `.ignore` files, closest first: they are for search tools, so they hide repositories too.
    ignores: Vec<Gitignore>,
    /// Git's, the ones that win first.
    git: Vec<GitRules>,
}

struct GitRules {
    /// The rules that hide an ordinary folder with the repositories in it: all but those for
    /// everything a folder holds (`/proj/*`).
    folders: Gitignore,
    /// The rules that hide a repository: those for a name in any folder.
    repositories: Gitignore,
}

impl RulesAbove {
    /// `None` when `root` is in no other repository, or no rule above `project` can match one that
    /// is shown.
    fn read(project: &Path, root: &Path) -> Option<Self> {
        let canonical = |path: &Path| crate::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        let (project, real) = (canonical(project), canonical(root));
        if is_repository(&real) {
            return None;
        }
        let outer = real.ancestors().skip(1).find(|dir| is_repository(dir))?;
        let (mut git, mut reaches) = (Vec::new(), false);
        for dir in real.ancestors().skip(1).take_while(|dir| dir.starts_with(outer)) {
            git.extend(GitRules::read(dir, &dir.join(".gitignore"), &project, &mut reaches));
        }
        if let Some(git_dir) = repository_git_dir(outer) {
            git.extend(GitRules::read(outer, &git_dir.join("info/exclude"), &project, &mut reaches));
        }
        if !reaches {
            return None;
        }
        let ignores = real.ancestors().skip(1).filter_map(|dir| read_rules(dir, &dir.join(".ignore"))).collect();
        Some(Self { root: root.to_owned(), real_root: real, ignores, git })
    }

    fn hide(&self, dir: &Path, rules: fn(&GitRules) -> &Gitignore) -> bool {
        let Ok(rel) = dir.strip_prefix(&self.root) else { return false };
        let dir = self.real_root.join(rel);
        self.ignores
            .iter()
            .chain(self.git.iter().map(rules))
            .find_map(|rules| match rules.matched(&dir, true) {
                Match::Ignore(_) => Some(true),
                Match::Whitelist(_) => Some(false),
                Match::None => None,
            })
            .unwrap_or(false)
    }
}

impl GitRules {
    /// The rules of `file`, relative to `dir`. `reaches` is set when one may match a repository in
    /// `project` that it doesn't hide.
    fn read(dir: &Path, file: &Path, project: &Path, reaches: &mut bool) -> Option<Self> {
        if !file.is_file() {
            return None;
        }
        if dir.starts_with(project) {
            // The project's own files apply as they are.
            let all = read_rules(dir, file)?;
            return Some(Self { folders: all.clone(), repositories: all });
        }
        let text = std::fs::read(file).ok()?;
        let (mut folders, mut repositories) = (GitignoreBuilder::new(dir), GitignoreBuilder::new(dir));
        for line in String::from_utf8_lossy(&text).trim_start_matches('\u{feff}').lines() {
            let rule = line.trim().trim_end_matches('/');
            let parts: Vec<&str> = rule.split('/').collect();
            let holds_all = matches!(parts.last(), Some(&"*" | &"**"));
            // What follows `**/` is looked for in any folder.
            let anywhere = parts.iter().rposition(|part| *part == "**").map_or(0, |at| at + 1);
            let is_name = !holds_all && parts.len() - anywhere == 1;
            let is_exception = rule.starts_with('!');
            // An invalid rule is left out, as Git does.
            if is_exception || !holds_all {
                let _ = folders.add_line(None, line);
            }
            if is_exception || is_name {
                let _ = repositories.add_line(None, line);
            } else {
                *reaches |= may_match_below(project, dir, rule);
            }
        }
        Some(Self { folders: folders.build().ok()?, repositories: repositories.build().ok()? })
    }
}

/// Whether `rule` of an ignore file in `dir` can match a folder below `project`, judging by its part
/// before any wildcard.
fn may_match_below(project: &Path, dir: &Path, rule: &str) -> bool {
    let rule = rule.trim_start_matches('/');
    match rule.find(['*', '?', '[', '\\']) {
        None => dir.join(rule).strip_prefix(project).is_ok_and(|rel| !rel.as_os_str().is_empty()),
        Some(at) => {
            let fixed = dir.join(rule[..at].rsplit_once('/').map_or("", |(folder, _)| folder));
            fixed.starts_with(project) || project.starts_with(&fixed)
        }
    }
}

fn read_rules(dir: &Path, file: &Path) -> Option<Gitignore> {
    if !file.is_file() {
        return None;
    }
    let mut rules = GitignoreBuilder::new(dir);
    rules.add(file);
    rules.build().ok().filter(|rules| !rules.is_empty())
}

fn is_repository(dir: &Path) -> bool {
    dir.join(".git").exists() || dir.join(".jj").exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// The files a walk of `proj` finds with `rules` in `file` of the repository it is in.
    fn walked_with(file: &str, rules: &str, files: &[(&str, &str)]) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), ".git/HEAD", "ref: refs/heads/main\n");
        write(dir.path(), file, rules);
        let root = dir.path().join("proj");
        for (rel, text) in files {
            write(&root, rel, text);
        }
        let hidden = hidden_repositories(&root, &root, |_| true);
        let mut walk = WalkBuilder::new(&root);
        for repository in &hidden {
            walk.add(repository);
        }
        let mut found: Vec<String> = walk
            .hidden(false)
            .filter_entry(|e| e.file_name() != ".git")
            .build()
            .flatten()
            .filter(|e| e.path().is_file() && !e.file_name().to_string_lossy().contains("ignore"))
            .map(|e| e.path().strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/"))
            .collect();
        found.sort();
        found
    }

    fn walked(rules: &str, files: &[(&str, &str)]) -> Vec<String> {
        walked_with(".gitignore", rules, files)
    }

    #[test]
    fn repositories_are_shown_and_ordinary_folders_are_not() {
        let files = [
            ("a.txt", ""),
            ("plain/b.txt", ""),
            ("mod/.git/HEAD", ""),
            ("mod/.gitignore", "gen/\n"),
            ("mod/c.txt", ""),
            ("mod/gen/d.txt", ""),
            ("mod/build/e.txt", ""),
            ("mod/inner/.git/HEAD", ""),
            ("mod/inner/f.txt", ""),
            ("group/x.txt", ""),
            ("group/sub/.git", "gitdir: ../../.git/modules/sub\n"),
            ("group/sub/g.txt", ""),
            ("build/.git/HEAD", ""),
            ("build/h.txt", ""),
        ];
        // The rules of the outer repository end at the one of `mod`, `build/` included.
        let repositories = ["group/sub/g.txt", "mod/build/e.txt", "mod/c.txt", "mod/inner/f.txt"];
        for rules in ["/proj/*", "/proj/**", "/proj/*/", "/*/*", "*\n!.gitignore"] {
            let found = walked(&format!("{rules}\nbuild/\n"), &files);
            // `/proj/*/` leaves the files directly in `proj` alone.
            let found: Vec<_> = found.iter().filter(|f| *f != "a.txt").collect();
            assert_eq!(found, repositories, "{rules}");
        }
        assert_eq!(walked_with(".git/info/exclude", "/proj/*\nbuild/\n", &files), repositories);
    }

    #[test]
    fn a_repository_is_hidden_by_its_name_but_not_by_its_path() {
        let files = [("a/x", ""), ("lib/.git/HEAD", ""), ("lib/y", ""), ("deps/z/.git/HEAD", ""), ("deps/z/w", "")];
        let all = ["a/x", "deps/z/w", "lib/y"];
        assert_eq!(walked("/proj/lib/\n", &files), all);
        assert_eq!(walked("proj/lib\n", &files), all);
        assert_eq!(walked("proj/li*/\n", &files), all);
        assert_eq!(walked("/proj/lib/\n/proj/a/\n", &files), ["deps/z/w", "lib/y"]);
        for name in ["lib/", "lib", "**/lib/", "lib/\n/proj/lib/", "lib/\n/proj/li*"] {
            assert_eq!(walked(name, &files), ["a/x", "deps/z/w"], "{name}");
        }
        for name in ["proj/**/lib/", "/**/lib", "/proj/*\nproj/**/lib/\n!/proj/a/"] {
            assert_eq!(walked(name, &files), ["a/x", "deps/z/w"], "{name}");
        }
        // An ordinary folder that a rule matches is closed, unless the rule is for all its folder holds.
        for deps in ["/proj/deps/", "deps/"] {
            assert_eq!(walked(deps, &files), ["a/x", "lib/y"], "{deps}");
        }
        assert_eq!(walked("/proj/deps/*", &files), all);
    }

    #[test]
    fn another_checkout_of_a_repository_stays_hidden() {
        let files = [
            ("lib/.git/worktrees/wt/commondir", "../..\n"),
            ("lib/y", ""),
            ("wt/.git", "gitdir: ../lib/.git/worktrees/wt\n"),
            ("wt/y", ""),
        ];
        assert_eq!(walked("/proj/*\n", &files), ["lib/y"]);
        assert_eq!(walked("/proj/wt/\n/proj/lib/\n", &files), ["lib/y"]);
        assert_eq!(walked("", &files), ["lib/y", "wt/y"]);
    }

    #[test]
    fn the_ignore_files_in_the_project_have_the_last_word() {
        let files = |rules| [(".gitignore", rules), ("lib/.git/HEAD", ""), ("lib/y", ""), ("plain/z", "")];
        assert_eq!(walked("/proj/*\n", &files("/lib/\n")), Vec::<String>::new());
        assert_eq!(walked("/proj/*\n", &files("!/plain/\n")), ["lib/y", "plain/z"]);
        let reopened = [(".gitignore", "!/deps/\n"), ("deps/lib/.git/HEAD", ""), ("deps/lib/y", "")];
        assert_eq!(walked("/proj/deps/\n/proj/deps/lib/\n", &reopened), ["deps/lib/y"]);
    }

    #[test]
    fn an_ignore_file_for_search_tools_hides_repositories() {
        let files = [("lib/.git/HEAD", ""), ("lib/y", "")];
        assert_eq!(walked_with(".ignore", "/proj/*\n", &files), Vec::<String>::new());
    }

    #[test]
    fn a_wildcard_is_not_taken_for_any_folder() {
        let files = [("generated/lib/.git/HEAD", ""), ("generated/lib/y", "")];
        for path in ["/proj/gen*/lib/", "/proj/gen**/lib/"] {
            assert_eq!(walked(path, &files), ["generated/lib/y"], "{path}");
        }
        assert_eq!(walked("/proj/gen**/**/lib/", &files), Vec::<String>::new());
    }

    #[test]
    fn the_project_hides_a_repository_in_a_content_root_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), ".git/HEAD", "");
        write(dir.path(), ".gitignore", "/proj/*\n");
        write(dir.path(), "proj/.gitignore", "/vendor/**\n");
        write(dir.path(), "proj/vendor/app/lib/.git/HEAD", "");
        let (root, app) = (dir.path().join("proj"), dir.path().join("proj/vendor/app"));
        assert!(hidden_repositories(&root, &app, |_| true).is_empty());
    }

    #[test]
    fn without_an_outer_repository_nothing_changes() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), ".gitignore", "/proj/*\n");
        write(dir.path(), "proj/lib/.git/HEAD", "");
        assert!(hidden_repositories(&dir.path().join("proj"), &dir.path().join("proj"), |_| true).is_empty());
    }

    #[test]
    fn a_broken_git_file_has_no_exclude_file() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), ".git", "");
        write(dir.path(), "info/exclude", "/proj/*\n");
        write(dir.path(), "proj/lib/.git/HEAD", "");
        let root = dir.path().join("proj");
        assert!(hidden_repositories(&root, &root, |_| true).is_empty());
    }

    #[test]
    fn without_a_rule_for_a_path_nothing_is_looked_for() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), ".git/HEAD", "");
        write(dir.path(), "proj/lib/.git/HEAD", "");
        let root = dir.path().join("proj");
        for rules in ["", "build/", "lib/", "/proj/", "proj/**/lib/", "/dist/x*", "# /proj/*"] {
            write(dir.path(), ".gitignore", rules);
            assert!(RulesAbove::read(&root, &root).is_none(), "{rules}");
        }
    }
}
