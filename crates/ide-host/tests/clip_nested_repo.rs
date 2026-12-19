//! A folder copy of a repository nested in the project: the picker and the copy must agree.

use ide_clip::settings::Settings;
use ide_host::ops::clip::{ClipCopySource, ClipNonTextMode, ClipScanNode, copy_in_with, copy_scan, copy_with};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A project that is a repository holding `sub`, a repository of its own (`.git` a folder, or a file as in
/// a linked worktree or a submodule), with a repository nested deeper inside it.
fn project(git_file: bool) -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    write(&root.join(".git/HEAD"), "ref: refs/heads/main\n");
    write(&root.join("top.txt"), "top\n");
    if git_file {
        write(&root.join("sub/.git"), "gitdir: ../.git/worktrees/sub\n");
    } else {
        write(&root.join("sub/.git/config"), "[core]\n");
    }
    write(&root.join("sub/a.txt"), "a\n");
    write(&root.join("sub/d/b.txt"), "b\n");
    write(&root.join("sub/inner/.git/HEAD"), "ref: refs/heads/main\n");
    write(&root.join("sub/inner/c.txt"), "c\n");
    write(&root.join("other/.git/HEAD"), "ref: refs/heads/main\n");
    write(&root.join("other/e.txt"), "e\n");
    write(&root.join("other/f.txt"), "f\n");
    (tmp, root)
}

fn scan(root: &Path, paths: &[PathBuf]) -> Vec<ClipScanNode> {
    copy_scan(root, &[], paths, true, &Settings::default(), &ide_core::CancellationToken::default()).unwrap()
}

fn leaves(nodes: &[ClipScanNode]) -> usize {
    nodes.iter().map(|n| if n.dir { leaves(&n.children) } else { 1 }).sum()
}

fn copied(root: &Path, paths: Vec<PathBuf>, mode: ClipNonTextMode) -> ide_host::ops::clip::ClipCopyResult {
    copy_with(root, ClipCopySource::Files { paths }, &Settings::default(), mode).unwrap()
}

#[test]
fn a_selected_repository_folder_copies_what_the_picker_lists() {
    for git_file in [false, true] {
        let (_tmp, root) = project(git_file);
        let sub = root.join("sub");
        assert_eq!(leaves(&scan(&root, std::slice::from_ref(&sub))), 2, "picker, .git file {git_file}");
        // Exclude is the copy, Include the picker's compression estimate.
        for mode in [ClipNonTextMode::Exclude, ClipNonTextMode::Include] {
            let r = copied(&root, vec![sub.clone()], mode);
            assert_eq!(r.files, 2, ".git file {git_file}: {}", r.text);
            assert!(r.text.contains("sub/a.txt") && r.text.contains("sub/d/b.txt"), "{}", r.text);
            assert!(!r.text.contains("c.txt") && !r.text.contains("HEAD"), "{}", r.text);
        }
        assert_parity(&root, &[], std::slice::from_ref(&sub), &Settings::default());
    }
}

#[test]
fn a_path_through_git_metadata_is_read_where_it_lands() {
    let (_tmp, root) = project(false);
    let through = root.join(".git").join("..").join("sub");
    assert_eq!(leaves(&scan(&root, std::slice::from_ref(&through))), 2);
    assert_eq!(copied(&root, vec![through], ClipNonTextMode::Exclude).files, 2);
}

#[test]
fn several_repository_folders_copy_whole_or_in_part() {
    let (_tmp, root) = project(false);
    let r = copied(&root, vec![root.join("sub"), root.join("other/e.txt")], ClipNonTextMode::Exclude);
    assert_eq!(r.files, 3, "{}", r.text);
    let r = copied(&root, vec![root.join("sub"), root.join("other")], ClipNonTextMode::Exclude);
    assert_eq!(r.files, 4, "{}", r.text);
}

#[test]
fn the_project_root_leaves_nested_repositories_out() {
    let (_tmp, root) = project(false);
    assert_eq!(leaves(&scan(&root, std::slice::from_ref(&root))), 1);
    let r = copied(&root, vec![root.clone()], ClipNonTextMode::Exclude);
    assert_eq!(r.files, 1, "{}", r.text);
    assert!(r.text.contains("top.txt"));
}

#[test]
fn git_metadata_is_neither_listed_nor_copied() {
    for git_file in [false, true] {
        let (_tmp, root) = project(git_file);
        let git = root.join("sub/.git");
        let inside = if git_file { git.clone() } else { git.join("config") };
        for p in [git.clone(), inside.clone(), root.join(".git")] {
            assert_eq!(leaves(&scan(&root, std::slice::from_ref(&p))), 0, "picker {}", p.display());
            let r = copied(&root, vec![p.clone()], ClipNonTextMode::Exclude);
            assert_eq!(r.files, 0, "{}: {}", p.display(), r.text);
            assert!(r.skipped > 0, "{} is named, not a silent Nothing to copy", p.display());
        }
    }
}

fn spelled(project: &Path, roots: &[PathBuf], p: &Path) -> String {
    // The export spells under the roots' real folders; a link keeps its own name.
    let real = |p: &Path| dunce::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let mut all = vec![real(project)];
    all.extend(roots.iter().map(|r| real(r)));
    // A root's real folder, the path below it as selected.
    let under = std::iter::once(project).chain(roots.iter().map(PathBuf::as_path)).filter(|r| p.starts_with(r));
    let p = match under.max_by_key(|r| r.as_os_str().len()) {
        Some(root) => real(root).join(p.strip_prefix(root).unwrap()),
        None => p.to_path_buf(),
    };
    ide_clip::paths::to_clipboard_path_from_roots(&all, p, Some(all[0].as_path()))
}

fn scan_leaves(project: &Path, roots: &[PathBuf], nodes: &[ClipScanNode], out: &mut BTreeSet<String>) {
    for n in nodes {
        if n.dir {
            assert!(!n.collapsed, "fixtures hold no cache folder");
            scan_leaves(project, roots, &n.children, out);
        } else {
            out.insert(spelled(project, roots, &n.path));
        }
    }
}

/// What the picker lists for `paths` is what their copy writes, file for file (Include: non-text files too).
fn assert_parity(project: &Path, roots: &[PathBuf], paths: &[PathBuf], settings: &Settings) {
    let cancel = ide_core::CancellationToken::default();
    let mut listed = BTreeSet::new();
    let tree = copy_scan(project, roots, paths, false, settings, &cancel).unwrap();
    scan_leaves(project, roots, &tree, &mut listed);
    let source = ClipCopySource::Files { paths: paths.to_vec() };
    let r = copy_in_with(project, roots, source, settings, ClipNonTextMode::Include).unwrap();
    let copied: BTreeSet<String> =
        r.text.lines().filter_map(|l| l.strip_prefix("// file: ")).map(str::to_string).collect();
    // A file over the size limit is written as a placeholder, which `files` does not count.
    assert_eq!(listed, copied, "{paths:?}");

    // Unticked: the first listed file; the rest go as the picker sends them (`pathsToCopy`).
    let Some(first) = first_leaf(&tree) else { return };
    let mut sent = Vec::new();
    for n in &tree {
        picked(n, &first, &mut sent);
    }
    let source = ClipCopySource::Files { paths: sent.clone() };
    let r = copy_in_with(project, roots, source, settings, ClipNonTextMode::Include).unwrap();
    let copied: BTreeSet<String> =
        r.text.lines().filter_map(|l| l.strip_prefix("// file: ")).map(str::to_string).collect();
    listed.remove(&spelled(project, roots, &first));
    assert_eq!(listed, copied, "{paths:?} less {} as {sent:?}", first.display());
}

fn first_leaf(nodes: &[ClipScanNode]) -> Option<PathBuf> {
    nodes.iter().find_map(|n| if n.dir { first_leaf(&n.children) } else { Some(n.path.clone()) })
}

/// `pathsToCopy` with every leaf but `off` ticked: a whole folder goes as itself, else its ticked children.
fn picked(n: &ClipScanNode, off: &Path, out: &mut Vec<PathBuf>) -> bool {
    if !n.dir {
        if n.path == off {
            return false;
        }
        out.push(n.path.clone());
        return true;
    }
    let start = out.len();
    let mut all = true;
    for c in &n.children {
        all &= picked(c, off, out);
    }
    if all && out.len() > start {
        out.truncate(start);
        out.push(n.path.clone());
    }
    all
}

#[cfg(unix)]
#[test]
fn git_metadata_in_any_spelling_stays_out() {
    let (_tmp, root) = project(false);
    write(&root.join("sub/.GIT./config"), "[core]\n");
    write(&root.join("sub/.git /HEAD"), "ref\n");
    for paths in [vec![root.join("sub")], vec![root.join("sub/a.txt"), root.join("sub/d")]] {
        assert_parity(&root, &[], &paths, &Settings::default());
    }
    let r = copied(&root, vec![root.join("sub")], ClipNonTextMode::Include);
    assert_eq!(r.files, 2, "{}", r.text);
    assert_eq!(copied(&root, vec![root.join("sub/.GIT.")], ClipNonTextMode::Exclude).files, 0);
}

// Windows trims a trailing dot or space from a name, so these spellings only exist elsewhere.
#[cfg(unix)]
#[test]
fn a_collapsed_folder_counts_no_git_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("ws");
    write(&root.join("normal/one.txt"), "1");
    write(&root.join("normal/node_modules/demo/x.txt"), "x");
    write(&root.join("normal/node_modules/demo/.GIT./config"), "[core]");
    write(&root.join("normal/node_modules/demo/.git "), "gitdir: x");
    let tree = scan(&root, &[root.join("normal")]);
    let modules = tree[0].children.iter().find(|c| c.name == "node_modules").unwrap();
    assert!(modules.collapsed);
    assert_eq!(modules.files, 1);
    let r = copied(&root, vec![root.join("normal")], ClipNonTextMode::Exclude);
    assert_eq!(r.files, 2);
}

/// A linked worktree kept under another repository's `.git` folder copies like any project.
#[test]
fn a_project_below_a_git_folder_copies() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join(".git").join("wt").join("proj");
    write(&root.join("src/a.txt"), "a");
    let init = std::process::Command::new("git").args(["init", "-q"]).current_dir(&root).status().unwrap();
    assert!(init.success());
    write(&root.join("src/b.txt"), "b");
    let src = root.join("src");
    assert_eq!(leaves(&scan(&root, std::slice::from_ref(&src))), 2);
    assert_eq!(copied(&root, vec![src.clone()], ClipNonTextMode::Exclude).files, 2);
    assert_eq!(copied(&root, vec![src.join("a.txt")], ClipNonTextMode::Exclude).files, 1);
    // Its own metadata still stays out.
    assert!(scan(&root, &[root.join(".git")]).is_empty());
}

/// Outside the project a path is its own root: its `.git` is still refused, and named.
#[test]
fn git_metadata_outside_the_project_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let root = base.join("ws");
    write(&root.join("top.txt"), "t");
    write(&base.join("ext/.git/config"), "[core]");
    let config = base.join("ext/.git/config");
    assert!(scan(&root, std::slice::from_ref(&config)).is_empty());
    let r = copied(&root, vec![config], ClipNonTextMode::Exclude);
    assert_eq!((r.files, r.skipped), (0, 1));
}
