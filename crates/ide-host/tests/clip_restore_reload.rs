//! A confirmed restore reloads the file in every open project, not only the one that ran it.

use ide_core::{ChangeSet, NullSink, TextChange};
use ide_host::ops::clip::{ClipPasteApply, clip_paste_apply, clip_paste_preview};
use ide_host::ops::doc::doc_remember_encoding;
use ide_host::ops::history::history_restore;
use ide_host::{Host, HostConfig};
use std::fs;
use std::path::Path;
use std::sync::Arc;

fn host(base: &Path) -> Arc<Host> {
    Arc::new(Host::new(HostConfig {
        config_dir: base.join("config"),
        data_dir: base.join("data"),
        local_data_dir: base.join("data"),
        languages: Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
        syntax: Arc::default(),
        sink_for: Box::new(|_| Arc::new(NullSink)),
        owner: |w| w,
        runtime: tokio::runtime::Handle::current(),
        project_environment: false,
    }))
}

fn prefix(text: &str) -> ChangeSet {
    ChangeSet { changes: vec![TextChange { from: 0, to: 0, insert: text.into() }] }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_reloads_the_file_in_other_open_projects() {
    let tmp = tempfile::tempdir().unwrap();
    let base = ide_core::canonicalize(tmp.path()).unwrap();
    let (a_root, b_root) = (base.join("a"), base.join("b"));
    fs::create_dir_all(&a_root).unwrap();
    fs::create_dir_all(&b_root).unwrap();
    let file = a_root.join("x.txt");
    fs::write(&file, "old\n").unwrap();
    let host = host(&base.join("app"));
    host.trust.decide(&a_root, true, false).unwrap();
    let a = host.open_project("wa", &a_root).unwrap();
    let b = host.open_project("wb", &b_root).unwrap();

    // Both windows hold the file with unsaved edits.
    let ida = a.documents.open(&file).unwrap().id;
    let idb = b.documents.open(&file).unwrap().id;
    a.documents.edit(ida, 0, prefix("// a ")).unwrap();
    b.documents.edit(idb, 0, prefix("// b ")).unwrap();

    let text = "// file: x.txt\nrestored\n".to_string();
    let preview = clip_paste_preview(&host, "wa", text, None, None, false, vec![], vec![]).await.unwrap();
    clip_paste_apply(&host, "wa", ClipPasteApply { id: preview.id, overwrite: vec![0], ..Default::default() })
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap().trim_end(), "restored");

    for (name, project, id) in [("a", &a, ida), ("b", &b, idb)] {
        let snap = project.documents.snapshot(id).unwrap();
        assert_eq!(snap.text.trim_end(), "restored", "project {name}");
        assert!(!snap.dirty, "project {name}");
        // A later save of the now-clean buffer must not bring the old edit back.
        project.documents.save(id).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap().trim_end(), "restored", "project {name}");
    }
}

/// fork: Paste and Restore writes UTF-8 over files remembered in another encoding. An open one
/// shows it, and both it and a closed one open in UTF-8 again: the remembered encoding follows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restored_utf8_replaces_a_remembered_single_byte_encoding() {
    let tmp = tempfile::tempdir().unwrap();
    let base = ide_core::canonicalize(tmp.path()).unwrap();
    let root = base.join("a");
    fs::create_dir_all(&root).unwrap();
    let host = host(&base.join("app"));
    host.trust.decide(&root, true, false).unwrap();
    let project = host.open_project("wa", &root).unwrap();
    let docs = &project.documents;
    let (open, closed) = (root.join("open.txt"), root.join("closed.txt"));
    let mut ids = Vec::new();
    for path in [&open, &closed] {
        fs::write(path, "cafe\n").unwrap();
        let id = docs.open(path).unwrap().id;
        docs.set_encoding(id, "windows-1252", true).unwrap();
        doc_remember_encoding(&host, "wa", id).await.unwrap();
        ids.push(id);
    }
    docs.close(ids[1]);

    for name in ["open.txt", "closed.txt"] {
        let text = format!("// file: {name}\ncafé\n");
        let preview = clip_paste_preview(&host, "wa", text, None, None, false, vec![], vec![]).await.unwrap();
        clip_paste_apply(&host, "wa", ClipPasteApply { id: preview.id, overwrite: vec![0], ..Default::default() })
            .await
            .unwrap();
    }

    let snap = docs.snapshot(ids[0]).unwrap();
    assert_eq!((snap.text.trim_end(), snap.encoding.as_str()), ("café", "utf-8"));
    docs.close(ids[0]);
    for path in [&open, &closed] {
        let id = docs.open(path).unwrap().id;
        let snap = docs.snapshot(id).unwrap();
        assert_eq!((snap.text.trim_end(), snap.encoding.as_str()), ("café", "utf-8"), "{}", path.display());
        docs.close(id);
        let kept = project.history.list(path).unwrap();
        assert!(
            kept.iter().any(|e| project.history.content(&e.id).unwrap().trim_end() == "café"),
            "{}",
            path.display()
        );
    }
}

async fn restore(host: &Host, text: String, overwrite: Vec<u32>) {
    let preview = clip_paste_preview(host, "wa", text, None, None, false, vec![], vec![]).await.unwrap();
    let apply = ClipPasteApply { id: preview.id, overwrite, ..Default::default() };
    let result = clip_paste_apply(host, "wa", apply).await.unwrap();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
}

/// fork: what a restore replaces or deletes, the unsaved buffer it discards and what it writes can all
/// be found in Local History, also for files its automatic snapshots leave out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restore_leaves_what_it_replaced_in_local_history() {
    let tmp = tempfile::tempdir().unwrap();
    let base = ide_core::canonicalize(tmp.path()).unwrap();
    let root = base.join("a");
    fs::create_dir_all(&root).unwrap();
    let host = host(&base.join("app"));
    host.trust.decide(&root, true, false).unwrap();
    let project = host.open_project("wa", &root).unwrap();
    let big = "0123456789abcde\n".repeat(3 * 65536);
    let names = ["closed.txt", "typed.txt", "big.txt", "crlf.txt", "gone.txt", "skipped.txt"];
    for name in names {
        let text = match name {
            "big.txt" => &big,
            "crlf.txt" => "before\r\n",
            _ => "before\n",
        };
        fs::write(root.join(name), text).unwrap();
    }
    let typed = project.documents.open(&root.join("typed.txt")).unwrap();
    project.documents.edit(typed.id, typed.version, prefix("typed ")).unwrap();

    let mut text = names[..4].iter().map(|name| format!("// file: {name}\nafter {name}\n\n")).collect::<String>();
    text += "// file: skipped.txt\nafter\n\n";
    text += "// file: [DELETED] gone.txt\n// This file has been deleted in this change\n";
    restore(&host, text, vec![0, 1, 2, 3]).await;

    // Label and content of each version kept.
    let of = |name: &str| -> Vec<(String, String)> {
        let entries = project.history.list(&root.join(name)).unwrap();
        entries.into_iter().map(|e| (e.label, project.history.content(&e.id).unwrap())).collect()
    };
    let has = |name: &str, content: &str| {
        let found = of(name);
        assert!(
            found.iter().any(|(_, text)| text == content),
            "{name}: {:?}",
            found.iter().map(|v| &v.0).collect::<Vec<_>>()
        );
    };
    assert!(!root.join("gone.txt").exists());
    for name in ["closed.txt", "typed.txt", "crlf.txt", "gone.txt"] {
        has(name, "before\n");
    }
    has("typed.txt", "typed before\n");
    has("big.txt", &big);
    for name in &names[..4] {
        has(name, &fs::read_to_string(root.join(name)).unwrap());
    }
    assert_eq!(fs::read_to_string(root.join("skipped.txt")).unwrap(), "before\n");
    assert!(!of("skipped.txt").iter().any(|(_, text)| text.starts_with("after")));
}

/// fork: the paste also restores the project's settings file, and one of its files needs its kept
/// encoding changed there: the settings file still arrives as copied, with that change on top.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restore_with_the_settings_file_writes_it_before_changing_an_encoding_in_it() {
    let tmp = tempfile::tempdir().unwrap();
    let base = ide_core::canonicalize(tmp.path()).unwrap();
    let root = base.join("a");
    fs::create_dir_all(&root).unwrap();
    let host = host(&base.join("app"));
    host.trust.decide(&root, true, false).unwrap();
    let project = host.open_project("wa", &root).unwrap();
    let file = root.join("open.txt");
    fs::write(&file, "cafe\n").unwrap();
    let id = project.documents.open(&file).unwrap().id;
    project.documents.set_encoding(id, "windows-1252", true).unwrap();
    doc_remember_encoding(&host, "wa", id).await.unwrap();
    let settings = root.join(".openidea/settings.toml");
    assert!(fs::read_to_string(&settings).unwrap().contains("windows-1252"));
    let text = "// file: open.txt\ncafé\n\n// file: .openidea/settings.toml\n[editor]\ntabSize = 3\n".to_owned();
    restore(&host, text, vec![0, 1]).await;
    let kept = fs::read_to_string(&settings).unwrap();
    assert!(kept.contains("tabSize = 3") && kept.contains("utf-8"), "{kept}");
    let snap = project.documents.snapshot(id).unwrap();
    assert_eq!((snap.text.trim_end(), snap.encoding.as_str()), ("café", "utf-8"));
}

/// fork: replaying copied commits over files with changes Git does not have keeps those too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_commit_replay_leaves_what_it_replaced_in_local_history() {
    use ide_host::ops::clip::{ClipCopySource, copy};
    let tmp = tempfile::tempdir().unwrap();
    let base = ide_core::canonicalize(tmp.path()).unwrap();
    let git = |dir: &Path, args: &[&str]| {
        let identity = ["-c", "user.name=T", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"];
        let out = std::process::Command::new("git").current_dir(dir).args(identity).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let (from, root) = (base.join("from"), base.join("a"));
    for dir in [&from, &root] {
        fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["config", "user.name", "T"]);
        git(dir, &["config", "user.email", "t@example.invalid"]);
        fs::write(dir.join("first.txt"), "first\n").unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "-qm", "first"]);
    }
    fs::write(from.join("a.txt"), "copied\n").unwrap();
    git(&from, &["add", "."]);
    git(&from, &["commit", "-qm", "second"]);
    let tip = git(&from, &["rev-parse", "HEAD"]);
    let source = ClipCopySource::Commits { repo: from.clone(), tip: tip.clone(), selected: vec![tip], paths: vec![] };
    let text = copy(&from, source, &Default::default()).unwrap().text;

    let host = host(&base.join("app"));
    host.trust.decide(&root, true, false).unwrap();
    let project = host.open_project("wa", &root).unwrap();
    let file = root.join("a.txt");
    fs::write(&file, "never committed\n").unwrap();
    let preview = clip_paste_preview(&host, "wa", text, None, None, false, vec![], vec![]).await.unwrap();
    let apply = ClipPasteApply { id: preview.id, overwrite_existing: true, ..Default::default() };
    let result = clip_paste_apply(&host, "wa", apply).await.unwrap();
    assert_eq!((result.commits.len(), fs::read_to_string(&file).unwrap().trim_end()), (1, "copied"), "{result:?}");
    let entries = project.history.list(&file).unwrap();
    assert!(entries.iter().any(|e| project.history.content(&e.id).unwrap() == "never committed\n"));
}

/// fork: a file whose content cannot be kept in Local History is not overwritten or deleted, and its
/// unsaved buffer stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restore_leaves_files_it_cannot_keep_in_local_history() {
    let tmp = tempfile::tempdir().unwrap();
    let base = ide_core::canonicalize(tmp.path()).unwrap();
    let root = base.join("a");
    fs::create_dir_all(&root).unwrap();
    let host = host(&base.join("app"));
    host.trust.decide(&root, true, false).unwrap();
    let project = host.open_project("wa", &root).unwrap();
    for name in ["over.txt", "gone.txt", "lost.txt"] {
        fs::write(root.join(name), "before\n").unwrap();
    }
    let docs = ["over.txt", "lost.txt"].map(|name| {
        let doc = project.documents.open(&root.join(name)).unwrap();
        project.documents.edit(doc.id, doc.version, prefix("typed ")).unwrap();
        doc.id
    });
    // Another program deleted this one: the paste makes it anew.
    fs::remove_file(root.join("lost.txt")).unwrap();
    // No version can be written any more.
    let mut folders = vec![base.join("app")];
    let mut broken = 0;
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).unwrap().flatten() {
            if entry.file_name() == "blobs" {
                fs::remove_dir_all(entry.path()).unwrap();
                fs::write(entry.path(), "").unwrap();
                broken += 1;
            } else if entry.path().is_dir() {
                folders.push(entry.path());
            }
        }
    }
    assert!(broken > 0);
    let deleted = "// file: [DELETED] gone.txt\n// This file has been deleted in this change\n";
    let text = format!("// file: over.txt\nafter\n\n// file: new.txt\nafter\n\n// file: lost.txt\nafter\n\n{deleted}");
    let preview = clip_paste_preview(&host, "wa", text, None, None, false, vec![], vec![]).await.unwrap();
    let apply = ClipPasteApply { id: preview.id, overwrite: vec![0, 1, 2], ..Default::default() };
    let result = clip_paste_apply(&host, "wa", apply).await.unwrap();
    assert_eq!((result.created, result.overwritten, result.deleted, result.errors.len()), (1, 0, 0, 3), "{result:?}");
    for name in ["over.txt", "gone.txt"] {
        assert_eq!(fs::read_to_string(root.join(name)).unwrap(), "before\n", "{name}");
    }
    assert!(!root.join("lost.txt").exists());
    for id in docs {
        let snap = project.documents.snapshot(id).unwrap();
        assert_eq!((snap.text.as_str(), snap.dirty), ("typed before\n", true));
    }
}

/// fork: the versions kept have the bytes a deleted file needs to come back as it was, also for an empty
/// or large one, and a file larger than Local History may grow is left alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restore_keeps_the_exact_bytes_of_what_it_deletes() {
    let tmp = tempfile::tempdir().unwrap();
    let base = ide_core::canonicalize(tmp.path()).unwrap();
    let root = base.join("a");
    fs::create_dir_all(&root).unwrap();
    let host = host(&base.join("app"));
    host.trust.decide(&root, true, false).unwrap();
    let project = host.open_project("wa", &root).unwrap();
    let crlf = format!("\u{feff}{}", "0123456789abcd\r\n".repeat(3 * 65536));
    let files = [("empty.txt", String::new()), ("crlf.txt", crlf), ("huge.txt", "0123456789abcde\n".repeat(7 * 65536))];
    for (name, text) in &files {
        fs::write(root.join(name), text).unwrap();
    }
    // As a save in the editor records it: a large file without its bytes.
    let crlf = &files[1].1;
    let shown = crlf.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    project.history.record_saved(&root.join("crlf.txt"), &shown, "Saved", crlf.as_bytes()).unwrap();
    let retention = ide_workspace::history::Retention { max_bytes: 6 << 20, ..Default::default() };
    project.history.set_retention(retention);
    for (name, text) in &files {
        let deleted = format!("// file: [DELETED] {name}\n// This file has been deleted in this change\n");
        let preview = clip_paste_preview(&host, "wa", deleted, None, None, false, vec![], vec![]).await.unwrap();
        let apply = ClipPasteApply { id: preview.id, ..Default::default() };
        let result = clip_paste_apply(&host, "wa", apply).await.unwrap();
        let path = root.join(name);
        assert_eq!(
            (path.exists(), result.errors.len()),
            if *name == "huge.txt" { (true, 1) } else { (false, 0) },
            "{name}"
        );
        if !path.exists() {
            let entries = project.history.list(&path).unwrap();
            history_restore(&host, "wa", path.clone(), entries[0].id.clone()).await.unwrap();
            assert!(fs::read(&path).unwrap() == text.as_bytes(), "{name}");
        }
    }
}

/// fork: a file made anew through a linked folder is open under its real path with unsaved text. That
/// text stays in the editor when Local History cannot take it.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restore_through_a_link_leaves_unsaved_text_it_cannot_keep() {
    let tmp = tempfile::tempdir().unwrap();
    let base = ide_core::canonicalize(tmp.path()).unwrap();
    let root = base.join("a");
    fs::create_dir_all(root.join("src")).unwrap();
    std::os::unix::fs::symlink(root.join("src"), root.join("alias")).unwrap();
    let host = host(&base.join("app"));
    host.trust.decide(&root, true, false).unwrap();
    let project = host.open_project("wa", &root).unwrap();
    let file = root.join("src/a.txt");
    fs::write(&file, "before\n").unwrap();
    let doc = project.documents.open(&file).unwrap();
    project.documents.edit(doc.id, doc.version, prefix("typed ")).unwrap();
    fs::remove_file(&file).unwrap();
    // Nothing fits.
    project.history.set_retention(ide_workspace::history::Retention { max_bytes: 1, ..Default::default() });
    restore(&host, "// file: alias/a.txt\nafter\n".into(), vec![0]).await;
    assert_eq!(fs::read_to_string(&file).unwrap().trim_end(), "after");
    let snap = project.documents.snapshot(doc.id).unwrap();
    assert_eq!((snap.text.as_str(), snap.dirty), ("typed before\n", true));
}
