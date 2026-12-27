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
    let kept = std::cell::RefCell::new(Vec::new());
    f.docs.reload_overwritten(&a, b"restored\n", &|text| {
        kept.borrow_mut().push(text.to_owned());
        true
    });
    assert_eq!(kept.into_inner(), ["// alpha\n"]);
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
    assert!(f.docs.reload_overwritten(&path, "café\n".as_bytes(), &|_| true));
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
    assert!(!f.docs.reload_overwritten(&path, "café\n".as_bytes(), &|_| true));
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
    assert!(!f.docs.reload_overwritten(&path, b"plain\n", &|_| true));
    let reloaded = f.docs.snapshot(doc.id).unwrap();
    assert_eq!((reloaded.text.as_str(), reloaded.encoding.as_str()), ("plain\n", "windows-1252"));
    assert!(!f.events.lock().iter().any(|e| matches!(e, IdeEvent::DocEncoding { .. })));
}

/// fork: what an agent writes after a restore is compared with this text, so it has to be the one the
/// document comes to show.
#[test]
fn overwritten_text_is_what_the_document_shows_after_the_reload() {
    let f = fixture();
    let mut defaults = (*f.docs.file_defaults()).clone();
    defaults.native_to_ascii = true;
    f.docs.set_file_defaults(defaults);
    for (name, bytes) in [("a.txt", &b"\xef\xbb\xbfone\r\ntwo\r\n"[..]), ("b.properties", b"k=\\u0061\n")] {
        let path = f.root.join(name);
        fs::write(&path, "old\n").unwrap();
        assert_eq!(f.docs.overwritten_text(&path, bytes), None, "{name}: closed");
        let id = f.docs.open(&path).unwrap().id;
        fs::write(&path, bytes).unwrap();
        let text = f.docs.overwritten_text(&path, bytes).unwrap();
        f.docs.reload_overwritten(&path, bytes, &|_| panic!("nothing unsaved"));
        assert_eq!(text, f.docs.snapshot(id).unwrap().text, "{name}");
    }
}
