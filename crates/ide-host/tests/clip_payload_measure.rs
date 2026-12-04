//! Measurements, run explicitly: `cargo test -p ide-host --test clip_payload_measure -- --ignored --nocapture`.
//! - The whole-payload cap (docs/clipcode/non-text-files.md): a ~49 MiB files-mode payload of non-text files
//!   through copy, paste preview and paste apply, with wall time and peak RSS (Linux VmHWM).
//! - Many small files: the copy picker, copy, paste preview and paste apply of 60,000 text files.

use ide_clip::settings::Settings;
use ide_host::ops::clip::{
    ClipCopySource, ClipNonTextMode, ClipPasteApply, copy_scan, copy_with, paste_apply, paste_preview_into,
};
use std::fs;
use std::process::Command;
use std::time::Instant;

fn peak_rss_mib() -> f64 {
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    status
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<f64>().ok())
        .map_or(f64::NAN, |kb| kb / 1024.0)
}

fn random_bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.truncate(len);
    out
}

#[test]
#[ignore = "measurement: ~49 MiB payload, run explicitly"]
fn measure_50_mib_non_text_payload() {
    let src_tmp = tempfile::tempdir().unwrap();
    let src = fs::canonicalize(src_tmp.path()).unwrap();
    fs::create_dir_all(src.join("data")).unwrap();
    let mut raw = 0usize;
    for i in 0..37u64 {
        let len = if i == 36 { 900 * 1024 } else { 1024 * 1024 };
        raw += len;
        fs::write(src.join(format!("data/f{i:02}.bin")), random_bytes(i + 1, len)).unwrap();
    }
    let settings = Settings::default();
    println!("raw bytes {raw} ({:.1} MiB), baseline peak RSS {:.0} MiB", raw as f64 / 1048576.0, peak_rss_mib());

    let t = Instant::now();
    let copied =
        copy_with(&src, ClipCopySource::Files { paths: vec![src.join("data")] }, &settings, ClipNonTextMode::Include)
            .unwrap();
    println!(
        "copy/plan: {:.2?}, payload {:.1} MiB, files {}, peak RSS {:.0} MiB",
        t.elapsed(),
        copied.text.len() as f64 / 1048576.0,
        copied.files,
        peak_rss_mib()
    );

    let dst_tmp = tempfile::tempdir().unwrap();
    let dst = fs::canonicalize(dst_tmp.path()).unwrap();
    let t = Instant::now();
    let preview = paste_preview_into(&dst, None, &[], &copied.text, false, &[], &settings).unwrap();
    println!("paste_preview: {:.2?}, rows {}, peak RSS {:.0} MiB", t.elapsed(), preview.files.len(), peak_rss_mib());

    let t = Instant::now();
    let result = paste_apply(ClipPasteApply { id: preview.id, ..Default::default() }).unwrap();
    println!("paste_apply: {:.2?}, created {}, peak RSS {:.0} MiB", t.elapsed(), result.created, peak_rss_mib());
    assert_eq!(result.created, 37);
    assert_eq!(fs::read(dst.join("data/f00.bin")).unwrap(), random_bytes(1, 1024 * 1024));
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let ok = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap().status.success();
    assert!(ok, "git {args:?}");
}

#[test]
#[ignore = "measurement: many files, run explicitly"]
fn measure_60k_plain() {
    measure(60_000, false, false);
}

#[test]
#[ignore = "measurement: many files, run explicitly"]
fn measure_60k_with_one_non_text() {
    measure(60_000, true, false);
}

#[test]
#[ignore = "measurement: many files, run explicitly"]
fn measure_60k_git() {
    measure(60_000, false, true);
}

fn measure(count: usize, bin: bool, in_git: bool) {
    println!("== {count} files, non-text {bin}, git {in_git}");
    let src_tmp = tempfile::tempdir().unwrap();
    let src = fs::canonicalize(src_tmp.path()).unwrap();
    for i in 0..count {
        let dir = src.join(format!("data/d{:03}/e{:02}", i / 600, (i / 30) % 20));
        if i % 30 == 0 {
            fs::create_dir_all(&dir).unwrap();
        }
        fs::write(dir.join(format!("f{i:05}.ts")), format!("export const v{i} = {i};\n").repeat(4)).unwrap();
    }
    if bin {
        // One non-text file: Exclude then plans Include too, for the dialog.
        fs::write(src.join("data/logo.bin"), [0u8, 1, 2, 255].repeat(256)).unwrap();
    }
    if in_git {
        git(&src, &["init", "-q"]);
        git(&src, &["add", "-A"]);
        git(&src, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "init"]);
    }
    // A dependency folder the copy picker lists collapsed, with its size and file count.
    for i in 0..20_000 {
        let dir = src.join(format!("data/node_modules/p{:03}", i / 100));
        if i % 100 == 0 {
            fs::create_dir_all(&dir).unwrap();
        }
        fs::write(dir.join(format!("m{i:05}.js")), "module.exports = 1;\n").unwrap();
    }
    let settings = Settings::default();

    let t = Instant::now();
    let cancel = ide_core::CancellationToken::default();
    let tree = copy_scan(&src, &[], &[src.join("data")], true, &settings, &cancel).unwrap();
    println!("picker scan: {:.2?}, files {}", t.elapsed(), tree[0].files);
    let picked: Vec<_> = tree[0].children.iter().filter(|c| c.excluded.is_none()).map(|c| c.path.clone()).collect();

    let t = Instant::now();
    let copied = copy_with(&src, ClipCopySource::Files { paths: picked }, &settings, ClipNonTextMode::Exclude).unwrap();
    println!(
        "copy: {:.2?}, payload {:.1} MiB, files {}",
        t.elapsed(),
        copied.text.len() as f64 / 1048576.0,
        copied.files
    );

    let dst_tmp = tempfile::tempdir().unwrap();
    let dst = fs::canonicalize(dst_tmp.path()).unwrap();
    let t = Instant::now();
    let preview = paste_preview_into(&dst, None, &[], &copied.text, false, &[], &settings).unwrap();
    println!("paste_preview: {:.2?}, rows {}", t.elapsed(), preview.files.len());

    let t = Instant::now();
    let result = paste_apply(ClipPasteApply { id: preview.id, ..Default::default() }).unwrap();
    println!("paste_apply: {:.2?}, created {}", t.elapsed(), result.created);
    assert_eq!(result.created as usize, count);
}
