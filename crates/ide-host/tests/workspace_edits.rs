mod common;

use ide_core::{IdeEvent, SharedSink, WorkspaceEdit, error::ErrorKind};
use ide_host::{Host, HostConfig, ops};
use parking_lot::Mutex;
use serde_json::json;
use std::sync::Arc;

mod rename_tracking {
    use super::*;
    use ide_core::FileEdit;
    use std::{
        fs,
        path::{Path, PathBuf},
        process::Command,
    };

    fn git(root: &Path, args: &[&str]) -> String {
        let out = Command::new("git").current_dir(root).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    struct Fixture {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        host: Host,
        events: Arc<Mutex<Vec<IdeEvent>>>,
    }

    impl Fixture {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let root = dunce::canonicalize(tmp.path()).unwrap().join("project");
            fs::create_dir(&root).unwrap();
            git(&root, &["init", "-q"]);
            let events: Arc<Mutex<Vec<IdeEvent>>> = Arc::default();
            let capture = events.clone();
            let sink: SharedSink = Arc::new(move |event| capture.lock().push(event));
            let host =
                Host::new(HostConfig { sink_for: Box::new(move |_| sink.clone()), ..common::host_config(tmp.path()) });
            host.trust.decide(&root, true, false).unwrap();
            host.open_project("main", &root).unwrap().refresh_repositories();
            Self { _tmp: tmp, root, host, events }
        }
        fn edit(&self, pairs: &[(&str, &str)]) -> WorkspaceEdit {
            WorkspaceEdit {
                files: pairs
                    .iter()
                    .map(|(from, to)| FileEdit::Rename {
                        from: self.root.join(from).into(),
                        to: self.root.join(to).into(),
                    })
                    .collect(),
                ..Default::default()
            }
        }
        async fn apply(&self, pairs: &[(&str, &str)]) -> u32 {
            ops::lsp::apply_workspace_edit(&self.host, "main", self.edit(pairs)).await.unwrap();
            self.events
                .lock()
                .iter()
                .rev()
                .find_map(|e| match e {
                    IdeEvent::WorkspaceEditApplied { id, .. } => Some(*id),
                    _ => None,
                })
                .unwrap()
        }
        async fn undo(&self, id: u32) {
            ops::lsp::undo_workspace_edit(&self.host, "main", id).await.unwrap();
        }
        async fn redo(&self, id: u32) {
            ops::lsp::redo_workspace_edit(&self.host, "main", id).await.unwrap();
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn workspace_rename_tracks_staged_content_and_history_through_undo_and_redo() {
        let f = Fixture::new();
        let old = f.root.join("src/Old.java");
        fs::create_dir(old.parent().unwrap()).unwrap();
        fs::write(&old, "staged\n").unwrap();
        git(&f.root, &["add", "src/Old.java"]);
        fs::write(&old, "working\n").unwrap();
        fs::write(f.root.join("src/planned"), "intent").unwrap();
        git(&f.root, &["add", "-N", "src/planned"]);
        let project = f.host.project("main").unwrap();
        project.history.record_event(&old, "history", "before rename").unwrap();
        let id =
            f.apply(&[("src", "moved"), ("moved/Old.java", "moved/New.java"), ("moved/planned", "moved/later")]).await;
        let check = |path: &str, intent: &str, staged: &str| {
            assert_eq!(git(&f.root, &["show", &format!(":{path}")]), staged);
            assert_eq!(fs::read_to_string(f.root.join(path)).unwrap(), "working\n");
            assert!(project.history.list(&f.root.join(path)).unwrap().iter().any(|e| e.label == "before rename"));
            assert!(git(&f.root, &["ls-files", "--debug", "--", intent]).contains("flags: 20004000"));
            assert_eq!(git(&f.root, &["ls-files"]).lines().count(), 2);
        };
        check("moved/New.java", "moved/later", "staged\n");
        let final_path = f.root.join("moved/New.java");
        fs::write(&final_path, "later staged\n").unwrap();
        git(&f.root, &["add", "moved/New.java"]);
        fs::write(final_path, "working\n").unwrap();
        f.undo(id).await;
        check("src/Old.java", "src/planned", "later staged\n");
        f.redo(id).await;
        check("moved/New.java", "moved/later", "later staged\n");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn excluded_directory_move_leaves_an_earlier_index_entry_at_its_original_path() {
        let f = Fixture::new();
        fs::create_dir(f.root.join("d")).unwrap();
        fs::write(f.root.join("d/q"), "unchanged").unwrap();
        fs::write(f.root.join("x"), "tracked").unwrap();
        git(&f.root, &["add", "x", "d/q"]);
        git(&f.root, &["update-index", "--assume-unchanged", "d/q"]);

        let id = f.apply(&[("x", "d/x"), ("d", "e")]).await;
        assert_eq!(fs::read_to_string(f.root.join("e/x")).unwrap(), "tracked");
        assert_eq!(git(&f.root, &["ls-files"]), "d/q\nx\n");
        f.undo(id).await;
        assert_eq!(fs::read_to_string(f.root.join("x")).unwrap(), "tracked");
        assert_eq!(git(&f.root, &["ls-files"]), "d/q\nx\n");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rejected_and_untracked_renames_leave_the_destinations_revision_alone() {
        let f = Fixture::new();
        let dest = f.root.join("b");
        fs::write(f.root.join("u"), "untracked").unwrap();
        fs::write(&dest, "staged b").unwrap();
        fs::write(f.root.join("tracked"), "tracked revision").unwrap();
        git(&f.root, &["add", "b", "tracked"]);
        let history = &f.host.project("main").unwrap().history;
        history.record_event(&dest, "old b", "previous b").unwrap();
        let prior_index = fs::read(f.root.join(".git/index")).unwrap();
        assert!(ops::lsp::apply_workspace_edit(&f.host, "main", f.edit(&[("u", "b")])).await.is_err());
        assert_eq!(fs::read(f.root.join(".git/index")).unwrap(), prior_index);
        assert!(!f.events.lock().iter().any(|e| matches!(e, IdeEvent::WorkspaceEditApplied { .. })));
        fs::remove_file(&dest).unwrap();
        let id = f.apply(&[("u", "b"), ("tracked", "moved")]).await;
        assert_eq!(git(&f.root, &["ls-files"]), "b\nmoved\n");
        f.undo(id).await;
        assert_eq!(git(&f.root, &["ls-files"]), "b\ntracked\n");
        assert_eq!(git(&f.root, &["show", ":b"]), "staged b");
        assert!(history.list(&dest).unwrap().iter().any(|e| e.label == "previous b"));
        assert!(!history.list(&f.root.join("u")).unwrap().iter().any(|e| e.label == "previous b"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_mid_commit_error_restores_the_file_without_moving_its_history() {
        struct OccupyDestination(PathBuf);
        impl ide_workspace::documents::DocumentObserver for OccupyDestination {
            fn saved(&self, _: ide_core::DocId, path: &Path, _: &str) {
                if path == self.0.join("note") && self.0.join("b").is_file() {
                    fs::write(self.0.join("c"), "occupied").unwrap();
                }
            }
        }

        let f = Fixture::new();
        fs::write(f.root.join("a"), "working").unwrap();
        fs::write(f.root.join("note"), "old").unwrap();
        let project = f.host.project("main").unwrap();
        project.history.record_event(&f.root.join("a"), "working", "before").unwrap();
        project.documents.add_observer(Arc::new(OccupyDestination(f.root.clone())));
        let mut edit = f.edit(&[("a", "b"), ("b", "c")]);
        // Only the real save runs the observer. The destination is still free during preflight.
        edit.files.insert(
            1,
            FileEdit::Edit {
                path: f.root.join("note").into(),
                edits: vec![ide_core::TextEdit {
                    range: ide_core::Range::new(ide_core::Pos::new(0, 0), ide_core::Pos::new(0, 3)),
                    new_text: "edited".into(),
                }],
                version: None,
            },
        );
        let error = ops::lsp::apply_workspace_edit(&f.host, "main", edit).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(f.root.join("a")).unwrap(), "working");
        assert_eq!(fs::read_to_string(f.root.join("note")).unwrap(), "old");
        let has_revision =
            |path: &str| project.history.list(&f.root.join(path)).unwrap().iter().any(|e| e.label == "before");
        assert!(has_revision("a"));
        assert!(!has_revision("b") && !has_revision("c"));

        let id = f.apply(&[("a", "b"), ("b", "c")]).await;
        assert!(has_revision("c"));
        assert!(!has_revision("a") && !has_revision("b"));
        f.undo(id).await;
        assert!(has_revision("a") && !has_revision("c"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn case_only_renames_restore_the_spelling_on_disk_and_in_the_index() {
        let f = Fixture::new();
        fs::write(f.root.join("Old.java"), "one").unwrap();
        git(&f.root, &["add", "Old.java"]);
        let assert_name = |name: &str| {
            assert!(fs::read_dir(&f.root).unwrap().any(|e| e.unwrap().file_name() == name));
            assert_eq!(git(&f.root, &["ls-files"]), format!("{name}\n"));
        };
        let id = f.apply(&[("Old.java", "old.java")]).await;
        assert_name("old.java");
        f.undo(id).await;
        assert_name("Old.java");
        f.redo(id).await;
        assert_name("old.java");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_rename_chain_leaves_history_owned_by_intermediate_names_at_those_names() {
        let f = Fixture::new();
        fs::write(f.root.join("a"), "a").unwrap();
        git(&f.root, &["add", "a"]);
        let h = &f.host.project("main").unwrap().history;
        for (name, label) in [("a", "first"), ("b", "previous middle"), ("c", "previous destination")] {
            h.record_event(&f.root.join(name), "same content", label).unwrap();
        }
        let has =
            |name: &str, label: &str| h.list(&f.root.join(name)).unwrap().iter().any(|entry| entry.label == label);
        let id = f.apply(&[("a", "b"), ("b", "c")]).await;
        assert!(has("c", "first") && has("b", "previous middle") && has("c", "previous destination"));
        assert!(!has("c", "previous middle"));
        f.undo(id).await;
        assert!(has("a", "first") && has("b", "previous middle") && has("c", "previous destination"));
        f.redo(id).await;
        assert_eq!(git(&f.root, &["ls-files"]), "c\n");
        assert!(has("c", "first") && has("b", "previous middle") && has("c", "previous destination"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn swapping_two_names_through_a_temporary_path_reverses_both_index_entries() {
        let f = Fixture::new();
        fs::write(f.root.join("a"), "first").unwrap();
        fs::write(f.root.join("b"), "second").unwrap();
        git(&f.root, &["add", "a", "b"]);
        let check = |a: &str, b: &str| {
            assert_eq!(git(&f.root, &["show", ":a"]), a);
            assert_eq!(git(&f.root, &["show", ":b"]), b);
            assert_eq!(git(&f.root, &["ls-files"]), "a\nb\n");
        };
        let id = f.apply(&[("a", "temp"), ("b", "a"), ("temp", "b")]).await;
        check("second", "first");
        f.undo(id).await;
        check("first", "second");
        f.redo(id).await;
        check("second", "first");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_recreated_file_does_not_inherit_the_deleted_files_staged_revision() {
        let f = Fixture::new();
        fs::write(f.root.join("a"), "first").unwrap();
        fs::write(f.root.join("other"), "other").unwrap();
        git(&f.root, &["add", "a", "other"]);
        let mut edit = f.edit(&[("a", "temp"), ("temp", "last"), ("other", "renamed")]);
        edit.files.splice(
            1..1,
            [
                FileEdit::Delete { path: f.root.join("temp").into(), recursive: false },
                FileEdit::Create { path: f.root.join("temp").into(), overwrite: false },
            ],
        );
        ops::lsp::apply_workspace_edit(&f.host, "main", edit).await.unwrap();
        assert_eq!(fs::read(f.root.join("last")).unwrap(), b"");
        assert_eq!(git(&f.root, &["ls-files"]), "a\nrenamed\n");
        assert_eq!(git(&f.root, &["show", ":a"]), "first");
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn renaming_a_dangling_symlink_moves_its_index_entry() {
        let f = Fixture::new();
        std::os::unix::fs::symlink("missing", f.root.join("old-link")).unwrap();
        git(&f.root, &["add", "old-link"]);
        let id = f.apply(&[("old-link", "new-link")]).await;
        assert_eq!(git(&f.root, &["show", ":new-link"]), "missing");
        f.undo(id).await;
        assert_eq!(git(&f.root, &["show", ":old-link"]), "missing");
        assert_eq!(fs::read_link(f.root.join("old-link")).unwrap(), Path::new("missing"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preview_apply_and_grouped_undo_use_the_shared_host_commands() {
    let tmp = tempfile::tempdir().unwrap();
    let first = tmp.path().join("first.txt");
    let second = tmp.path().join("second.txt");
    for path in [&first, &second] {
        std::fs::write(path, "old\n").unwrap();
    }
    let events: Arc<Mutex<Vec<IdeEvent>>> = Arc::default();
    let sink: SharedSink = {
        let events = events.clone();
        Arc::new(move |event| events.lock().push(event))
    };
    let host = Host::new(HostConfig {
        local_data_dir: tmp.path().join("local-data"),
        sink_for: Box::new(move |_| sink.clone()),
        ..common::host_config(tmp.path())
    });
    host.open_light("main", &first).unwrap();
    let info = ops::doc::doc_open(&host, "main", first.clone()).await.unwrap();
    let edit: WorkspaceEdit = serde_json::from_value(json!({ "files": [
        { "kind": "edit", "path": first, "version": info.version, "edits": [{ "range": { "start": { "line": 0, "col": 0 }, "end": { "line": 0, "col": 3 } }, "new_text": "new" }] },
        { "kind": "edit", "path": second, "edits": [{ "range": { "start": { "line": 0, "col": 0 }, "end": { "line": 0, "col": 3 } }, "new_text": "new" }] }
    ] })).unwrap();
    let preview = ops::lsp::prepare_workspace_edit(&host, "main", edit.clone()).await.unwrap();
    assert_eq!(preview.preconditions.len(), 2);
    std::fs::write(&second, "own\n").unwrap();
    let error = ops::lsp::apply_workspace_edit(&host, "main", preview).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::OutOfSync);
    assert_eq!(std::fs::read_to_string(&first).unwrap(), "old\n");

    let preview = ops::lsp::prepare_workspace_edit(&host, "main", edit).await.unwrap();
    ops::lsp::apply_workspace_edit(&host, "main", preview).await.unwrap();
    assert_eq!(std::fs::read_to_string(&first).unwrap(), "new\n");
    assert_eq!(std::fs::read_to_string(&second).unwrap(), "new\n");
    let id = events
        .lock()
        .iter()
        .find_map(|event| match event {
            IdeEvent::WorkspaceEditApplied { id, .. } => Some(*id),
            _ => None,
        })
        .unwrap();
    ops::lsp::undo_workspace_edit(&host, "main", id).await.unwrap();
    assert_eq!(std::fs::read_to_string(&first).unwrap(), "old\n");
    assert_eq!(std::fs::read_to_string(&second).unwrap(), "own\n");
    assert_eq!(ops::doc::doc_snapshot(&host, "main", info.id).await.unwrap().text, "old\n");
    ops::lsp::redo_workspace_edit(&host, "main", id).await.unwrap();
    assert_eq!(std::fs::read_to_string(&first).unwrap(), "new\n");
    assert_eq!(std::fs::read_to_string(&second).unwrap(), "new\n");
    host.clear_workspace_edit_history_on_exit();
    assert_eq!(ops::lsp::undo_workspace_edit(&host, "main", id).await.unwrap_err().kind, ErrorKind::NotFound);
}

#[tokio::test(flavor = "current_thread")]
async fn contended_version_reads_do_not_block_the_async_worker() {
    use ide_core::{LanguageId, Pos, Range, RequestId};
    use ide_workspace::documents::DocumentObserver;
    use std::sync::mpsc;
    use std::time::Duration;

    struct PausedWrite {
        entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl DocumentObserver for PausedWrite {
        fn changed(
            &self,
            _: ide_core::DocId,
            _: &std::path::Path,
            _: u32,
            _: &[ide_text::AppliedChange],
            _: &dyn Fn() -> String,
        ) {
            if let Some(entered) = self.entered.lock().take() {
                let _ = entered.send(());
                self.release.lock().recv_timeout(Duration::from_secs(10)).unwrap();
            }
        }
    }

    for request_kind in 0..5 {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("main.txt");
        std::fs::write(&file, "old").unwrap();
        let host = Arc::new(Host::new(HostConfig {
            local_data_dir: tmp.path().join("local-data"),
            ..common::host_config(tmp.path())
        }));
        let project = host.open_light("main", &file).unwrap();
        let doc = project.documents.open(&file).unwrap().id;
        assert_eq!(project.documents.snapshot(doc).unwrap().language, LanguageId::plain_text());
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = mpsc::channel();
        project.documents.add_observer(Arc::new(PausedWrite {
            entered: Mutex::new(Some(entered_tx)),
            release: Mutex::new(release_rx),
        }));
        let documents = project.documents.clone();
        let writer = std::thread::spawn(move || {
            documents
                .apply_workspace_edit(
                    &serde_json::from_value(json!({ "files": [{
                "kind": "edit", "path": file, "edits": [{ "range": {
                    "start": { "line": 0, "col": 0 }, "end": { "line": 0, "col": 3 }
                }, "new_text": "new" }]
            }] }))
                    .unwrap(),
                )
                .unwrap();
        });
        entered_rx.await.unwrap();
        let (heartbeat_tx, heartbeat_rx) = mpsc::channel();
        // Always release the writer, even on the old blocking implementation.
        let watchdog = std::thread::spawn(move || {
            let responsive = heartbeat_rx.recv_timeout(Duration::from_secs(2)).is_ok();
            release_tx.send(()).unwrap();
            responsive
        });
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let _ = started_tx.send(());
            let action =
                || serde_json::from_value(json!({ "title": "test", "isPreferred": false, "server": 1 })).unwrap();
            match request_kind {
                0 => {
                    let _ = ops::lsp::lsp_code_actions(&host, "main", doc, Range::point(Pos::new(0, 0)), vec![]).await;
                }
                1 => {
                    let _ = ops::lsp::lsp_code_action_query(
                        &host,
                        "main",
                        RequestId(1),
                        doc,
                        Range::point(Pos::new(0, 0)),
                        vec![],
                    )
                    .await;
                }
                2 => {
                    let _ = ops::lsp::lsp_resolve_code_action(&host, "main", doc, action()).await;
                }
                3 => {
                    let _ = ops::lsp::lsp_apply_code_action(&host, "main", doc, action()).await;
                }
                _ => {
                    let _ =
                        ops::lsp::lsp_rename(&host, "main", RequestId(1), doc, Pos::new(0, 0), "other".into()).await;
                }
            }
        });
        started_rx.await.unwrap();
        let _ = heartbeat_tx.send(());
        task.await.unwrap();
        writer.join().unwrap();
        assert!(watchdog.join().unwrap(), "request {request_kind} blocked the only async worker");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn code_actions_skip_a_command_no_server_provides_after_their_edit() {
    use ide_lsp::types::{CodeAction, Command};
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("imports.txt");
    std::fs::write(&file, "unused\nused\n").unwrap();
    let host =
        Host::new(HostConfig { local_data_dir: tmp.path().join("local-data"), ..common::host_config(tmp.path()) });
    host.open_light("main", &file).unwrap();
    let info = ops::doc::doc_open(&host, "main", file.clone()).await.unwrap();
    // Optimize Imports as vtsls offers it: the edit, then a command its client runs itself.
    let action = |edit: bool| CodeAction {
        diagnostics: Vec::new(),
        original_diagnostics: None,
        title: "Organize Imports".into(),
        kind: Some("source.organizeImports".into()),
        is_preferred: false,
        disabled_reason: None,
        edit: edit.then(|| {
            serde_json::from_value(json!({ "files": [{ "kind": "edit", "path": file, "edits": [
                { "range": { "start": { "line": 0, "col": 0 }, "end": { "line": 1, "col": 0 } }, "new_text": "" }
            ] }] }))
            .unwrap()
        }),
        command: Some(Command {
            title: String::new(),
            command: "_typescript.didOrganizeImports".into(),
            arguments: vec![],
        }),
        data: None,
        server: ide_core::ServerId(1),
    };
    let follow_up = action(true).command.unwrap();
    let asked = ops::lsp::lsp_resolve_command(
        &host,
        "main",
        ide_core::RequestId(1),
        info.id,
        ide_core::ServerId(1),
        follow_up,
        vec![],
    )
    .await;
    assert!(matches!(asked, Ok(None)), "{asked:?}");
    ops::lsp::lsp_execute_code_action(&host, "main", ide_core::RequestId(2), info.id, action(true), vec![])
        .await
        .unwrap();
    assert_eq!(ops::doc::doc_snapshot(&host, "main", info.id).await.unwrap().text, "used\n");
    ops::lsp::lsp_apply_code_action(&host, "main", info.id, action(true)).await.unwrap();
    assert_eq!(ops::doc::doc_snapshot(&host, "main", info.id).await.unwrap().text, "");
    // Without an edit the command is the action: it still can't run.
    let ran =
        ops::lsp::lsp_execute_code_action(&host, "main", ide_core::RequestId(3), info.id, action(false), vec![]).await;
    assert!(ran.is_err(), "{ran:?}");
}
