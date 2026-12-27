//! A large copied text stays in the backend until the window that copied it takes or drops it.

mod common;

use ide_core::RequestId;
use ide_host::Host;
use ide_host::ops::clip::*;
use std::fs;
use std::sync::Arc;

#[test]
fn a_log_that_is_not_held_stays_a_plain_string() {
    let json = |log| serde_json::to_string(&log).unwrap();
    assert_eq!(json(ClipLog::Text("commit".into())), r#""commit""#);
    assert_eq!(json(ClipLog::Held { held: 7 }), r#"{"held":7}"#);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_copy_is_held_for_its_window_only() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let host = Arc::new(Host::new(common::host_config(&base)));
    // Three bytes, one UTF-16 unit each.
    let content = "中".repeat(400);
    for window in ["wa", "wb"] {
        let root = base.join(window);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("a.txt"), &content).unwrap();
        host.trust.decide(&root, true, false).unwrap();
        host.open_project(window, &root).unwrap();
    }
    let copy = async |window: &str, over: Option<u32>| {
        let source = ClipCopySource::Files { paths: vec![base.join(window).join("a.txt")] };
        clip_copy(&host, window, RequestId(1), source, ClipNonTextMode::Exclude, over).await.unwrap()
    };
    let part = |text: &str, held| ClipText { text: text.into(), held };

    let whole = copy("wa", None).await;
    assert!(whole.held.is_none() && whole.text.contains(&content));
    let length = whole.text.encode_utf16().count() as u32;
    // The limit counts UTF-16 units, not bytes, and a text of exactly that length passes through.
    let short = copy("wa", Some(length)).await;
    assert_eq!((short.text, short.held), (whole.text.clone(), None));

    let held = copy("wa", Some(length - 1)).await;
    assert!(held.text.is_empty());
    assert_eq!((held.chars, held.files), (whole.chars, whole.files));
    assert!(take_text("wb", vec![part("", held.held)]).is_err(), "another window's text");
    let parts = vec![part("title\n", None), part("", held.held), part("\n", None)];
    assert_eq!(take_text("wa", parts).unwrap(), format!("title\n{}\n", whole.text));
    assert!(take_text("wa", vec![part("", held.held)]).is_err(), "taken once");

    let dropped = copy("wa", Some(0)).await.held;
    clip_copy_discard(&host, "wb", dropped.into_iter().collect());
    let kept = copy("wb", Some(0)).await.held;
    clip_copy_discard(&host, "wa", dropped.into_iter().collect());
    assert!(take_text("wa", vec![part("", dropped)]).is_err(), "discarded");
    host.close_project("wa");
    assert!(take_text("wb", vec![part("", kept)]).is_ok(), "another window closing leaves it");
    let closed = copy("wb", Some(0)).await.held;
    host.close_project("wb");
    assert!(take_text("wb", vec![part("", closed)]).is_err(), "its window closed");
}
