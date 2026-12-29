//! Restoring branch commits never costs the user a file, a running `git am` or a changed commit.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use ide_host::ops::clip::{ClipBranchRestore, copy_branch_series, paste_branch_series};

fn git_ok(dir: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .args(args)
        .current_dir(dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim_end().to_string()
}

fn init(dir: &Path) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    configure(dir)
}

fn configure(dir: &Path) -> PathBuf {
    for (k, v) in [
        ("user.name", "Tester"),
        ("user.email", "t@example.com"),
        ("commit.gpgsign", "false"),
        ("core.autocrlf", "false"),
        ("gc.auto", "0"),
    ] {
        git(dir, &["config", k, v]);
    }
    dir.to_path_buf()
}

fn commit(dir: &Path, file: &str, content: &str, message: &str) {
    let path = dir.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
    git(dir, &["add", "-A", "-f"]);
    git(dir, &["commit", "-q", "--cleanup=verbatim", "-m", message]);
}

/// A repository on `topic`, one commit after `main`.
fn start(dir: &Path) -> PathBuf {
    let r = init(dir);
    commit(&r, "base.txt", "one\ntwo\nthree\nfour\nfive\nsix\nseven\n", "root");
    git(&r, &["checkout", "-q", "-b", "topic"]);
    r
}

fn copy(r: &Path) -> String {
    copy_branch_series(r, "topic", None, false).unwrap().text
}

fn paste(r: &Path, text: &str) -> Result<ClipBranchRestore, String> {
    paste_branch_series(r, text, "restored", false).map_err(|e| e.message)
}

/// Every commit of `rev`: tree, author, author date and message.
fn commits(r: &Path, rev: &str) -> String {
    git(r, &["log", "--format=%T %an <%ae> %ad%n%B%n--", rev])
}

fn read(r: &Path, file: &str) -> String {
    fs::read_to_string(r.join(file)).unwrap()
}

/// What a failed restore must leave as it was.
fn state(r: &Path) -> (String, String, String, String) {
    (
        fs::read_to_string(r.join(".git/HEAD")).unwrap(),
        git(r, &["for-each-ref"]),
        git(r, &["status", "--porcelain", "--ignored"]),
        git(r, &["worktree", "list"]),
    )
}

/// Copies `topic`, restores it from `main` and expects the same commits.
fn round_trip(r: &Path) {
    let text = copy(r);
    git(r, &["checkout", "-q", "main"]);
    paste(r, &text).unwrap();
    assert_eq!(commits(r, "restored"), commits(r, "topic"));
    assert_eq!(git(r, &["rev-parse", "--abbrev-ref", "HEAD"]), "restored");
    assert_eq!(git(r, &["status", "--porcelain"]), "");
}

#[test]
fn a_failed_restore_keeps_an_ignored_file() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "build.txt", "branch\n", "add build");
    commit(&r, "later.txt", "branch\n", "add later");
    let text = copy(&r);
    git(&r, &["checkout", "-q", "main"]);
    fs::write(r.join(".git/info/exclude"), "build.txt\n").unwrap();
    fs::write(r.join("build.txt"), "only local copy\n").unwrap();
    fs::write(r.join("later.txt"), "blocked\n").unwrap();
    let before = state(&r);
    let e = paste(&r, &text).unwrap_err();
    assert!(e.contains("build.txt") && e.contains("later.txt"), "{e}");
    assert_eq!(read(&r, "build.txt"), "only local copy\n");
    assert_eq!(read(&r, "later.txt"), "blocked\n");
    assert_eq!(state(&r), before);
}

#[test]
fn a_restore_does_not_overwrite_an_ignored_file() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "build.txt", "branch\n", "add build");
    let text = copy(&r);
    git(&r, &["checkout", "-q", "main"]);
    fs::write(r.join(".git/info/exclude"), "build.txt\n").unwrap();
    fs::write(r.join("build.txt"), "only local copy\n").unwrap();
    let before = state(&r);
    let e = paste(&r, &text).unwrap_err();
    assert!(e.contains("build.txt"), "{e}");
    assert_eq!(read(&r, "build.txt"), "only local copy\n");
    assert_eq!(state(&r), before);
}

#[test]
fn the_users_own_git_am_survives_a_restore() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "a.txt", "branch\n", "a");
    let text = copy(&r);
    git(&r, &["checkout", "-q", "main"]);
    commit(&r, "a.txt", "other\n", "clash");
    let patch = tmp.path().join(".git/own.patch");
    fs::write(&patch, &text).unwrap();
    assert!(!git_ok(&r, &["am", patch.to_str().unwrap()]));
    assert!(r.join(".git/rebase-apply").is_dir());
    let before = state(&r);
    paste(&r, &text).unwrap_err();
    assert!(r.join(".git/rebase-apply/next").is_file());
    assert_eq!(state(&r), before);
}

#[test]
fn a_failed_restore_returns_to_the_branch_or_the_detached_commit() {
    for detached in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let r = start(tmp.path());
        commit(&r, "a.txt", "branch\n", "a");
        commit(&r, "a.txt", "branch 2\n", "a again");
        let text = copy(&r);
        git(&r, &["checkout", "-q", "main"]);
        commit(&r, "a.txt", "other\n", "clash");
        if detached {
            git(&r, &["checkout", "-q", "--detach"]);
        }
        let before = state(&r);
        let e = paste_branch_series(&r, &text, "restored", true).unwrap_err().message;
        assert_eq!(state(&r), before);
        assert_eq!(read(&r, "a.txt"), "other\n");
        assert!(!e.contains("git am --"), "{e}");
    }
}

#[test]
fn a_restore_from_a_detached_head_works() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "a.txt", "branch\n", "a");
    let text = copy(&r);
    git(&r, &["checkout", "-q", "--detach", "main"]);
    assert_eq!(paste(&r, &text).unwrap().commits, 1);
    assert_eq!(commits(&r, "restored"), commits(&r, "topic"));
}

#[test]
fn an_empty_commit_is_restored() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    git(&r, &["commit", "-q", "--allow-empty", "-m", "empty first", "-m", "with a body"]);
    commit(&r, "a.txt", "a\n", "a");
    git(&r, &["commit", "-q", "--allow-empty", "-m", "empty last"]);
    round_trip(&r);
}

#[test]
fn line_endings_and_trailing_spaces_are_restored() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "crlf.txt", "l1\r\nl2\r\n", "crlf");
    commit(&r, "crlf.txt", "l1\r\nl2 \r\nl3\n", "mixed");
    commit(&r, "space.txt", "x  \n\n\n", "space");
    git(&r, &["config", "apply.whitespace", "fix"]);
    round_trip(&r);
}

#[test]
fn subjects_keep_their_tags_and_lines() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    for (i, m) in
        ["[FIX] keep", "Re: reply", "[PATCH] odd", "one\ntwo\n\nbody", "修正 😀\n第二行", ""].iter().enumerate()
    {
        fs::write(r.join(format!("{i}.txt")), "x\n").unwrap();
        git(&r, &["add", "-A"]);
        git(&r, &["commit", "-q", "--cleanup=verbatim", "--allow-empty-message", "-m", m]);
    }
    round_trip(&r);
}

#[test]
fn a_restore_leaves_an_ignored_file_of_a_submodule_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let sub = init(&tmp.path().join("lib"));
    commit(&sub, "a.txt", "a\n", "one");
    let r = start(&tmp.path().join("app"));
    git(&r, &["checkout", "-q", "main"]);
    git(&r, &["-c", "protocol.file.allow=always", "submodule", "--quiet", "add", sub.to_str().unwrap(), "lib"]);
    git(&r, &["commit", "-q", "-m", "submodule"]);
    git(&r, &["branch", "-f", "topic"]);
    git(&r, &["checkout", "-q", "topic"]);
    let lib = configure(&r.join("lib"));
    commit(&lib, "output", "incoming\n", "track output");
    git(&r, &["commit", "-q", "-am", "update"]);
    let text = copy(&r);
    git(&r, &["checkout", "-q", "main"]);
    git(&lib, &["checkout", "-q", "HEAD~1"]);
    git(&lib, &["config", "core.excludesFile", ""]);
    let info = PathBuf::from(git(&lib, &["rev-parse", "--absolute-git-dir"])).join("info");
    fs::create_dir_all(&info).unwrap();
    fs::write(info.join("exclude"), "output\n").unwrap();
    fs::write(lib.join("output"), "only local copy\n").unwrap();
    git(&r, &["config", "submodule.recurse", "true"]);
    paste(&r, &text).unwrap();
    assert_eq!(read(&lib, "output"), "only local copy\n");
}

#[test]
fn a_name_below_another_branch_changes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "a.txt", "a\n", "a");
    let text = copy(&r);
    git(&r, &["checkout", "-q", "main"]);
    let before = state(&r);
    paste_branch_series(&r, &text, "topic/restored", false).unwrap_err();
    assert_eq!(state(&r), before);
    paste_branch_series(&r, &text, "topic", false).unwrap_err();
    assert_eq!(state(&r), before);
}

#[cfg(unix)]
#[test]
fn a_failing_checkout_hook_does_not_hide_the_restore() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "a.txt", "a\n", "a");
    let text = copy(&r);
    git(&r, &["checkout", "-q", "main"]);
    let hook = r.join(".git/hooks/post-checkout");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(paste(&r, &text).unwrap().commits, 1);
    assert_eq!(git(&r, &["rev-parse", "--abbrev-ref", "HEAD"]), "restored");
}

/// Git LFS, for one, stops a checkout when an object cannot be fetched.
#[test]
fn a_filter_that_stops_the_switch_puts_the_files_back() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "new/one.txt", "branch\n", "one");
    commit(&r, "z.bin", "pointer\n", "filtered");
    commit(&r, ".gitattributes", "*.bin filter=broken\n", "attributes");
    git(&r, &["rm", "-q", "base.txt"]);
    git(&r, &["commit", "-q", "-m", "remove"]);
    let text = copy(&r);
    git(&r, &["checkout", "-q", "main"]);
    commit(&r, "other.txt", "tracked\n", "other");
    git(&r, &["config", "filter.broken.smudge", "exit 1"]);
    git(&r, &["config", "filter.broken.required", "true"]);
    // A local change Git was told not to see, in a file the commits leave alone.
    git(&r, &["update-index", "--assume-unchanged", "other.txt"]);
    fs::write(r.join("other.txt"), "local\n").unwrap();
    let before = state(&r);
    paste_branch_series(&r, &text, "restored", true).unwrap_err();
    assert_eq!(state(&r), before);
    assert_eq!(read(&r, "other.txt"), "local\n");
    assert_eq!(read(&r, "base.txt"), "one\ntwo\nthree\nfour\nfive\nsix\nseven\n");
    // With the filter repaired, nothing left behind is in the way.
    git(&r, &["config", "filter.broken.smudge", "cat"]);
    assert_eq!(paste_branch_series(&r, &text, "restored", true).unwrap().commits, 4);
}

#[cfg(unix)]
#[test]
fn a_switch_refused_after_the_files_were_written_is_undone() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "a.txt", "a\n", "a");
    commit(&r, "base.txt", "changed\n", "b");
    let text = copy(&r);
    git(&r, &["checkout", "-q", "main"]);
    let hook = r.join(".git/hooks/reference-transaction");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\n[ \"$1\" = prepared ] && grep -q ' HEAD$' && exit 1\nexit 0\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let before = state(&r);
    paste(&r, &text).unwrap_err();
    assert_eq!(state(&r), before);
}

/// Another process holds the index: Git stops before it writes a file, so there is nothing to put back.
#[test]
fn a_switch_stopped_by_a_locked_index_is_not_undone() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "a.txt", "a\n", "a");
    let text = copy(&r);
    git(&r, &["checkout", "-q", "main"]);
    fs::write(r.join(".git/index.lock"), "").unwrap();
    let e = paste(&r, &text).unwrap_err();
    fs::remove_file(r.join(".git/index.lock")).unwrap();
    assert!(e.contains("index.lock") && !e.contains("halfway"), "{e}");
    assert!(!r.join("a.txt").exists());
    assert_eq!(git(&r, &["branch", "--list", "restored"]).trim(), "");
}

/// In a sparse checkout Git overwrites a file outside the chosen folders, whatever the options say.
#[test]
fn a_sparse_checkout_keeps_local_files() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "dir/keep.txt", "keep\n", "keep");
    git(&r, &["branch", "-f", "main"]);
    commit(&r, "out/local.ini", "incoming\n", "ini");
    let text = copy(&r);
    git(&r, &["checkout", "-q", "main"]);
    git(&r, &["sparse-checkout", "set", "--cone", "dir"]);
    fs::create_dir_all(r.join("out")).unwrap();
    fs::write(r.join("out/local.ini"), "only local copy\n").unwrap();
    let before = state(&r);
    let e = paste(&r, &text).unwrap_err();
    assert!(e.contains("out/local.ini"), "{e}");
    assert_eq!(state(&r), before);
    assert_eq!(read(&r, "out/local.ini"), "only local copy\n");
}

#[test]
fn a_file_in_the_way_of_an_unborn_branch_is_reported() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(&tmp.path().join("from"));
    let text = copy_branch_series(&r, "topic", None, true).unwrap().text;
    let to = init(&tmp.path().join("to"));
    fs::write(to.join("base.txt"), "mine\n").unwrap();
    let before = state(&to);
    let e = paste_branch_series(&to, &text, "main", false).unwrap_err().message;
    assert!(e.contains("base.txt"), "{e}");
    assert_eq!(state(&to), before);
    assert_eq!(read(&to, "base.txt"), "mine\n");
}

/// `git am` leaves out a patch whose changes are already there, and still succeeds.
#[test]
fn a_commit_that_is_already_there_is_not_dropped_silently() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "a.txt", "a\n", "a");
    commit(&r, "b.txt", "b\n", "b");
    let text = copy(&r);
    git(&r, &["checkout", "-q", "main"]);
    commit(&r, "a.txt", "a\n", "the same change");
    let before = state(&r);
    let e = paste_branch_series(&r, &text, "restored", true).unwrap_err().message;
    assert!(e.contains("1 of 2"), "{e}");
    assert_eq!(state(&r), before);
}

#[test]
fn a_submodule_is_not_replaced_by_a_file() {
    // The file takes the submodule's place, or that of a folder above it.
    for at in ["lib", "lib/sub"] {
        submodule_replaced(at);
    }
}

fn submodule_replaced(at: &str) {
    let tmp = tempfile::tempdir().unwrap();
    let sub = init(&tmp.path().join("sub"));
    commit(&sub, "a.txt", "a\n", "one");
    let other = start(&tmp.path().join("other"));
    commit(&other, "lib", "a file\n", "lib");
    let text = copy_branch_series(&other, "topic", None, true).unwrap().text;
    let r = init(&tmp.path().join("app"));
    git(&r, &["-c", "protocol.file.allow=always", "submodule", "--quiet", "add", sub.to_str().unwrap(), at]);
    git(&r, &["commit", "-q", "-m", "submodule"]);
    fs::write(r.join(".git/modules").join(at).join("info/exclude"), "notes\n").unwrap();
    fs::write(r.join(at).join("notes"), "only local copy\n").unwrap();
    let before = state(&r);
    let e = paste(&r, &text).unwrap_err();
    assert!(e.contains("lib"), "{e}");
    assert_eq!(state(&r), before);
    assert_eq!(read(&r.join(at), "notes"), "only local copy\n");
}

/// Conflicts must stop a restore, also where the user lets Git settle them.
#[test]
fn a_conflict_is_not_settled_by_a_merge_setting() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "base.txt", "one\ntwo\nthree\nbranch\nfive\nsix\nseven\n", "branch");
    let text = copy(&r);
    git(&r, &["checkout", "-q", "main"]);
    commit(&r, "base.txt", "one\ntwo\nthree\nmine\nfive\nsix\nseven\n", "mine");
    git(&r, &["config", "merge.default", "union"]);
    let before = state(&r);
    paste_branch_series(&r, &text, "restored", true).unwrap_err();
    assert_eq!(state(&r), before);
}

/// ClipCode for VS Code runs `git am --3way` on what is copied here.
#[test]
fn plain_git_am_reads_the_copied_text() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "a.txt", "a\n", "修正一個標題很長很長很長很長很長很長很長很長很長很長很長很長很長的問題 😀\n\n內文");
    commit(&r, "b.txt", "b\n", "b");
    let patch = tmp.path().join(".git/text.patch");
    fs::write(&patch, copy(&r)).unwrap();
    git(&r, &["checkout", "-q", "-b", "plain", "main"]);
    git(&r, &["am", "-q", "--3way", patch.to_str().unwrap()]);
    assert_eq!(commits(&r, "plain"), commits(&r, "topic"));
}

#[test]
fn a_locked_head_changes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "a.txt", "a\n", "a");
    let text = copy(&r);
    git(&r, &["checkout", "-q", "main"]);
    fs::write(r.join(".git/HEAD.lock"), "").unwrap();
    let before = state(&r);
    paste(&r, &text).unwrap_err();
    assert_eq!(state(&r), before);
}

/// The base commit is missing and HEAD changed the same file elsewhere: `git am` merges, which reads files.
#[test]
fn a_patch_that_needs_a_merge_restores_on_head() {
    let tmp = tempfile::tempdir().unwrap();
    let r = init(tmp.path());
    let lines = |third: &str, fifth: &str| format!("1\n2\n{third}\n4\n{fifth}\n6\n7\n8\n9\n10\n");
    commit(&r, "a.txt", &lines("3", "5"), "root");
    git(&r, &["checkout", "-q", "-b", "topic"]);
    commit(&r, "a.txt", &lines("three", "5"), "third");
    let text = copy(&r);
    git(&r, &["checkout", "-q", "main"]);
    commit(&r, "a.txt", &lines("3", "five"), "fifth");
    paste_branch_series(&r, &text, "restored", true).unwrap();
    assert_eq!(read(&r, "a.txt"), lines("three", "five"));
}

/// Settings a user keeps per folder (`includeIf "gitdir:"`) or per worktree hold for a restore too.
#[test]
fn the_committer_is_the_one_of_the_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "a.txt", "a\n", "a");
    let text = copy(&r);
    git(&r, &["checkout", "-q", "main"]);
    git(&r, &["config", "extensions.worktreeConfig", "true"]);
    git(&r, &["config", "--worktree", "user.email", "work@example.com"]);
    git(&r, &["config", "--worktree", "user.name", "At Work"]);
    paste(&r, &text).unwrap();
    assert_eq!(
        git(&r, &["log", "-1", "--format=%cn <%ce> %an <%ae>"]),
        "At Work <work@example.com> Tester <t@example.com>"
    );
}

#[test]
fn a_cover_letter_is_not_a_commit() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "a.txt", "a\n", "a");
    git(&r, &["commit", "-q", "--allow-empty", "-m", "nothing"]);
    let base = format!("--base={}", git(&r, &["rev-parse", "main"]));
    let text = git(&r, &["format-patch", "--stdout", "--cover-letter", &base, "main..topic"]) + "\n";
    git(&r, &["checkout", "-q", "main"]);
    assert_eq!(paste(&r, &text).unwrap().commits, 2);
    assert_eq!(commits(&r, "restored"), commits(&r, "topic"));
}

#[test]
fn the_users_git_config_does_not_change_the_result() {
    for (key, value) in [
        ("format.noprefix", "true"),
        ("diff.noprefix", "true"),
        ("diff.mnemonicPrefix", "true"),
        ("format.signOff", "true"),
        ("format.coverLetter", "true"),
        ("format.subjectPrefix", "TEAM"),
        ("format.attach", "true"),
        ("format.numbered", "true"),
        ("format.useAutoBase", "true"),
        ("format.from", "Someone <s@example.com>"),
        ("format.headers", "X-Team: one"),
        ("format.signature", ""),
        ("format.mboxrd", "true"),
        ("diff.context", "0"),
        ("diff.submodule", "log"),
        ("mailinfo.scissors", "true"),
        ("mailinfo.quotedCR", "strip"),
        ("am.threeWay", "false"),
        ("core.autocrlf", "true"),
        ("i18n.commitEncoding", "ISO-8859-1"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let r = start(tmp.path());
        commit(&r, "crlf.txt", "a\r\nb\r\n", "crlf");
        commit(&r, "inner/test.txt", "line  \n", "file\n\ntext\n\n-- >8 --\n\nmore");
        commit(&r, "base.txt", "one\ntwo\nthree\nFOUR\nfive\nsix\nseven\n", "修正 middle");
        git(&r, &["config", key, value]);
        let text = copy(&r);
        git(&r, &["checkout", "-q", "main"]);
        let done = paste(&r, &text).unwrap_or_else(|e| panic!("{key}: {e}"));
        assert_eq!(done.commits, 3, "{key}");
        git(&r, &["config", "--unset", key]);
        assert_eq!(commits(&r, "restored"), commits(&r, "topic"), "{key}");
    }
}

#[test]
fn an_entire_history_restores_into_a_new_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(&tmp.path().join("from"));
    commit(&r, "a.txt", "a\n", "a");
    let text = copy_branch_series(&r, "topic", None, true).unwrap().text;
    // The new branch may be the one the empty repository is already on.
    for name in ["restored", "main"] {
        let to = init(&tmp.path().join(name));
        assert_eq!(paste_branch_series(&to, &text, name, false).unwrap().commits, 2);
        assert_eq!(commits(&to, name), commits(&r, "topic"));
        assert_eq!(git(&to, &["status", "--porcelain"]), "");
    }
}

#[test]
fn an_entire_history_restored_from_a_subfolder_replaces_every_file() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(&tmp.path().join("from"));
    let text = copy_branch_series(&r, "topic", None, true).unwrap().text;
    let to = init(&tmp.path().join("to"));
    commit(&to, "sub/k.txt", "k\n", "other");
    commit(&to, "top.txt", "top\n", "other 2");
    paste_branch_series(&to.join("sub"), &text, "restored", false).unwrap();
    assert_eq!(commits(&to, "restored"), commits(&r, "topic"));
    assert_eq!(git(&to, &["status", "--porcelain"]), "");
}

/// Git's newer ref storage keeps `HEAD` elsewhere, also for the folder a restore works in.
#[test]
fn a_reftable_repository_restores() {
    let tmp = tempfile::tempdir().unwrap();
    // Git 2.45 or later.
    if !git_ok(tmp.path(), &["init", "-q", "-b", "main", "--ref-format=reftable", "to"]) {
        return;
    }
    let r = start(&tmp.path().join("from"));
    commit(&r, "a.txt", "a\n", "a");
    let full = copy_branch_series(&r, "topic", None, true).unwrap().text;
    let to = configure(&tmp.path().join("to"));
    paste_branch_series(&to, &full, "full", false).unwrap();
    assert_eq!(commits(&to, "full"), commits(&r, "topic"));
    git(&to, &["checkout", "-q", "-b", "base", "full~1"]);
    let since = copy_branch_series(&to, "full", Some("base"), false).unwrap().text;
    paste(&to, &since).unwrap();
    assert_eq!(commits(&to, "restored"), commits(&r, "topic"));
}

#[test]
fn a_patch_from_another_tool_restores_without_its_prefix() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "a.txt", "a\n", "[FIX] a");
    git(&r, &["commit", "-q", "--allow-empty", "-m", "nothing"]);
    // What ClipCode for VS Code copies.
    let base = format!("--base={}", git(&r, &["rev-parse", "main"]));
    let text = git(&r, &["format-patch", "--stdout", &base, "main..topic"]) + "\n";
    git(&r, &["checkout", "-q", "main"]);
    paste(&r, &text).unwrap();
    assert_eq!(commits(&r, "restored"), commits(&r, "topic"));
    // The same text after an application turned its line ends to CRLF.
    git(&r, &["checkout", "-q", "main"]);
    paste_branch_series(&r, &text.replace('\n', "\r\n"), "crlf", false).unwrap();
    assert_eq!(commits(&r, "crlf"), commits(&r, "topic"));
}

/// Each message on a commit of its own.
#[test]
fn every_message_is_restored_byte_for_byte() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    let messages = [
        "title\n\nbefore\n---\nafter\n",
        "title\n\nIndex: abc\n",
        "title\n\ndiff --git a/x b/x\n+line\n",
        "title\n\n--- a/file\nrest\n",
        "title\n\nFrom: Someone Else <e@example.org>\n\nbody\n",
        "title\n\nDate: Mon, 1 Jan 2001 00:00:00 +0000\nbody\n",
        "title\n\nSubject: another\n",
        "title\n\n[PATCH] body\n",
        "title\n\ntrailing  \n\n\ntwo blanks above, two below\n\n\n",
        "  leading blanks\n",
        "title\n\n    indented\n",
        "title\n\n-- \nfooter\n",
        "title\n\nbase-commit: 0123456789abcdef0123456789abcdef01234567\n",
        "multi\nline\n\nbody\n",
        "[PATCH 1/2] a title like Git's\n",
        "修正 😀 a title long enough that Git would break it into several lines of the mail\n",
        "title\n\nFrom 0123456789abcdef0123456789abcdef01234567 Mon Sep 17 00:00:00 2001\nFrom: A <a@b.c>\nSubject: [PATCH] x\n\ny\n",
    ];
    for (i, message) in messages.iter().enumerate() {
        commit(&r, &format!("{i}.txt"), "x\n", message);
        git(&r, &["commit", "-q", "--allow-empty", "--cleanup=verbatim", "-m", message]);
    }
    git(&r, &["commit", "-q", "--allow-empty", "--allow-empty-message", "-m", ""]);
    commit(&r, "last.txt", "x\n", "last");
    let raw = |rev: &str| git(&r, &["log", "--format=%T%n%an %ae %ad%n%B|", &format!("main..{rev}")]);
    let text = copy(&r);
    git(&r, &["checkout", "-q", "main"]);
    paste(&r, &text).unwrap();
    assert_eq!(raw("restored"), raw("topic"));
    // An application may turn every line end into CRLF.
    git(&r, &["checkout", "-q", "main"]);
    paste_branch_series(&r, &text.replace('\n', "\r\n"), "crlf", false).unwrap();
    assert_eq!(raw("crlf"), raw("topic"));
}

/// Big5, whatever .gitattributes says, and a function name Git cuts inside a character.
#[test]
fn files_that_are_not_utf_8_are_restored() {
    let tmp = tempfile::tempdir().unwrap();
    let r = init(tmp.path());
    let line = b"\xa4\xa4\xa4\xe5\n";
    fs::write(r.join("old.txt"), line.repeat(20)).unwrap();
    fs::write(r.join("gone.txt"), line).unwrap();
    let long = format!("{}\n{}", "中文函式名稱".repeat(20), "x\n".repeat(20));
    commit(&r, "text.txt", &long, "root");
    git(&r, &["checkout", "-q", "-b", "topic"]);
    fs::write(r.join("add.txt"), line).unwrap();
    commit(&r, "text.txt", &format!("{long}more\n"), "add");
    git(&r, &["mv", "old.txt", "new.txt"]);
    git(&r, &["rm", "-q", "gone.txt"]);
    fs::write(r.join("new.txt"), [line.repeat(20), b"\xa4\xe5\n".to_vec()].concat()).unwrap();
    commit(&r, ".gitattributes", "*.txt diff\n", "rename and delete");
    fs::write(r.join("add.txt"), [&line[..], &line[..]].concat()).unwrap();
    commit(&r, "binary.txt", "a\0b\n", "change");
    round_trip(&r);
    let changed = git(&r, &["diff", "--stat", "topic", "restored"]);
    assert_eq!(changed, "");
}

#[test]
fn a_text_that_lost_its_end_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    for n in ["1", "2", "3"] {
        commit(&r, n, "x\n", n);
    }
    let text = copy(&r);
    git(&r, &["checkout", "-q", "main"]);
    let before = state(&r);
    let last = text.rfind("\nFrom ").unwrap() + 1;
    for (kept, error) in [(&text[..last], "holds 2 of 3"), (&text[..text.len() - 40], "middle of a commit")] {
        let e = paste(&r, kept).unwrap_err();
        assert!(e.contains(error), "{e}");
        assert_eq!(state(&r), before);
    }
    let first = text.find("\nFrom ").unwrap() + 1;
    let e = paste(&r, &text[first..]).unwrap_err();
    assert!(e.contains("holds 2 of 3"), "{e}");
}

#[test]
fn a_branch_without_a_common_commit_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    git(&r, &["checkout", "-q", "--orphan", "alone"]);
    commit(&r, "a.txt", "x\n", "alone");
    let e = copy_branch_series(&r, "alone", None, false).unwrap_err().message;
    assert!(e.contains("alone and main have no common commit"), "{e}");
    git(&r, &["checkout", "-q", "topic"]);
    commit(&r, "b.txt", "x\n", "topic");
    git(&r, &["checkout", "-q", "main"]);
    commit(&r, "c.txt", "x\n", "main");
    let shallow = tmp.path().join("shallow");
    let url = format!("file://{}", r.display());
    git(tmp.path(), &["clone", "-q", "--depth=1", "--no-single-branch", &url, "shallow"]);
    git(&shallow, &["branch", "topic", "origin/topic"]);
    let e = copy_branch_series(&shallow, "topic", None, false).unwrap_err().message;
    assert!(e.contains("shallow"), "{e}");
}

#[test]
fn text_that_only_starts_like_a_mail_is_no_series() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    let e = paste(&r, "From abcdef0 here is what I found\n").unwrap_err();
    assert!(e.contains("holds no branch commits"), "{e}");
}

#[test]
fn a_tag_with_the_branch_name_is_not_copied() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "tagged.txt", "x\n", "tagged");
    git(&r, &["tag", "topic"]);
    git(&r, &["tag", "-f", "main"]);
    commit(&r, "wanted.txt", "x\n", "wanted");
    let copied = copy_branch_series(&r, "topic", None, false).unwrap();
    assert_eq!(copied.commits, 2);
    assert!(copied.text.contains("Subject: [PATCH 2/2] wanted"), "{}", copied.text);
}

/// Copies `topic` (with `full` its entire history) and restores it where only its base is known, here and with
/// plain `git am`. Expects the branch's files, and returns the titles.
fn round_trip_of_merges(r: &Path, full: bool) -> Vec<String> {
    let objects = git(r, &["count-objects"]);
    let copied = copy_branch_series(r, "topic", None, full).unwrap();
    assert_eq!(git(r, &["count-objects"]), objects, "copying wrote to the repository");
    assert!(copied.flattened, "the user is not told that the merge is gone");
    let tmp = tempfile::tempdir().unwrap();
    let to = init(&tmp.path().join("to"));
    if let Some(base) = &copied.base {
        git(r, &["tag", "-f", "sent", base]);
        git(&to, &["fetch", "-q", "--no-tags", &format!("file://{}", r.display()), "refs/tags/sent"]);
        git(&to, &["reset", "-q", "--hard", "FETCH_HEAD"]);
        git(&to, &["branch", "plain"]);
    }
    let made = paste_branch_series(&to, &copied.text, "restored", false).unwrap().commits;
    let range = copied.base.as_ref().map_or("restored".to_string(), |b| format!("{b}..restored"));
    let titles: Vec<String> =
        git(&to, &["log", "--reverse", "--format=%s", &range]).lines().map(str::to_string).collect();
    assert_eq!((made as usize, copied.commits as usize), (titles.len(), titles.len()));

    fs::write(tmp.path().join("mbox"), &copied.text).unwrap();
    match copied.base {
        Some(_) => git(&to, &["switch", "-q", "plain"]),
        None => git(&to, &["switch", "-q", "--orphan", "plain"]),
    };
    git(&to, &["am", "-q", "--3way", "../mbox"]);
    for rev in ["restored^{tree}", "plain^{tree}"] {
        assert_eq!(git(&to, &["rev-parse", rev]), git(r, &["rev-parse", "topic^{tree}"]), "{rev}");
    }
    titles
}

/// `topic` with the branch `side` merged into it; `git format-patch` leaves merges out.
fn merged(tmp: &Path) -> PathBuf {
    let r = start(tmp);
    git(&r, &["checkout", "-q", "-b", "side"]);
    commit(&r, "side.txt", "x\n", "side");
    git(&r, &["checkout", "-q", "topic"]);
    commit(&r, "topic.txt", "x\n", "topic");
    git(&r, &["merge", "-q", "--no-ff", "-m", "merge side", "side"]);
    r
}

#[test]
fn a_clean_merge_restores_as_its_commits() {
    let tmp = tempfile::tempdir().unwrap();
    let r = merged(tmp.path());
    let mut titles = round_trip_of_merges(&r, false);
    titles.sort();
    assert_eq!(titles, ["side", "topic"]);
}

#[test]
fn a_file_only_a_merge_added_is_restored() {
    let tmp = tempfile::tempdir().unwrap();
    let r = merged(tmp.path());
    fs::write(r.join("only-at-merge.txt"), "x\n").unwrap();
    git(&r, &["add", "-A"]);
    git(&r, &["commit", "-q", "--amend", "--no-edit"]);
    commit(&r, "after.txt", "x\n", "after");
    let titles = round_trip_of_merges(&r, false);
    assert_eq!((titles.len(), titles[3].as_str()), (4, "merge side"));
    assert_eq!(round_trip_of_merges(&r, true).len(), 5);
}

/// The usual shape of a long-lived branch: main merged into it, with a conflict settled there.
#[test]
fn a_merge_that_settled_a_conflict_is_restored() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "base.txt", "topic\n", "topic");
    git(&r, &["checkout", "-q", "main"]);
    commit(&r, "base.txt", "main\n", "on main");
    git(&r, &["checkout", "-q", "topic"]);
    assert!(!git_ok(&r, &["merge", "-q", "main"]));
    commit(&r, "base.txt", "both\n", "merge main");
    commit(&r, "after.txt", "x\n", "after");
    assert_eq!(round_trip_of_merges(&r, false), ["topic", "merge main", "after"]);
    assert_eq!(round_trip_of_merges(&r, true), ["root", "topic", "merge main", "after"]);
}

/// A branch that is nothing but a merge.
#[test]
fn a_range_of_only_a_merge_is_restored() {
    let tmp = tempfile::tempdir().unwrap();
    let r = merged(tmp.path());
    fs::write(r.join("extra.txt"), "x\n").unwrap();
    git(&r, &["add", "-A"]);
    git(&r, &["commit", "-q", "--amend", "--no-edit"]);
    git(&r, &["branch", "-f", "main", "topic^2"]);
    let titles = round_trip_of_merges(&r, false);
    assert_eq!(titles, ["topic", "merge side"]);
}

#[test]
fn a_copy_names_the_messages_other_tools_cut() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "a.txt", "x\n", "fine\n\n----\n- a list\n");
    assert!(copy_branch_series(&r, "topic", None, false).unwrap().cut.is_empty());
    commit(&r, "b.txt", "x\n", "title\n\nabove\n---\nbelow");
    let copied = copy_branch_series(&r, "topic", None, false).unwrap();
    assert_eq!(copied.cut, [git(&r, &["rev-parse", "--short=8", "topic"])]);
    assert!(!copied.flattened && !copied.squashed && copied.lossy.is_empty());
}

/// The side branch's second change fits only with a file version the other repository never had.
#[test]
fn commits_that_need_versions_the_other_side_lacks_are_restored() {
    let tmp = tempfile::tempdir().unwrap();
    let r = init(tmp.path());
    let lines = |changed: &[usize]| {
        (1..=14).map(|n| if changed.contains(&n) { format!("new {n}\n") } else { format!("{n}\n") }).collect::<String>()
    };
    let at = |second: &str, args: &[&str]| {
        let date = format!("2024-01-01T00:00:{second}Z");
        let done = Command::new("git").args(args).current_dir(&r).env("GIT_COMMITTER_DATE", date).status().unwrap();
        assert!(done.success());
    };
    commit(&r, "a.txt", &lines(&[]), "root");
    git(&r, &["checkout", "-q", "-b", "side"]);
    git(&r, &["checkout", "-q", "-b", "topic"]);
    fs::write(r.join("a.txt"), lines(&[1])).unwrap();
    at("01", &["commit", "-q", "-a", "-m", "topic"]);
    git(&r, &["checkout", "-q", "side"]);
    fs::write(r.join("a.txt"), lines(&[12])).unwrap();
    at("02", &["commit", "-q", "-a", "-m", "side 1"]);
    fs::write(r.join("a.txt"), lines(&[3, 12])).unwrap();
    at("03", &["commit", "-q", "-a", "-m", "side 2"]);
    git(&r, &["checkout", "-q", "topic"]);
    // The first and the third line are too close for Git to merge by itself.
    let _ = git_ok(&r, &["merge", "-q", "--no-commit", "side"]);
    fs::write(r.join("a.txt"), lines(&[1, 3, 12])).unwrap();
    at("04", &["commit", "-q", "-a", "-m", "merge side"]);
    round_trip_of_merges(&r, false);
    round_trip_of_merges(&r, true);
}

/// With this setting the end of a file's patch can look like the summary above the first one.
#[test]
fn a_patch_that_looks_like_a_mail_is_not_cut() {
    let tmp = tempfile::tempdir().unwrap();
    let r = init(tmp.path());
    git(&r, &["config", "diff.suppressBlankEmpty", "true"]);
    commit(&r, "A", "--\nnext\n\n", "root");
    git(&r, &["checkout", "-q", "-b", "topic"]);
    fs::write(r.join("A"), "next\n\n").unwrap();
    commit(&r, "B", "b\n", "both");
    round_trip(&r);
}

#[test]
fn an_author_named_like_an_address_is_restored() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    for (i, author) in
        ["a@b.c <1+a@users.example.org>", "\"Q\" (x) <q@example.org>", "修 <x@example.org>"].iter().enumerate()
    {
        fs::write(r.join(i.to_string()), "x\n").unwrap();
        git(&r, &["add", "-A"]);
        git(&r, &["commit", "-q", "-m", "x", "--author", author]);
    }
    round_trip(&r);
}

/// Its message is all that has a patch.
#[test]
fn a_patch_quoted_by_an_empty_commit_is_not_applied() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "extra.txt", "x\n", "extra");
    let quoted = git(&r, &["format-patch", "-1", "--stdout"]);
    git(&r, &["reset", "-q", "--hard", "main"]);
    let message = format!("title\n\n---\n{quoted}\n");
    git(&r, &["commit", "-q", "--allow-empty", "--cleanup=verbatim", "-m", &message]);
    let e = copy_branch_series(&r, "topic", None, false).unwrap_err().message;
    assert!(e.contains("quotes a patch"), "{e}");
}

/// Text other tools and earlier versions write is read as Git reads it.
#[test]
fn format_patch_text_of_any_origin_is_restored() {
    let tmp = tempfile::tempdir().unwrap();
    let r = init(tmp.path());
    git(&r, &["config", "diff.suppressBlankEmpty", "true"]);
    commit(&r, "A", "--\nnext\n\n", "root");
    git(&r, &["checkout", "-q", "-b", "topic"]);
    fs::write(r.join("A"), "next\n\n").unwrap();
    commit(&r, "B", "b\n", "both");
    commit(&r, "C", "c\n", "last");
    // What is not known about the whole: commits before the first, the end of the last, the count.
    for (i, (options, unknown)) in [
        (&["--base=main", "--signature=ClipCode"][..], (0, false, false)),
        (&["--base=main", "--signature=ClipCode", "--start-number=3"], (0, false, false)),
        (&["--base=main", "--no-stat"], (0, false, false)),
        (&["--base=main", "--signature=my sig"], (0, false, false)),
        (&["--base=main", "--subject-prefix=RFC PATCH v2"], (0, false, false)),
        (&["--base=main", "--no-signature"], (0, true, false)),
        (&["--base=main", "--no-numbered"], (0, false, true)),
        (&["--start-number=3"], (2, false, false)),
    ]
    .iter()
    .enumerate()
    {
        git(&r, &["checkout", "-q", "main"]);
        let mut args = vec!["format-patch", "--stdout"];
        args.extend(*options);
        args.push("main..topic");
        let text = git(&r, &args) + "\n";
        let name = format!("restored{i}");
        let on_head = !options.contains(&"--base=main");
        let made =
            paste_branch_series(&r, &text, &name, on_head).unwrap_or_else(|e| panic!("{options:?}: {}", e.message));
        assert_eq!((made.commits, commits(&r, &name)), (2, commits(&r, "topic")), "{options:?}");
        assert_eq!((made.maybe_missing, made.open_end, made.unnumbered), *unknown, "{options:?}");
    }
}

/// The text of an earlier version, or of another tool, which lost its end.
#[test]
fn format_patch_text_that_lost_its_end_is_not_restored_as_whole() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "a.txt", "x\n", "one");
    fs::write(r.join("b.txt"), "x\n").unwrap();
    commit(&r, "c.txt", "x\n", "two");
    git(&r, &["checkout", "-q", "main"]);
    let before = state(&r);
    for signature in ["--signature=ClipCode", "--signature=2.54.0"] {
        let text = git(&r, &["format-patch", "--stdout", "--base=main", signature, "main..topic"]) + "\n";
        for end in ["diff --git a/c.txt", "-- \n"] {
            let e = paste(&r, &text[..text.rfind(end).unwrap()]).unwrap_err();
            assert!(e.contains("middle of a commit"), "{signature} {end}: {e}");
            assert_eq!(state(&r), before);
        }
    }
    // One commit alone has nothing to compare with.
    let text = git(&r, &["format-patch", "--stdout", "-1", "--signature=ClipCode", "topic"]);
    let made = paste_branch_series(&r, &text[..text.rfind("diff --git a/c.txt").unwrap()], "part", true).unwrap();
    assert!(made.open_end);
}

#[test]
fn a_range_cut_by_a_shallow_clone_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "t1.txt", "x\n", "T1");
    commit(&r, "t2.txt", "x\n", "T2");
    git(&r, &["checkout", "-q", "main"]);
    commit(&r, "m.txt", "x\n", "M");
    git(&r, &["checkout", "-q", "topic"]);
    git(&r, &["merge", "-q", "--no-edit", "main"]);
    let url = format!("file://{}", r.display());
    git(tmp.path(), &["clone", "-q", "--depth=2", "--no-single-branch", "-b", "topic", &url, "shallow"]);
    let shallow = tmp.path().join("shallow");
    git(&shallow, &["branch", "main", "origin/main"]);
    let e = copy_branch_series(&shallow, "topic", None, false).unwrap_err().message;
    assert!(e.contains("shallow"), "{e}");
}

/// The conflict is settled with the branch's own version, so the merge changes nothing along the branch.
#[test]
fn a_merge_without_changes_leaves_no_empty_patch() {
    let tmp = tempfile::tempdir().unwrap();
    let r = start(tmp.path());
    commit(&r, "base.txt", "topic\n", "topic");
    git(&r, &["checkout", "-q", "main"]);
    commit(&r, "base.txt", "main\n", "on main");
    git(&r, &["checkout", "-q", "topic"]);
    git(&r, &["merge", "-q", "-s", "ours", "-m", "merge main", "main"]);
    commit(&r, "after.txt", "x\n", "after");
    assert_eq!(round_trip_of_merges(&r, false), ["topic", "after"]);
}

/// Git ends the lines of a mail its own way, so the message is not where it was in the commit.
#[test]
fn a_patch_quoted_with_crlf_is_not_applied() {
    let tmp = tempfile::tempdir().unwrap();
    let r = init(tmp.path());
    commit(&r, "important.txt", "x\n", "root");
    git(&r, &["checkout", "-q", "-b", "topic"]);
    git(&r, &["rm", "-q", "important.txt"]);
    git(&r, &["commit", "-q", "-m", "gone"]);
    let mail = git(&r, &["format-patch", "-1", "--stdout"]);
    git(&r, &["reset", "-q", "--hard", "main"]);
    let quoted = &mail[mail.find("---\n").unwrap()..];
    let message = format!("title\n\nFrom: someone\n{quoted}\n").replace('\n', "\r\n");
    git(&r, &["commit", "-q", "--allow-empty", "--cleanup=verbatim", "-m", &message]);
    // Either the copy says no, or the paste gives the branch's files.
    if let Ok(copied) = copy_branch_series(&r, "topic", None, false) {
        paste_branch_series(&r, &copied.text, "restored", false).unwrap();
        assert_eq!(git(&r, &["rev-parse", "restored^{tree}"]), git(&r, &["rev-parse", "topic^{tree}"]));
    }
}

/// The edge of the clone lies outside the range; the merged branch begins there by itself.
#[test]
fn a_root_commit_in_a_shallow_clone_is_copied() {
    let tmp = tempfile::tempdir().unwrap();
    let r = init(&tmp.path().join("full"));
    for i in 0..4 {
        commit(&r, &format!("{i}.txt"), "x\n", "on main");
    }
    git(&r, &["checkout", "-q", "-b", "topic"]);
    commit(&r, "topic.txt", "x\n", "on topic");
    git(&r, &["checkout", "-q", "--orphan", "vendor"]);
    git(&r, &["rm", "-q", "-r", "-f", "."]);
    commit(&r, "vendor.txt", "x\n", "vendor");
    git(&r, &["checkout", "-q", "topic"]);
    git(&r, &["merge", "-q", "--no-edit", "--allow-unrelated-histories", "vendor"]);
    let url = format!("file://{}", r.display());
    git(tmp.path(), &["clone", "-q", "--depth=3", "--no-single-branch", "-b", "topic", &url, "shallow"]);
    let shallow = tmp.path().join("shallow");
    git(&shallow, &["branch", "main", "origin/main"]);
    assert!(shallow.join(".git/shallow").exists());
    let copied = copy_branch_series(&shallow, "topic", None, false).unwrap();
    assert_eq!((copied.commits, copied.squashed), (2, false));
}
