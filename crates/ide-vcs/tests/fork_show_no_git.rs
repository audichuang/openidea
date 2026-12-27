//! Copy Log and Diff starts no `git`. In its own process: the Git executable is a global setting.

use ide_core::CancellationToken;
use ide_vcs::fork_show::{commits_log, range_log};
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let identity = ["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgSign=false"];
    let out = Command::new("git").args(identity).args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn one_and_four_repositories_are_read_without_git() {
    let tmp = tempfile::tempdir().unwrap();
    let repos: Vec<_> = (0..4)
        .map(|n| {
            let dir = tmp.path().join(format!("r{n}"));
            std::fs::create_dir(&dir).unwrap();
            git(&dir, &["init", "-q", "-b", "main"]);
            for text in ["one\n", "two\n", "three\n"] {
                std::fs::write(dir.join("a.txt"), text).unwrap();
                git(&dir, &["add", "."]);
                git(&dir, &["commit", "-q", "-m", text.trim()]);
            }
            let ids: Vec<String> = git(&dir, &["rev-list", "HEAD"]).lines().map(Into::into).collect();
            (dir, ids)
        })
        .collect();

    ide_vcs::set_default_git_executable(Some(&tmp.path().join("no-git-here")));
    let never = CancellationToken::new();
    for (dir, ids) in &repos {
        assert!(commits_log(dir, &ids[..1], &never).unwrap().contains("+three"));
        assert!(commits_log(dir, ids, &never).unwrap().contains("+one"));
        assert!(range_log(dir, &ids[2], "refs/heads/main", &never).unwrap().contains("-one\n+three"));
    }
    // What does need Git stops at the missing executable, so the calls above did not start it.
    let error = commits_log(&repos[0].0, &["dead".repeat(10)], &never).unwrap_err();
    assert!(!error.message.contains("bad object"), "{}", error.message);
}
