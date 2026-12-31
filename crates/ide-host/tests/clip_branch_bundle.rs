//! A branch copied exactly comes back with the same commits, and a restore changes nothing else.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use ide_host::ops::clip::{copy_branch_bundle, paste_branch_bundle};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim_end().to_string()
}

fn configure(dir: &Path) {
    for (k, v) in [
        ("user.name", "Tester"),
        ("user.email", "t@example.com"),
        ("commit.gpgsign", "false"),
        ("core.autocrlf", "false"),
        ("gc.auto", "0"),
    ] {
        git(dir, &["config", k, v]);
    }
}

fn init(dir: PathBuf) -> PathBuf {
    fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    configure(&dir);
    dir
}

fn commit(dir: &Path, file: &str, content: &[u8], message: &str) {
    fs::write(dir.join(file), content).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", message]);
}

/// `main` with one commit, a clone of it, and `topic` with two merges (one with a resolved conflict), an
/// executable file, a link, a binary file and a message without a final newline.
fn source(tmp: &Path) -> (PathBuf, PathBuf) {
    let r = init(tmp.join("source"));
    commit(&r, "base.txt", b"base\n", "root");
    let to = tmp.join("clone");
    git(tmp, &["clone", "-q", "source", "clone"]);
    configure(&to);

    git(&r, &["checkout", "-q", "-b", "side"]);
    commit(&r, "side.txt", b"side\n", "side");
    git(&r, &["checkout", "-q", "-b", "topic", "main"]);
    commit(&r, "image.bin", b"\0\xff\x01", "binary");
    let link = git(&r, &["rev-parse", "HEAD:base.txt"]);
    git(&r, &["update-index", "--add", "--cacheinfo", &format!("120000,{link},link")]);
    git(&r, &["update-index", "--chmod=+x", "base.txt"]);
    git(&r, &["commit", "-q", "-m", "mode and link"]);
    git(&r, &["reset", "-q", "--hard"]);
    git(&r, &["merge", "-q", "--no-ff", "-m", "merge side", "side"]);
    git(&r, &["checkout", "-q", "-b", "clash", "main"]);
    commit(&r, "base.txt", b"theirs\n", "theirs");
    git(&r, &["checkout", "-q", "topic"]);
    commit(&r, "base.txt", b"ours\n", "ours");
    let merge = Command::new("git").args(["merge", "-q", "clash"]).current_dir(&r).output().unwrap();
    assert!(!merge.status.success(), "the merge must conflict");
    commit(&r, "base.txt", b"resolved\n", "merge clash");
    let tree = git(&r, &["rev-parse", "HEAD^{tree}"]);
    fs::write(r.join(".git/message"), "no final newline").unwrap();
    let last = git(&r, &["commit-tree", &tree, "-p", "HEAD", "-F", ".git/message"]);
    git(&r, &["reset", "-q", "--hard", &last]);
    (r, to)
}

/// Everything a restore must leave alone.
fn state(r: &Path) -> [String; 4] {
    [
        fs::read_to_string(r.join(".git/HEAD")).unwrap(),
        git(r, &["for-each-ref"]),
        git(r, &["status", "--porcelain", "--ignored"]),
        r.join(".git/FETCH_HEAD").exists().to_string(),
    ]
}

#[test]
fn a_branch_comes_back_with_the_same_commits() {
    let tmp = tempfile::tempdir().unwrap();
    let (from, to) = source(tmp.path());
    let tip = git(&from, &["rev-parse", "topic"]);
    git(&from, &["tag", "-a", "v1", "-m", "v1", "topic"]);
    // What the user is working on.
    fs::write(to.join("base.txt"), "being edited\n").unwrap();
    fs::write(to.join("staged.txt"), "staged\n").unwrap();
    git(&to, &["add", "staged.txt"]);
    let before = state(&to);

    let copied = copy_branch_bundle(&from, "topic", false).unwrap();
    assert_eq!((copied.commits, copied.base), (8, Some(git(&from, &["rev-parse", "main"]))));
    let restored = paste_branch_bundle(&to, &copied.text.replace('\n', "\r\n"), "restored").unwrap();
    assert_eq!((restored.commits, restored.switched), (8, false));
    assert_eq!(git(&to, &["rev-parse", "restored"]), tip);
    assert_eq!(git(&to, &["rev-list", "--merges", "--count", "restored"]), "2");
    git(&to, &["fsck", "--full", "--strict"]);
    git(&to, &["branch", "-D", "restored"]);
    assert_eq!(state(&to), before);
}

#[test]
fn an_entire_history_restores_into_an_empty_repository_as_a_clone_does() {
    let tmp = tempfile::tempdir().unwrap();
    let (from, _) = source(tmp.path());
    let copied = copy_branch_bundle(&from, "topic", true).unwrap();
    assert_eq!((copied.commits, &copied.base), (9, &None));
    let to = init(tmp.path().join("empty"));
    // The branch HEAD already names, which has no commit.
    let restored = paste_branch_bundle(&to, &copied.text, "main").unwrap();
    assert!(restored.switched);
    assert_eq!(git(&to, &["rev-parse", "HEAD"]), git(&from, &["rev-parse", "topic"]));
    assert_eq!(git(&to, &["status", "--porcelain"]), "");
    assert_eq!(fs::read(to.join("image.bin")).unwrap(), b"\0\xff\x01");

    let busy = init(tmp.path().join("busy"));
    fs::write(busy.join("side.txt"), "only copy\n").unwrap();
    let before = state(&busy);
    let e = paste_branch_bundle(&busy, &copied.text, "main").unwrap_err().message;
    assert!(e.contains("side.txt"), "{e}");
    assert_eq!(state(&busy), before);
    assert_eq!(fs::read(busy.join("side.txt")).unwrap(), b"only copy\n");
}

#[test]
fn a_refused_restore_changes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let (from, to) = source(tmp.path());
    git(&to, &["branch", "taken"]);
    let text = copy_branch_bundle(&from, "topic", false).unwrap().text;
    let base = git(&from, &["rev-parse", "main"]);
    let before = state(&to);
    let refused = |repo: &Path, text: &str, name: &str, why: &str| {
        let e = paste_branch_bundle(repo, text, name).unwrap_err().message;
        assert!(e.contains(why), "{name}: {e}");
    };
    // `taken` could be fast-forwarded, which a fetch into it would do.
    refused(&to, &text, "taken", "already exists");
    refused(&to, &text, "taken/below", "Nothing was restored");
    refused(&to, &text, "bad..name", "");
    refused(&to, &text[..text.len() / 2], "cut", "cut or changed");
    let at = text.find('\n').unwrap() + 100;
    let other = if &text[at..=at] == "A" { "B" } else { "A" };
    refused(&to, &format!("{}{other}{}", &text[..at], &text[at + 1..]), "changed", "cut or changed");
    refused(&to, "OpenIDEA branch bundle v1 ", "short", "no copied branch");
    assert_eq!(state(&to), before);

    let unrelated = init(tmp.path().join("unrelated"));
    commit(&unrelated, "x.txt", b"x\n", "x");
    let before = state(&unrelated);
    refused(&unrelated, &text, "restored", &base[..8]);
    assert_eq!(state(&unrelated), before);
}

#[test]
fn what_cannot_be_restored_is_not_copied() {
    let tmp = tempfile::tempdir().unwrap();
    let (from, _) = source(tmp.path());
    let e = copy_branch_bundle(&from, "main", false).unwrap_err().message;
    assert!(e.contains("No main"), "{e}");
    git(&from, &["branch", "merged", "main"]);
    let e = copy_branch_bundle(&from, "merged", false).unwrap_err().message;
    assert!(e.starts_with("merged has no commits"), "{e}");

    let url = format!("file://{}", from.to_str().unwrap().replace('\\', "/"));
    git(tmp.path(), &["clone", "-q", "--depth=2", "--branch=topic", &url, "shallow"]);
    let e = copy_branch_bundle(&tmp.path().join("shallow"), "topic", true).unwrap_err().message;
    assert!(e.contains("shallow"), "{e}");
}

#[test]
fn a_shallow_clone_that_would_lack_commits_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let (from, _) = source(tmp.path());
    let full = copy_branch_bundle(&from, "topic", true).unwrap().text;
    let since = copy_branch_bundle(&from, "topic", false).unwrap().text;
    let url = format!("file://{}", from.to_str().unwrap().replace('\\', "/"));
    // Git skips the whole bundle when it already has the last commit, without the ones before it.
    git(tmp.path(), &["clone", "-q", "--depth=1", "--no-single-branch", "--branch=topic", &url, "tip"]);
    let tip = tmp.path().join("tip");
    let before = state(&tip);
    for text in [&full, &since] {
        let e = paste_branch_bundle(&tip, text, "restored").unwrap_err().message;
        assert!(e.contains("shallow"), "{e}");
    }
    assert_eq!(state(&tip), before);
    // The missing part is before what is restored.
    git(&from, &["checkout", "-q", "main"]);
    commit(&from, "later.txt", b"later\n", "later");
    git(&from, &["checkout", "-q", "-b", "next"]);
    commit(&from, "next.txt", b"next\n", "next");
    git(tmp.path(), &["clone", "-q", "--depth=1", "--branch=main", &url, "base"]);
    let next = copy_branch_bundle(&from, "next", false).unwrap().text;
    assert_eq!(paste_branch_bundle(&tmp.path().join("base"), &next, "restored").unwrap().commits, 1);
}

#[test]
fn an_unborn_branch_beside_others_is_not_left() {
    let tmp = tempfile::tempdir().unwrap();
    let (from, to) = source(tmp.path());
    let text = copy_branch_bundle(&from, "topic", false).unwrap().text;
    git(&to, &["checkout", "-q", "--orphan", "fresh"]);
    git(&to, &["rm", "-rfq", "."]);
    fs::write(to.join("staged.txt"), "staged\n").unwrap();
    git(&to, &["add", "staged.txt"]);
    let before = state(&to);
    assert!(paste_branch_bundle(&to, &text, "fresh").unwrap_err().message.contains("already exists"));
    assert!(!paste_branch_bundle(&to, &text, "restored").unwrap().switched);
    git(&to, &["branch", "-D", "restored"]);
    assert_eq!(state(&to), before);
}

#[test]
fn a_name_that_differs_only_in_case_is_taken_where_files_ignore_case() {
    let tmp = tempfile::tempdir().unwrap();
    let (from, to) = source(tmp.path());
    let text = copy_branch_bundle(&from, "topic", false).unwrap().text;
    git(&to, &["config", "core.ignoreCase", "true"]);
    git(&to, &["pack-refs", "--all"]);
    let before = state(&to);
    assert!(paste_branch_bundle(&to, &text, "Main").unwrap_err().message.contains("already exists"));
    assert_eq!(state(&to), before);
}

#[test]
fn replaced_commits_and_a_bundle_uri_change_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let (from, to) = source(tmp.path());
    git(&from, &["bundle", "create", "-q", "../other.bundle", "side"]);
    git(&to, &["config", "fetch.bundleURI", tmp.path().join("other.bundle").to_str().unwrap()]);
    git(&from, &["replace", "--graft", "topic"]);
    let copied = copy_branch_bundle(&from, "topic", true).unwrap();
    assert_eq!(copied.commits, 9);
    let refs = git(&to, &["for-each-ref"]);
    assert_eq!(paste_branch_bundle(&to, &copied.text, "restored").unwrap().commits, 9);
    git(&to, &["branch", "-D", "restored"]);
    assert_eq!(git(&to, &["for-each-ref"]), refs);
}
