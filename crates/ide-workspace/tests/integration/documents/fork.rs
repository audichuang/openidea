//! fork tests kept out of the upstream `documents.rs` (see `FORK.md`).
use super::*;

#[test]
fn reload_overwritten_discards_unsaved_changes_only_for_given_paths() {
    let f = fixture();
    let a = f.root.join("a.txt");
    let b = f.root.join("b.txt");
    fs::write(&a, "alpha\n").unwrap();
    fs::write(&b, "bravo\n").unwrap();
    let ida = f.docs.open(&a).unwrap().id;
    let idb = f.docs.open(&b).unwrap().id;
    f.docs.edit(ida, 0, change(0, 0, "// ")).unwrap();
    f.docs.edit(idb, 0, change(0, 0, "// ")).unwrap();
    assert!(f.docs.snapshot(ida).unwrap().dirty);

    // A restore rewrites both on disk; only `a` is reported as restored.
    std::thread::sleep(std::time::Duration::from_millis(10));
    fs::write(&a, "restored\n").unwrap();
    fs::write(&b, "restored\n").unwrap();
    f.docs.reload_overwritten(std::slice::from_ref(&a));
    let snap = f.docs.snapshot(ida).unwrap();
    assert_eq!(snap.text, "restored\n");
    assert!(!snap.dirty);
    // Saving the clean document must not bring the old buffer back.
    f.docs.save(ida).unwrap();
    assert_eq!(fs::read_to_string(&a).unwrap(), "restored\n");

    // A normal external change keeps the unsaved buffer of `b` (and warns).
    f.docs.on_disk_changed(std::slice::from_ref(&b));
    let snap = f.docs.snapshot(idb).unwrap();
    assert_eq!(snap.text, "// bravo\n");
    assert!(snap.dirty);
}

/// fork: Paste and Restore writes UTF-8. Over a file whose remembered single-byte encoding would
/// show those bytes as other text, the document reloads them as UTF-8 instead of `cafÃ©`.
#[test]
fn reload_overwritten_shows_restored_utf8_over_a_remembered_single_byte_encoding() {
    let f = fixture();
    let path = f.root.join("restored.txt");
    fs::write(&path, "cafe\n").unwrap();
    encoding_mappings(&f, &[("restored.txt", "windows-1252")]);
    let doc = f.docs.open(&path).unwrap();
    f.docs.edit(doc.id, doc.version, change(0, 0, "x")).unwrap();
    fs::write(&path, "café\n").unwrap();
    assert_eq!(f.docs.reload_overwritten(std::slice::from_ref(&path)), std::slice::from_ref(&path));
    let reloaded = f.docs.snapshot(doc.id).unwrap();
    assert_eq!((reloaded.text.as_str(), reloaded.encoding.as_str()), ("café\n", "utf-8"));
    assert!(!f.docs.is_dirty(doc.id).unwrap());
    // The status bar follows the new encoding.
    let encodings: Vec<_> = f
        .events
        .lock()
        .iter()
        .filter_map(|e| match e {
            IdeEvent::DocEncoding { doc: d, encoding, has_bom, .. } if *d == doc.id => {
                Some((encoding.clone(), *has_bom))
            }
            _ => None,
        })
        .collect();
    assert_eq!(encodings, [("utf-8".to_owned(), false)]);
}

/// fork: an encoding nobody chose (an ASCII file labelled with a legacy project encoding) is
/// detected again on reload, so restored UTF-8 shows without a remembered encoding to change.
#[test]
fn reload_overwritten_reports_no_encoding_for_a_file_nobody_chose_one_for() {
    let f = fixture();
    latin_project(&f);
    let path = f.root.join("ascii.txt");
    fs::write(&path, "cafe\n").unwrap();
    let doc = f.docs.open(&path).unwrap();
    fs::write(&path, "café\n").unwrap();
    assert!(f.docs.reload_overwritten(std::slice::from_ref(&path)).is_empty());
    let reloaded = f.docs.snapshot(doc.id).unwrap();
    assert_eq!((reloaded.text.as_str(), reloaded.encoding.as_str()), ("café\n", "utf-8"));
}

/// fork: restored text that reads the same in the remembered encoding (ASCII) keeps it, so the
/// next save still writes that encoding.
#[test]
fn reload_overwritten_keeps_a_remembered_encoding_that_shows_the_restored_text() {
    let f = fixture();
    let path = f.root.join("restored.txt");
    fs::write(&path, "old\n").unwrap();
    encoding_mappings(&f, &[("restored.txt", "windows-1252")]);
    let doc = f.docs.open(&path).unwrap();
    fs::write(&path, "plain\n").unwrap();
    assert!(f.docs.reload_overwritten(std::slice::from_ref(&path)).is_empty());
    let reloaded = f.docs.snapshot(doc.id).unwrap();
    assert_eq!((reloaded.text.as_str(), reloaded.encoding.as_str()), ("plain\n", "windows-1252"));
    assert!(!f.events.lock().iter().any(|e| matches!(e, IdeEvent::DocEncoding { .. })));
}

/// #1089: why `forkDetach.lightweight` stays off. A tab opened through a symlink whose
/// document was registered under its target, then retargeted while dirty: upstream's
/// lightweight window reopens the tab's path and gets another document, and the handoff
/// release closes the dirty one without saving. Failing here means the reopen now finds
/// the same document: rerun #1089's check before dropping the switch.
#[cfg(unix)]
#[test]
fn lightweight_handoff_through_a_retargeted_symlink_opens_another_document() {
    let f = fixture();
    let (t1, t2, link) = (f.root.join("t1.txt"), f.root.join("t2.txt"), f.root.join("link.txt"));
    fs::write(&t1, "one\n").unwrap();
    fs::write(&t2, "two\n").unwrap();
    std::os::unix::fs::symlink(&t1, &link).unwrap();
    let target = f.docs.open(&t1).unwrap();
    let via_link = f.docs.open(&link).unwrap();
    assert_eq!(target.id, via_link.id);
    f.docs.close(target.id);
    f.docs.edit(via_link.id, via_link.version, change(0, 0, "X")).unwrap();
    assert!(f.docs.snapshot(via_link.id).unwrap().dirty);
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&t2, &link).unwrap();

    let aux = f.docs.open(&link).unwrap();
    f.docs.close(via_link.id);
    assert_ne!(aux.id, via_link.id);
    assert_eq!(aux.text, "two\n");
    assert!(f.docs.snapshot(via_link.id).is_err());
    assert_eq!(fs::read_to_string(&t1).unwrap(), "one\n");
}
