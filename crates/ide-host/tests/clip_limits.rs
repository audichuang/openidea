//! ClipCode limits (issue #595): 30 MB default per-file limits, no file-count limit,
//! 256 MiB whole-payload cap, `largest_file_bytes`, and backward-compatible settings loading.

use ide_clip::settings::Settings;
use ide_host::ops::clip::{
    ClipChangeSide, ClipCopySource, ClipNonTextMode, ClipPasteApply, clip_settings, copy_in_with, paste_apply,
    paste_preview_into,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

static LOCK: Mutex<()> = Mutex::new(());

const MIB: usize = 1024 * 1024;

fn dir() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(tmp.path()).unwrap();
    (tmp, root)
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim_end().to_string()
}

fn init_repo(root: &Path) {
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "T"]);
}

fn repeated_text(byte: u8, len: usize) -> Vec<u8> {
    let mut line = vec![byte; 79];
    line.push(b'\n');
    let mut out = Vec::with_capacity(len);
    while out.len() + line.len() <= len {
        out.extend_from_slice(&line);
    }
    out.resize(len, byte);
    out
}

fn repeated_binary(seed: u8, len: usize) -> Vec<u8> {
    let mut chunk = [0u8; 256];
    for (i, b) in chunk.iter_mut().enumerate() {
        *b = (i as u8).wrapping_add(seed);
    }
    chunk[0] = 0; // NUL guarantees non-text classification.
    let mut out = Vec::with_capacity(len);
    while out.len() + chunk.len() <= len {
        out.extend_from_slice(&chunk);
    }
    out.extend_from_slice(&chunk[..len - out.len()]);
    out
}

#[test]
fn default_settings_are_30_mb_and_old_file_count_keys_are_ignored() {
    let core_default = ide_core::settings::ClipCodeSettings::default();
    assert_eq!(core_default.max_file_size_kb, 30_720);
    assert_eq!(core_default.max_non_text_file_size_kb, 30_720);

    let core_old: ide_core::settings::ClipCodeSettings = serde_json::from_str(
        r#"{"setMaxFileCount":true,"fileCountLimit":10,"maxFileSizeKB":1024,"maxNonTextFileSizeKB":4096}"#,
    )
    .expect("old ide-core ClipCodeSettings JSON must load without error");
    assert_eq!(core_old.max_file_size_kb, 1024);
    assert_eq!(core_old.max_non_text_file_size_kb, 4096);

    let clip_default = Settings::default();
    assert_eq!(clip_default.max_file_size_kb, 30_720.0);
    assert_eq!(clip_default.max_non_text_file_size_kb, 30_720.0);

    let normalized = ide_clip::settings::normalize(&serde_json::json!({
        "setMaxFileCount": true,
        "fileCountLimit": 5,
        "maxFileSizeKB": 2048,
        "maxNonTextFileSizeKB": 8192
    }));
    assert_eq!(normalized.max_file_size_kb, 2048.0);
    assert_eq!(normalized.max_non_text_file_size_kb, 8192.0);

    let bridged = clip_settings(&core_default);
    assert_eq!(bridged.max_file_size_kb, 30_720.0);
    assert_eq!(bridged.max_non_text_file_size_kb, 30_720.0);
}

#[test]
fn thirty_one_files_are_all_copied_with_default_settings() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, root) = dir();
    let folder = root.join("many");
    fs::create_dir_all(&folder).unwrap();
    for i in 0..31 {
        fs::write(folder.join(format!("f{i:02}.txt")), format!("file-{i}\n")).unwrap();
    }

    let r = copy_in_with(
        &root,
        &[],
        ClipCopySource::Files { paths: vec![folder] },
        &Settings::default(),
        ClipNonTextMode::Exclude,
    )
    .unwrap();
    assert_eq!(r.files, 31);
    assert_eq!(r.skipped, 0);
    assert!(r.text.contains("file-0\n"));
    assert!(r.text.contains("file-30\n"));
}

#[test]
fn text_file_just_under_30_mb_is_carried_with_default_settings() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, root) = dir();
    let size = 29 * MIB;
    fs::write(root.join("big.txt"), repeated_text(b'a', size)).unwrap();

    let r = copy_in_with(
        &root,
        &[],
        ClipCopySource::Files { paths: vec![root.join("big.txt")] },
        &Settings::default(),
        ClipNonTextMode::Exclude,
    )
    .unwrap();
    assert_eq!(r.files, 1);
    assert_eq!(r.skipped_size, 0);
    assert!(!r.text.contains("File skipped: size exceeds limit"));
    assert!(r.text.len() > size);
    assert_eq!(r.largest_file_bytes, size as f64);
}

#[test]
fn non_text_file_just_under_30_mb_round_trips_byte_identical() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (_src_tmp, src) = dir();
    let size = 29 * MIB;
    let raw = repeated_binary(3, size);
    fs::write(src.join("archive.bin"), &raw).unwrap();
    let settings = Settings::default();

    let exclude = copy_in_with(
        &src,
        &[],
        ClipCopySource::Files { paths: vec![src.join("archive.bin")] },
        &settings,
        ClipNonTextMode::Exclude,
    )
    .unwrap();
    assert_eq!(exclude.files, 0);
    assert_eq!(exclude.non_text.count, 1);
    assert!(!exclude.non_text.exceeds_payload_cap);
    assert_eq!(exclude.largest_file_bytes, 0.0);

    let include = copy_in_with(
        &src,
        &[],
        ClipCopySource::Files { paths: vec![src.join("archive.bin")] },
        &settings,
        ClipNonTextMode::Include,
    )
    .unwrap();
    assert_eq!((include.files, include.non_text_copied), (1, 1));
    assert_eq!(include.largest_file_bytes, size as f64);

    let (_dst_tmp, dst) = dir();
    let preview = paste_preview_into(&dst, None, &[], &include.text, false, &[], &settings).unwrap();
    let applied = paste_apply(ClipPasteApply { id: preview.id, ..Default::default() }).unwrap();
    assert_eq!((applied.created, applied.corrupt_non_text.len()), (1, 0));
    assert_eq!(fs::read(dst.join("archive.bin")).unwrap(), raw);
}

#[test]
fn file_over_30_mb_becomes_size_placeholder() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, root) = dir();
    let over = 30 * MIB + 1;
    fs::write(root.join("huge.txt"), repeated_text(b'z', over)).unwrap();
    fs::write(root.join("small.txt"), "ok\n").unwrap();

    let r = copy_in_with(
        &root,
        &[],
        ClipCopySource::Files { paths: vec![root.join("huge.txt"), root.join("small.txt")] },
        &Settings::default(),
        ClipNonTextMode::Exclude,
    )
    .unwrap();
    assert_eq!((r.files, r.skipped_size), (1, 1));
    assert!(r.text.contains(&format!("// File skipped: size exceeds limit ({over} bytes)")));
    // Size placeholders do not count toward largest_file_bytes.
    assert_eq!(r.largest_file_bytes, 3.0);
}

#[test]
fn two_29_mib_files_copy_and_paste_preview_over_50_mib() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (_src_tmp, src) = dir();
    let size = 29 * MIB;
    fs::write(src.join("a.txt"), repeated_text(b'a', size)).unwrap();
    fs::write(src.join("b.txt"), repeated_text(b'b', size)).unwrap();
    let settings = Settings::default();

    let copied = copy_in_with(
        &src,
        &[],
        ClipCopySource::Files { paths: vec![src.join("a.txt"), src.join("b.txt")] },
        &settings,
        ClipNonTextMode::Exclude,
    )
    .unwrap();
    assert_eq!(copied.files, 2);
    assert!(copied.text.len() > 50 * MIB);
    assert_eq!(copied.largest_file_bytes, size as f64);

    let (_dst_tmp, dst) = dir();
    let preview = paste_preview_into(&dst, None, &[], &copied.text, false, &[], &settings).unwrap();
    assert_eq!(preview.files.len(), 2);
}

#[test]
fn git_changes_copy_with_three_25_mb_modified_files_works() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, root) = dir();
    init_repo(&root);
    for name in ["f1.txt", "f2.txt", "f3.txt"] {
        fs::write(root.join(name), "initial\n").unwrap();
    }
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "base"]);

    let size = 25 * MIB;
    fs::write(root.join("f1.txt"), repeated_text(b'1', size)).unwrap();
    fs::write(root.join("f2.txt"), repeated_text(b'2', size)).unwrap();
    fs::write(root.join("f3.txt"), repeated_text(b'3', size)).unwrap();

    let settings = Settings::default();
    let working = copy_in_with(
        &root,
        &[],
        ClipCopySource::Changes { paths: vec![root.clone()], side: ClipChangeSide::Working },
        &settings,
        ClipNonTextMode::Exclude,
    )
    .unwrap();
    assert_eq!(working.files, 3);
    assert!(working.text.len() > 64 * MIB);
    assert_eq!(working.largest_file_bytes, size as f64);

    // Also verify staged (reads blobs through Git cat-file --batch).
    git(&root, &["add", "-A"]);
    let staged = copy_in_with(
        &root,
        &[],
        ClipCopySource::Changes { paths: vec![root.clone()], side: ClipChangeSide::Staged },
        &settings,
        ClipNonTextMode::Exclude,
    )
    .unwrap();
    assert_eq!(staged.files, 3);
    assert!(staged.text.len() > 64 * MIB);
    assert_eq!(staged.largest_file_bytes, size as f64);
}

#[test]
fn largest_file_bytes_is_exact_in_files_and_commits_modes() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, root) = dir();
    init_repo(&root);
    fs::write(root.join("base.txt"), "base\n").unwrap();
    fs::write(root.join("del.txt"), "deleted-body\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "base"]);

    let text_body = "x".repeat(500);
    let bin_body = repeated_binary(7, 1200);
    fs::write(root.join("note.txt"), &text_body).unwrap();
    fs::write(root.join("blob.bin"), &bin_body).unwrap();
    fs::remove_file(root.join("del.txt")).unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "changes"]);
    let tip = git(&root, &["rev-parse", "HEAD"]);

    // Files mode with small text limit: size placeholder (2000 bytes) does not count,
    // staged unreadable marker does not count, non-text raw size counts only on Include.
    let small_text = Settings { max_file_size_kb: 1.0, max_non_text_file_size_kb: 10.0, ..Settings::default() };
    fs::write(root.join("over.txt"), "y".repeat(2000)).unwrap();
    let files_excl = copy_in_with(
        &root,
        &[],
        ClipCopySource::Files { paths: vec![root.join("note.txt"), root.join("blob.bin"), root.join("over.txt")] },
        &small_text,
        ClipNonTextMode::Exclude,
    )
    .unwrap();
    assert_eq!(files_excl.largest_file_bytes, 500.0);

    let files_incl = copy_in_with(
        &root,
        &[],
        ClipCopySource::Files { paths: vec![root.join("note.txt"), root.join("blob.bin"), root.join("over.txt")] },
        &small_text,
        ClipNonTextMode::Include,
    )
    .unwrap();
    // Raw size (1200), not Base64 length (1600+).
    assert_eq!(files_incl.largest_file_bytes, 1200.0);

    // Commits mode: Exclude ignores non-text file and deleted file; Include uses raw bytes.
    let commits_src =
        ClipCopySource::Commits { repo: root.clone(), tip: tip.clone(), selected: vec![tip], paths: vec![] };
    let commits_excl =
        copy_in_with(&root, &[], commits_src.clone(), &Settings::default(), ClipNonTextMode::Exclude).unwrap();
    assert_eq!(commits_excl.largest_file_bytes, 500.0);

    let commits_incl = copy_in_with(&root, &[], commits_src, &Settings::default(), ClipNonTextMode::Include).unwrap();
    assert_eq!(commits_incl.largest_file_bytes, 1200.0);
}

#[test]
fn paste_overwrites_existing_utf8_file_larger_than_8_mib() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, root) = dir();
    let path = root.join("large.txt");
    let size = 12 * MIB;
    let original = repeated_text(b'a', size);
    fs::write(&path, &original).unwrap();
    let settings = Settings::default();

    let copied = copy_in_with(
        &root,
        &[],
        ClipCopySource::Files { paths: vec![path.clone()] },
        &settings,
        ClipNonTextMode::Exclude,
    )
    .unwrap();
    assert_eq!(copied.files, 1);

    let modified = repeated_text(b'b', size);
    fs::write(&path, &modified).unwrap();

    let preview = paste_preview_into(&root, None, &[], &copied.text, false, &[], &settings).unwrap();
    assert_eq!(preview.files.len(), 1);
    let file = &preview.files[0];
    assert_eq!(file.action, "overwrite", "unexpected action/reason: {:?}", file.reason);
    assert_eq!(file.reason, None);

    let applied =
        paste_apply(ClipPasteApply { id: preview.id, overwrite: vec![file.index], ..Default::default() }).unwrap();
    assert_eq!((applied.overwritten, applied.skipped, applied.errors.len()), (1, 0, 0));
    assert_eq!(fs::read(&path).unwrap(), original);
}
