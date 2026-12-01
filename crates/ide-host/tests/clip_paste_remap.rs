//! The paste dialog's Change Destination: payload paths or folder prefixes land where the user chose.
//! One test: the preview store holds a single preview per process.

use ide_clip::settings::Settings;
use ide_host::ops::clip::{ClipPasteApply, ClipPasteRemap, paste_apply, paste_preview_remapped};
use std::fs;

fn remap(from: &str, to: &str) -> ClipPasteRemap {
    ClipPasteRemap { from: from.into(), to: to.into() }
}

#[test]
fn remapped_entries_land_where_chosen_and_never_outside_the_destination() {
    let tmp = tempfile::tempdir().unwrap();
    let w = fs::canonicalize(tmp.path()).unwrap();
    fs::create_dir_all(w.join("lib/feature")).unwrap();
    fs::write(w.join("lib/feature/a.ts"), "old a\n").unwrap();
    fs::write(w.join("lib/feature/gone.ts"), "going\n").unwrap();
    let text = "// file: src/app/feature/a.ts\nnew a\n// file: src/app/feature/sub/b.ts\nnew b\n\
                // file: src/app/feature/c.ts\nnew c\n\
                // file: [DELETED] src/app/feature/gone.ts\n// This file has been deleted in this change\n\
                // file: other/x.ts\nx\n";
    let s = Settings::default();
    let preview =
        |remaps: &[ClipPasteRemap]| paste_preview_remapped(&w, None, &[], text, false, &[], remaps, &s).unwrap();
    let rows = |p: &ide_host::ops::clip::ClipPastePreview| {
        let mut v: Vec<_> = p.files.iter().map(|f| (f.path.clone(), f.action.clone())).collect();
        v.sort();
        v
    };
    let row = |path: &str, action: &str| (path.to_string(), action.to_string());

    // Unmapped: everything is new under src/app, and the deletion is already absent there.
    let plain = preview(&[]);
    assert!(plain.files.iter().all(|f| f.action != "overwrite"));
    let a = plain.files.iter().find(|f| f.path == "src/app/feature/a.ts").unwrap();
    assert_eq!(a.source.as_deref(), Some("src/app/feature/a.ts"));

    // Each remapped entry lands where chosen (the dialog moves a folder file by file); the deletion keeps its
    // place even when named; entries no remap names stay where they were.
    let folder = [
        remap("src/app/feature/a.ts", "lib/feature/a.ts"),
        remap("src/app/feature/sub/b.ts", "lib/feature/sub/b.ts/"),
        remap("src/app/feature/c.ts", "lib/c.ts"),
        remap("src/app/feature/gone.ts", "lib/feature/gone.ts"),
    ];
    let moved = preview(&folder);
    assert_eq!(
        rows(&moved),
        [
            row("lib/c.ts", "create"),
            row("lib/feature/a.ts", "overwrite"),
            row("lib/feature/sub/b.ts", "create"),
            row("other/x.ts", "create"),
            row("src/app/feature/gone.ts", "skip"),
        ]
    );
    let moved_a = moved.files.iter().find(|f| f.path == "lib/feature/a.ts").unwrap();
    assert_eq!(moved_a.source.as_deref(), Some("src/app/feature/a.ts"));

    // Destinations leaving the root are refused; one naming `.git` is skipped, never written.
    for to in ["../escape.ts", "a/../../escape.ts", "/tmp/escape.ts", "C:/escape.ts", "..\\escape.ts"] {
        let r = paste_preview_remapped(&w, None, &[], text, false, &[], &[remap("other/x.ts", to)], &s);
        assert!(r.is_err(), "{to}");
    }
    let git = preview(&[remap("other/x.ts", ".git/hooks/x")]);
    let f = git.files.iter().find(|f| f.source.as_deref() == Some("other/x.ts")).unwrap();
    assert_eq!(f.action, "skip");

    // A path a deletion also names never moves, whatever the dialog sends.
    let both = "// file: dup.ts\nnew\n// file: [DELETED] dup.ts\n// This file has been deleted in this change\n";
    let p = paste_preview_remapped(&w, None, &[], both, false, &[], &[remap("dup.ts", "moved/dup.ts")], &s).unwrap();
    assert!(p.files.iter().all(|f| !f.path.starts_with("moved/")), "{:?}", rows(&p));

    // Apply writes exactly the remapped preview.
    let moved = preview(&folder);
    let a = moved.files.iter().find(|f| f.path == "lib/feature/a.ts").unwrap();
    paste_apply(ClipPasteApply { id: moved.id, overwrite: vec![a.index], ..Default::default() }).unwrap();
    assert_eq!(fs::read_to_string(w.join("lib/feature/a.ts")).unwrap().trim_end(), "new a");
    assert_eq!(fs::read_to_string(w.join("lib/feature/sub/b.ts")).unwrap().trim_end(), "new b");
    assert_eq!(fs::read_to_string(w.join("lib/feature/gone.ts")).unwrap(), "going\n");
    assert!(w.join("other/x.ts").exists());
    assert!(!w.join("src/app/feature/a.ts").exists());
    assert!(!tmp.path().parent().unwrap().join("escape.ts").exists());
}
