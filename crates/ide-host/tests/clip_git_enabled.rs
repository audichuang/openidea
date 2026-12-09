mod common;

use ide_host::Host;
use ide_host::ops::clip::{
    ClipPasteApply, clip_paste_apply, clip_paste_branch_series, clip_paste_preview, copy_branch_series,
};
use ide_host::ops::project::set_settings;
use ide_workspace::settings::SettingsScope;
use std::{fs, process::Command};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disabling_git_before_confirmation_blocks_commit_replay_but_allows_file_restore() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let root = base.join("repo");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("base.txt"), "base\n").unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "Fixture"],
        vec!["config", "user.email", "fixture@example.invalid"],
        vec!["add", "base.txt"],
        vec!["commit", "-m", "base"],
    ] {
        assert!(Command::new("git").current_dir(&root).args(args).status().unwrap().success());
    }
    let series = copy_branch_series(&root, "main", None, true).unwrap();
    let host = Host::new(common::host_config(&base.join("app")));
    host.trust.decide(&root, true, false).unwrap();
    host.open_project("main", &root).unwrap();
    let text = r#"// snip-sync commits v1
{"commits":[{"message":"copy","authorName":"Fixture","authorEmail":"fixture@example.invalid","authorDate":"2026-01-01T00:00:00Z","files":[{"path":"copied.txt","change":"ADDED","content":"copied"}]}]}"#;
    let preview = clip_paste_preview(&host, "main", text.into(), None, None, false, vec![], vec![]).await.unwrap();
    set_settings(&host, "main", SettingsScope::Project, "vcs.git.enabled", "false").unwrap();
    let apply = ClipPasteApply { id: preview.id, ..Default::default() };
    let err = clip_paste_apply(&host, "main", apply).await.unwrap_err();
    assert!(err.message.contains("Git integration is disabled"), "{err:?}");
    assert!(!root.join("copied.txt").exists());
    let err = clip_paste_preview(&host, "main", text.into(), None, None, false, vec![], vec![]).await.unwrap_err();
    assert!(err.message.contains("Git integration is disabled"), "{err:?}");
    let err =
        clip_paste_branch_series(&host, "main", root.clone(), series.text, "restored".into(), false).await.unwrap_err();
    assert!(err.message.contains("Git integration is disabled"), "{err:?}");
    let file =
        clip_paste_preview(&host, "main", "// file: plain.txt\nhello\n".into(), None, None, false, vec![], vec![])
            .await
            .unwrap();
    clip_paste_apply(&host, "main", ClipPasteApply { id: file.id, ..Default::default() }).await.unwrap();
    assert_eq!(fs::read_to_string(root.join("plain.txt")).unwrap().trim_end(), "hello");
}
