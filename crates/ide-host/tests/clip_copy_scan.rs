//! The copy picker's scan: what a folder copy would take, with caches and ignored paths listed unticked.

use ide_clip::settings::{FilterAction, FilterRule, FilterType, Settings};
use ide_core::CancellationToken;
use ide_host::ops::clip::{ClipScanNode, copy_scan};
use std::fs;
use std::path::Path;

fn find<'a>(n: &'a ClipScanNode, name: &str) -> Option<&'a ClipScanNode> {
    n.children.iter().find(|c| c.name == name)
}

fn write(p: &Path, body: impl AsRef<[u8]>) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

#[test]
fn scan_lists_what_a_folder_copy_takes_and_collapses_caches() {
    let tmp = tempfile::tempdir().unwrap();
    let w = fs::canonicalize(tmp.path()).unwrap();
    fs::create_dir_all(w.join(".git")).unwrap();
    write(&w.join(".gitignore"), "gen/\n.env\n");
    write(&w.join("src/a.ts"), "let a = f(1);\n");
    write(&w.join("src/skip/b.ts"), "skipped\n");
    write(&w.join("node_modules/dep/index.js"), vec![b'x'; 100]);
    write(&w.join("node_modules/dep/more.js"), vec![b'y'; 50]);
    write(&w.join("gen/out.ts"), "generated\n");
    write(&w.join(".env"), "KEY=1\n");
    write(&w.join("nested/.git/HEAD"), "ref\n");
    write(&w.join("nested/x.ts"), "x\n");
    write(&w.join("bin.dat"), [0u8, 1, 2]);
    write(&w.join("big.txt"), vec![b'z'; 2048]);
    let settings = Settings {
        max_file_size_kb: 1.0,
        use_filters: true,
        filter_rules: vec![FilterRule {
            kind: FilterType::Path,
            action: FilterAction::Exclude,
            value: "src/skip".into(),
            enabled: true,
        }],
        ..Settings::default()
    };
    let cancel = CancellationToken::new();
    let scan = copy_scan(&w, &[], std::slice::from_ref(&w), true, &settings, &cancel).unwrap();
    let root = &scan[0];
    assert!(root.dir && root.excluded.is_none());

    let src = find(root, "src").unwrap();
    assert!(find(src, "skip").is_none(), "a filtered folder is left out");
    let a = find(src, "a.ts").unwrap();
    assert_eq!(a.tokens as usize, ide_clip::stats::estimate_tokens("let a = f(1);\n"));
    assert_eq!(src.tokens, a.tokens);

    let nm = find(root, "node_modules").unwrap();
    assert_eq!((nm.excluded.as_deref(), nm.collapsed, nm.files, nm.size), (Some("cache"), true, 2, 150.0));
    assert!(nm.children.is_empty());
    let gen_dir = find(root, "gen").unwrap();
    assert_eq!((gen_dir.excluded.as_deref(), gen_dir.collapsed), (Some("ignored"), true));
    let env = find(root, ".env").unwrap();
    assert_eq!((env.excluded.as_deref(), env.collapsed), (Some("ignored"), false));

    assert!(find(root, ".git").is_none());
    assert!(find(root, "nested").is_none(), "a nested repository is not entered by a folder copy");
    assert_eq!(find(root, "bin.dat").unwrap().flag.as_deref(), Some("nonText"));
    let big = find(root, "big.txt").unwrap();
    assert_eq!((big.flag.as_deref(), big.tokens), (Some("overLimit"), 0.0));

    // Totals count every file below, ticked or not.
    let files: u32 = root.children.iter().map(|c| c.files).sum();
    assert_eq!(root.files, files);

    // Opening a cache on its own lists its nested caches too.
    write(&w.join("node_modules/dep/node_modules/inner/i.js"), "let i = 1;\n");
    let opened = copy_scan(&w, &[], &[w.join("node_modules")], false, &settings, &cancel).unwrap();
    let inner = find(find(find(&opened[0], "dep").unwrap(), "node_modules").unwrap(), "inner").unwrap();
    assert!(!inner.collapsed && inner.excluded.is_none());

    // Opening an ignored folder on its own: it is the selection now, and its own files are not ignored.
    let opened = copy_scan(&w, &[], &[w.join("gen")], false, &settings, &cancel).unwrap();
    let out = find(&opened[0], "out.ts").unwrap();
    assert_eq!(out.excluded, None);
    assert!(opened[0].excluded.is_none() && !opened[0].collapsed);

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(copy_scan(&w, &[], std::slice::from_ref(&w), true, &settings, &cancelled).is_err());
}

#[test]
fn scan_keeps_the_listing_order_and_totals_while_scanning_in_parallel() {
    let tmp = tempfile::tempdir().unwrap();
    let w = fs::canonicalize(tmp.path()).unwrap();
    write(&w.join("b/x.ts"), "b\n");
    write(&w.join("a/x.ts"), "a\n");
    for i in (0..300).rev() {
        write(&w.join(format!("f{i}.ts")), "x\n");
    }
    let cancel = CancellationToken::new();
    let root = copy_scan(&w, &[], std::slice::from_ref(&w), true, &Settings::default(), &cancel).unwrap().remove(0);
    let names: Vec<&str> = root.children.iter().map(|c| c.name.as_str()).collect();
    let mut want = vec!["a".to_string(), "b".to_string()];
    want.extend((0..300).map(|i| format!("f{i}.ts")));
    assert_eq!(names, want);
    assert_eq!(root.files, 302);
    assert_eq!(root.size, 302.0 * 2.0);
}
