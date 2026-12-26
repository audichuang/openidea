//! Each window keeps its own open paste preview, until it is applied, closed or its window closes.

use ide_core::NullSink;
use ide_host::ops::clip::{
    ClipPasteApply, clip_paste_apply, clip_paste_discard, clip_paste_preview, clip_paste_preview_file,
};
use ide_host::{Host, HostConfig};
use std::fs;
use std::sync::Arc;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_paste_preview_in_one_window_leaves_the_others_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let host = Arc::new(Host::new(HostConfig {
        config_dir: base.join("app/config"),
        data_dir: base.join("app/data"),
        local_data_dir: base.join("app/data"),
        languages: Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
        syntax: Arc::default(),
        sink_for: Box::new(|_| Arc::new(NullSink)),
        owner: |w| w,
        runtime: tokio::runtime::Handle::current(),
        project_environment: false,
    }));
    for window in ["wa", "wb"] {
        let root = base.join(window);
        fs::create_dir_all(&root).unwrap();
        host.trust.decide(&root, true, false).unwrap();
        host.open_project(window, &root).unwrap();
    }
    let preview = async |window: &str| {
        let text = format!("// file: x.txt\n{window}\n");
        clip_paste_preview(&host, window, text, None, None, false, vec![], vec![]).await.unwrap().id
    };
    let open =
        async |window: &str, id: u32| clip_paste_preview_file(&host, window, id, "create".into(), 0).await.is_ok();

    // The first window's preview outlives the second's, and each writes its own files.
    let (a, b) = (preview("wa").await, preview("wb").await);
    for (window, id) in [("wa", a), ("wb", b)] {
        clip_paste_apply(&host, window, ClipPasteApply { id, ..Default::default() }).await.unwrap();
        assert_eq!(fs::read_to_string(base.join(window).join("x.txt")).unwrap().trim_end(), window);
        fs::remove_file(base.join(window).join("x.txt")).unwrap();
        assert!(!open(window, id).await, "applied once");
    }

    // Planning again in a window replaces only its own preview.
    let (old, b) = (preview("wa").await, preview("wb").await);
    let a = preview("wa").await;
    assert!(!open("wa", old).await);
    assert!(open("wa", a).await && open("wb", b).await);

    // Closing the dialog releases its preview, closing the window whatever it still showed.
    clip_paste_discard(&host, "wa", a).await.unwrap();
    assert!(!open("wa", a).await && open("wb", b).await);
    let a = preview("wa").await;
    host.close_project("wb");
    assert!(!open("wa", b).await && open("wa", a).await);
}
