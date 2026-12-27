//! Another program writes, stages or takes files while a paste or a commit replay runs, or Git refuses the
//! commit: nothing of theirs is replaced, and what the replay started is put back.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use ide_clip::commits::{CommitFile, CommitRecord, CommitsPayload, FileChange, NotCopiedReason, ReplayResult};
use ide_clip::gitrun::RunOptions;
use ide_clip::restore::RestoreSelection;
use ide_clip::transfer::{CanonicalRootId, CommitReplayPreview, ImportMapping, plan_import};

const CHANGED: &str = "Another program changed it after the preview, so it was left as it is";

const LEFT_OUT: &str = "Outside the sparse checkout of this repository, or marked skip-worktree";

struct Repo {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

impl Repo {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let repo = Self { _dir: dir, root };
        repo.git(&["init", "-q", "-b", "main"]);
        for (key, value) in [
            ("user.name", "Local"),
            ("user.email", "local@example.com"),
            ("commit.gpgsign", "false"),
            ("core.autocrlf", "false"),
        ] {
            repo.git(&["config", key, value]);
        }
        repo
    }

    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git").args(args).current_dir(&self.root).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(&self, path: &str) -> Option<String> {
        fs::read_to_string(self.root.join(path)).ok()
    }

    /// Commits `files` as the starting point.
    fn base(files: &[(&str, &str)]) -> Self {
        let repo = Self::new();
        for (path, text) in files {
            repo.write(path, text);
        }
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "-q", "--allow-empty", "-m", "base"]);
        repo
    }

    /// Every file outside `.git`, HEAD, the index and the status: what a failed commit must leave alone.
    fn state(&self) -> (Vec<(String, String)>, String, String) {
        fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
            for entry in fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
                if entry.is_dir() {
                    if entry.file_name().unwrap() != ".git" {
                        walk(root, &entry, out);
                    }
                } else {
                    let name = entry.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                    out.push((name, fs::read_to_string(&entry).unwrap()));
                }
            }
        }
        let mut files = Vec::new();
        walk(&self.root, &self.root, &mut files);
        files.sort();
        (files, self.git(&["ls-files", "-s"]), self.git(&["log", "--format=%H %s"]))
    }

    fn replay(&self, commits: Vec<CommitRecord>, mut after_commit: impl FnMut()) -> ReplayResult {
        let preview = CommitReplayPreview::capture(&self.root, &CommitsPayload { commits }).unwrap();
        preview.apply_observed(&RunOptions::default(), &mut |_| after_commit()).unwrap()
    }
}

fn put(path: &str, text: &str) -> CommitFile {
    CommitFile {
        path: path.into(),
        old_path: None,
        change: FileChange::Added,
        content: Some(text.into()),
        not_copied: None,
        non_text: None,
    }
}

fn del(path: &str) -> CommitFile {
    CommitFile { change: FileChange::Deleted, content: None, ..put(path, "") }
}

fn commit(message: &str, files: Vec<CommitFile>) -> CommitRecord {
    CommitRecord {
        message: format!("{message}\n"),
        author_name: "Author".into(),
        author_email: "author@example.com".into(),
        author_date: "2026-01-02T03:04:05+00:00".into(),
        files,
    }
}

#[test]
fn a_paste_leaves_files_another_program_wrote_after_the_preview() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    fs::write(root.join("over"), "previewed").unwrap();
    fs::write(root.join("over-2"), "previewed").unwrap();
    fs::write(root.join("gone"), "previewed").unwrap();
    fs::write(root.join("gone-2"), "previewed").unwrap();
    let deleted = "// This file has been deleted in this change";
    let text = format!(
        "// file: first\nfirst\n// file: new\nnew\n// file: new-2\nnew\n// file: over\nnew\n// file: over-2\nnew\n\
         // file: [DELETED] gone\n{deleted}\n// file: [DELETED] gone-2\n{deleted}"
    );
    let mapping = ImportMapping::with_primary(CanonicalRootId::new(&root).unwrap());
    let plan = plan_import(&text, "// file: $FILE_PATH", std::slice::from_ref(&root), &mapping).unwrap();
    let selection = RestoreSelection { overwrite_existing: true, ..Default::default() };
    let r = plan
        .apply_observed(
            &selection,
            &|_| true,
            &mut |op, _| {
                if op.relative_path == "first" {
                    for name in ["new", "over", "gone"] {
                        fs::write(root.join(name), "external").unwrap();
                    }
                }
            },
            &mut |path| assert!(path.ends_with("gone-2")),
        )
        .unwrap();

    for name in ["new", "over", "gone"] {
        assert_eq!(fs::read_to_string(root.join(name)).unwrap(), "external", "{name}");
    }
    assert_eq!(fs::read_to_string(root.join("new-2")).unwrap().trim_end(), "new");
    assert_eq!(fs::read_to_string(root.join("over-2")).unwrap().trim_end(), "new");
    assert!(!root.join("gone-2").exists());
    assert_eq!((r.created_count, r.overwritten_count, r.deleted_count), (2, 1, 1));
    assert_eq!(r.errors, ["new", "over", "gone"].map(|name| format!("{name}: {CHANGED}")));
    assert_eq!(r.total_skipped(), 3);
}

#[test]
fn a_replay_stops_at_a_file_another_program_wrote_after_the_commit_before() {
    let two = || vec![commit("one", vec![put("a", "1")]), commit("two", vec![put("a", "2"), put("b", "2"), del("c")])];
    // (what the other program does, the path named)
    type Outside = fn(&Repo);
    let cases: [(Outside, &str); 5] = [
        (|r| r.write("b", "external"), "b"),
        (|r| r.write("a", "external"), "a"),
        (|r| r.write("c", "external"), "c"),
        (|r| fs::remove_file(r.root.join("c")).unwrap(), "c"),
        // Staged only: the worktree is as the preview showed it.
        (
            |r| {
                r.write("b", "staged");
                r.git(&["add", "b"]);
                fs::remove_file(r.root.join("b")).unwrap();
            },
            "b",
        ),
    ];
    for (i, (outside, path)) in cases.into_iter().enumerate() {
        let repo = Repo::base(&[("a", "0"), ("c", "0"), ("other", "0")]);
        let mut before = None;
        let r = repo.replay(two(), || {
            outside(&repo);
            repo.write("other", "unrelated edit");
            before = Some(repo.state());
        });
        assert_eq!(r.created.len(), 1, "case {i}: {r:?}");
        let failure = r.failure.unwrap();
        assert_eq!((failure.index, failure.error), (1, format!("{path}: {CHANGED}")), "case {i}");
        assert_eq!(failure.not_restored, Vec::<String>::new(), "case {i}");
        assert_eq!(repo.state(), before.unwrap(), "case {i}");
    }

    // Unrelated edits do not stop it.
    let repo = Repo::base(&[("a", "0"), ("c", "0"), ("other", "0")]);
    let r = repo.replay(two(), || {
        repo.write("other", "unrelated edit");
        repo.write("another", "x");
        repo.git(&["add", "other"]);
    });
    assert!(r.failure.is_none(), "{r:?}");
    assert_eq!((repo.read("a"), repo.read("b"), repo.read("c")), (Some("2".into()), Some("2".into()), None));
    assert_eq!(repo.git(&["status", "--short"]), "M  other\n?? another\n");
}

/// The files each way a commit can touch them, with staged and unstaged changes of the user's own.
fn busy_repo() -> (Repo, Vec<CommitFile>) {
    let repo = Repo::base(&[("mod", "0"), ("dir/gone", "0"), ("old", "0"), ("file", "0"), ("other", "0")]);
    repo.write("mod", "staged");
    repo.write("other", "staged");
    repo.git(&["add", "mod", "other"]);
    repo.write("mod", "unstaged");
    let renamed = CommitFile { change: FileChange::Renamed, old_path: Some("old".into()), ..put("new/name", "1") };
    (repo, vec![put("mod", "1"), del("dir/gone"), renamed, del("file"), put("file/inside", "1")])
}

#[test]
fn a_commit_git_refuses_puts_files_and_index_back() {
    let (repo, files) = busy_repo();
    repo.git(&["config", "commit.gpgsign", "true"]);
    repo.git(&["config", "gpg.program", "no-such-signing-program"]);
    let before = repo.state();
    let r = repo.replay(vec![commit("signed", files)], || ());
    let failure = r.failure.unwrap();
    assert_eq!((r.created.len(), failure.not_restored), (0, Vec::new()), "{}", failure.error);
    assert_eq!(repo.state(), before);
}

#[test]
fn a_file_becomes_a_folder_and_the_user_s_staged_changes_stay() {
    let (repo, files) = busy_repo();
    let r =
        repo.replay(vec![commit("layout", files), commit("back", vec![del("file/inside"), put("file", "2")])], || ());
    assert!(r.failure.is_none(), "{r:?}");
    assert_eq!(
        repo.git(&["show", "--name-status", "--no-renames", "--format=", "HEAD^"]),
        "D\tdir/gone\nD\tfile\nA\tfile/inside\nM\tmod\nA\tnew/name\nD\told\n"
    );
    assert_eq!(repo.git(&["show", "--name-status", "--no-renames", "--format=", "HEAD"]), "A\tfile\nD\tfile/inside\n");
    assert_eq!(repo.git(&["status", "--short"]), "M  other\n");
}

#[test]
fn what_git_will_refuse_is_found_before_the_first_commit() {
    let repo = Repo::base(&[("in/a", "0"), ("out/a", "0")]);
    let batch =
        || vec![commit("one", vec![put("in/a", "1")]), commit("two", vec![put("in/b", "2"), put("out/b", "2")])];
    repo.git(&["config", "user.name", ""]);
    let before = repo.state();
    let r = repo.replay(batch(), || ());
    let failure = r.failure.unwrap();
    assert_eq!((failure.index, failure.error.as_str()), (0, "Git has no user name and email to commit with"));
    assert_eq!((r.created.len(), repo.state()), (0, before));

    repo.git(&["config", "user.name", "Local"]);
    repo.git(&["sparse-checkout", "set", "in"]);
    let before = repo.state();
    let r = repo.replay(batch(), || ());
    let failure = r.failure.unwrap();
    // Git before 2.41 cannot say so up front: the second commit is then undone.
    if r.created.is_empty() {
        assert_eq!(
            (failure.index, failure.error.as_str()),
            (1, "out/b: Outside the sparse checkout of this repository, or marked skip-worktree")
        );
        assert_eq!(repo.state(), before);
    }
    assert_eq!((failure.not_restored, repo.read("out/b"), repo.read("in/b")), (Vec::new(), None, None));
}

#[test]
fn paths_git_leaves_out_of_commits_are_refused_before_the_first_commit() {
    let moved = CommitFile {
        change: FileChange::Renamed,
        old_path: Some("in/bin".into()),
        content: None,
        not_copied: Some(NotCopiedReason::Binary),
        ..put("out/bin", "")
    };
    for (path, file) in [("out/a", del("out/a")), ("out/bin", moved)] {
        let repo = Repo::base(&[("in/a", "0"), ("out/a", "0")]);
        fs::write(repo.root.join("in/bin"), [0, 0xff, 0]).unwrap();
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "-q", "-m", "bin"]);
        repo.git(&["sparse-checkout", "set", "in"]);
        let r = repo.replay(vec![commit("one", vec![put("in/a", "1")]), commit("two", vec![file])], || ());
        assert!(r.failure.is_some(), "{path}: {r:?}");
        // Git before 2.41 finds a new path outside only when it is added.
        if path == "out/bin" && r.created.len() == 1 {
            assert_eq!(r.failure.unwrap().not_restored, Vec::<String>::new());
        } else {
            assert_eq!((r.created.len(), r.failure.unwrap().error), (0, format!("{path}: {LEFT_OUT}")));
        }
        assert!(repo.root.join("in/bin").exists());
    }

    // A tracked file the user keeps local changes in.
    for file in [put("config", "1"), del("config")] {
        let repo = Repo::base(&[("config", "0")]);
        repo.git(&["update-index", "--skip-worktree", "config"]);
        repo.write("config", "local");
        let r = repo.replay(vec![commit("x", vec![file])], || ());
        assert_eq!((r.created.len(), r.failure.unwrap().error), (0, format!("config: {LEFT_OUT}")));
        assert_eq!(
            (repo.read("config").as_deref(), repo.git(&["ls-files", "-v"]).as_str()),
            (Some("local"), "S config\n")
        );
    }
}

#[test]
fn a_file_that_stopped_being_text_stops_the_commit_that_overwrites_it() {
    let repo = Repo::base(&[("a", "0"), ("b", "0")]);
    let r = repo.replay(
        vec![commit("one", vec![put("a", "1")]), commit("two", vec![put("b", "2"), put("c", "2")])],
        || {
            fs::write(repo.root.join("b"), [0xff, 0xfe, 0xfd]).unwrap();
        },
    );
    assert_eq!((r.created.len(), r.failure.unwrap().error), (1, format!("b: {CHANGED}")));
    assert_eq!((fs::read(repo.root.join("b")).unwrap(), repo.read("c")), (vec![0xff, 0xfe, 0xfd], None));
}

#[test]
fn a_locked_index_is_not_reported_as_not_put_back() {
    let (repo, files) = busy_repo();
    let before = repo.state();
    let lock = repo.root.join(".git/index.lock");
    let r = repo.replay(vec![commit("first", Vec::new()), commit("locked", files)], || fs::write(&lock, "").unwrap());
    fs::remove_file(&lock).unwrap();
    assert_eq!((r.created.len(), r.failure.unwrap().not_restored), (1, Vec::new()));
    let after = repo.state();
    assert_eq!((after.0, after.1), (before.0, before.1));
}

#[test]
fn an_empty_commit_git_refuses_leaves_the_index_alone() {
    let (repo, _) = busy_repo();
    repo.git(&["config", "commit.gpgsign", "true"]);
    repo.git(&["config", "gpg.program", "no-such-signing-program"]);
    let before = repo.state();
    let r = repo.replay(vec![commit("empty", Vec::new())], || ());
    assert!(r.failure.is_some(), "{r:?}");
    assert_eq!(repo.state(), before);
}

/// The file system refuses the first file of the folder that replaces `file`.
#[cfg(unix)]
#[test]
fn a_file_comes_back_when_the_folder_in_its_place_cannot_be_filled() {
    let repo = Repo::base(&[("file", "0")]);
    let before = repo.state();
    let long = "x".repeat(300);
    for inside in [format!("file/sub/{long}"), format!("file/{long}/x")] {
        let r = repo.replay(vec![commit("x", vec![del("file"), put(&inside, "1")])], || ());
        assert_eq!(r.failure.unwrap().not_restored, Vec::<String>::new());
        assert_eq!(repo.state(), before);
    }
}

/// The signing program is the other program here: it runs after the files are written, and fails the commit.
#[cfg(unix)]
#[test]
fn a_failed_commit_names_the_files_it_could_not_put_back() {
    use std::os::unix::fs::PermissionsExt;
    let repo = Repo::base(&[("mod", "0"), ("gone", "0"), ("fine", "0")]);
    let tools = tempfile::tempdir().unwrap();
    let signer = tools.path().join("signer");
    let root = repo.root.display();
    fs::write(&signer, format!("#!/bin/sh\nfor f in mod gone new; do echo external > '{root}'/$f; done\nexit 1\n"))
        .unwrap();
    fs::set_permissions(&signer, fs::Permissions::from_mode(0o755)).unwrap();
    repo.git(&["config", "commit.gpgsign", "true"]);
    repo.git(&["config", "gpg.program", signer.to_str().unwrap()]);

    let r =
        repo.replay(vec![commit("x", vec![put("mod", "1"), put("new", "1"), put("fine", "1"), del("gone")])], || ());
    let lines = r.failure.unwrap().not_restored;
    assert_eq!(lines.len(), 3, "{lines:?}");
    let reason = ": Could not be put back after the failed commit";
    assert!(lines.iter().all(|l| l.ends_with(reason)), "{lines:?}");
    assert!(lines.contains(&format!("new{reason}")), "{lines:?}");
    for name in ["mod", "gone", "new"] {
        assert_eq!(repo.read(name).as_deref(), Some("external\n"), "{name}");
    }
    assert_eq!(repo.read("fine").as_deref(), Some("0"));
    // The earlier versions are where the lines say.
    for name in ["mod", "gone"] {
        let line = lines.iter().find(|l| l.starts_with(&format!("{name} ("))).unwrap();
        let kept = line.trim_start_matches(&format!("{name} (")).trim_end_matches(reason).trim_end_matches(')');
        assert_eq!(fs::read_to_string(kept).unwrap(), "0", "{name}");
    }
}
