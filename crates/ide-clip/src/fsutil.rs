//! Filesystem helpers (reading, encoding detection, safe writes).
//!
//! Port of `fileSystem.ts`, synchronous.

use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// Strict UTF-8 decode; `None` means "not copyable as text".
///
/// A NUL byte marks the file as binary (this also rejects UTF-16 with or
/// without a BOM). Never lossy: a Big5 / Shift_JIS file decoded with U+FFFD
/// replacements would be written back as mojibake on restore. A leading BOM
/// is kept, as TS does with `ignoreBOM: true`.
pub fn decode_utf8_or_skip(bytes: Vec<u8>) -> Option<String> {
    crate::blob::classify(bytes).ok()
}

pub fn read_text_file(path: &Path) -> io::Result<Option<String>> {
    fs::read(path).map(decode_utf8_or_skip)
}

/// A file's bytes, classified: strict UTF-8 text or a non-text file
/// (GLOSSARY: a NUL byte or invalid UTF-8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileBody {
    Text(String),
    NonText(Vec<u8>),
}

/// [`decode_utf8_or_skip`] that keeps a non-text file's bytes.
pub fn decode_utf8_or_bytes(bytes: Vec<u8>) -> FileBody {
    match crate::blob::classify_keep(bytes) {
        Ok(text) => FileBody::Text(text),
        Err((_, bytes)) => FileBody::NonText(bytes),
    }
}

/// [`read_text_file`] that keeps a non-text file's bytes. An IO error
/// (unreadable file) is still an error.
pub fn read_file_body(path: &Path) -> io::Result<FileBody> {
    fs::read(path).map(decode_utf8_or_bytes)
}

/// Chunk size for streaming [`target_encoding`] in constant memory.
const ENCODING_CHECK_CHUNK: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetEncoding {
    Absent,
    Utf8,
    Other,
    Unverifiable,
}

/// What is on disk at `path` right now. Streams the file in constant-size
/// chunks with no size limit and fails closed: a file that cannot be opened or
/// read is `Unverifiable`.
pub fn target_encoding(path: &Path) -> TargetEncoding {
    let Ok(info) = fs::metadata(path) else {
        return TargetEncoding::Absent;
    };
    if !info.is_file() {
        return TargetEncoding::Absent;
    }
    let Ok(mut file) = fs::File::open(path) else {
        return TargetEncoding::Unverifiable;
    };
    let mut scan = crate::blob::ChunkTextScan::new();
    let mut buf = vec![0u8; ENCODING_CHECK_CHUNK];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                scan.feed(&buf[..n]);
                if scan.is_non_text() {
                    return TargetEncoding::Other;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return TargetEncoding::Unverifiable,
        }
    }
    match scan.finish() {
        None => TargetEncoding::Utf8,
        Some(_) => TargetEncoding::Other,
    }
}

/// True when the bytes on disk must not be replaced with UTF-8 text.
pub fn must_not_overwrite(path: &Path) -> bool {
    matches!(target_encoding(path), TargetEncoding::Other | TargetEncoding::Unverifiable)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalkItem {
    File(PathBuf),
    /// A directory whose listing failed; its subtree is an omission the
    /// caller must report.
    UnreadableDir(PathBuf),
    /// A symlink to a directory met during recursion: not followed, reported so the caller can name it.
    SymlinkedDir(PathBuf),
}

/// Lazy depth-first walk of `input`, children in sorted order.
///
/// `should_enter` prunes a directory's whole subtree when it returns false.
/// A directory symlink is walked only when it is `input` itself; during
/// recursion it is not followed (cross-linked pnpm / Bazel trees explode
/// otherwise) and comes back as [`WalkItem::SymlinkedDir`]. Other symlinks, including dangling ones, are yielded as files.
pub fn list_files_recursive<F: FnMut(&Path) -> bool>(input: &Path, should_enter: F) -> ListFiles<F> {
    ListFiles { stack: vec![(input.to_path_buf(), true)], should_enter }
}

pub struct ListFiles<F> {
    /// Pending paths with their `is_selection` flag, next on top.
    stack: Vec<(PathBuf, bool)>,
    should_enter: F,
}

impl<F: FnMut(&Path) -> bool> Iterator for ListFiles<F> {
    type Item = WalkItem;

    fn next(&mut self) -> Option<WalkItem> {
        while let Some((path, is_selection)) = self.stack.pop() {
            let Ok(info) = fs::symlink_metadata(&path) else {
                continue;
            };
            if info.file_type().is_symlink() {
                if !fs::metadata(&path).is_ok_and(|t| t.is_dir()) {
                    return Some(WalkItem::File(path));
                }
                if !is_selection {
                    return Some(WalkItem::SymlinkedDir(path));
                }
            } else if !info.is_dir() {
                return Some(WalkItem::File(path));
            }

            if !(self.should_enter)(&path) {
                continue;
            }
            let entries: io::Result<Vec<_>> =
                fs::read_dir(&path).and_then(|dir| dir.map(|e| e.map(|e| e.file_name())).collect());
            let Ok(mut names) = entries else {
                return Some(WalkItem::UnreadableDir(path));
            };
            // JS Array.prototype.sort compares UTF-16 code units.
            sort_names_js_order(&mut names);
            self.stack.extend(names.into_iter().rev().map(|n| (path.join(n), false)));
        }
        None
    }
}

/// Sorts filenames by UTF-16 code units, matching JavaScript's `Array.prototype.sort`.
pub(crate) fn sort_names_js_order(names: &mut [OsString]) {
    names.sort_by_cached_key(|n| n.to_string_lossy().encode_utf16().collect::<Vec<u16>>());
}

/// Writes UTF-8 `content` by REPLACING the directory entry, creating parent
/// directories as needed: a temporary file in the same folder is written and
/// renamed over `path`. A hard link or a symlink at `path` is therefore never
/// written through — the file its other name or its target holds keeps its
/// bytes, on every OS. The temporary file is removed when anything fails.
pub fn write_text_file(path: &Path, content: &str) -> io::Result<()> {
    write_bytes_file(path, content.as_bytes())
}

/// [`write_text_file`] for raw bytes (a non-text file): the same entry
/// replacement, never a write through a link.
pub fn write_bytes_file(path: &Path, content: &[u8]) -> io::Result<()> {
    write_bytes_file_observed(path, content, &mut |_| {})
}

fn write_bytes_file_observed(path: &Path, content: &[u8], written: &mut dyn FnMut(&Path)) -> io::Result<()> {
    write_landing(path, content, written, |tmp| replace_with(tmp, path)).map(|_| ())
}

/// [`write_bytes_file`] over a file that must still be the one `unchanged` accepts, asked once the new bytes
/// are on disk, right before the rename. `false`: it was not, and nothing was written.
pub(crate) fn replace_file_if(path: &Path, content: &[u8], unchanged: impl FnOnce() -> bool) -> io::Result<bool> {
    write_landing(path, content, &mut |_| {}, |tmp| if unchanged() { replace_with(tmp, path) } else { Ok(false) })
}

/// [`write_bytes_file`] for a path that must be free. `false`: something is there, and it was left alone.
pub(crate) fn create_file(path: &Path, content: &[u8]) -> io::Result<bool> {
    write_landing(path, content, &mut |_| {}, |tmp| land_new(tmp, path))
}

fn replace_with(mut tmp: tempfile::TempPath, path: &Path) -> io::Result<bool> {
    // std's rename handles Windows long paths; tempfile's persist does not.
    // The temporary file is removed if the rename fails; after it succeeds
    // nothing at the old name is touched again.
    fs::rename(&tmp, path)?;
    tmp.disable_cleanup(true);
    Ok(true)
}

/// Moves `tmp` to `path`, or `false` when that name is taken: one atomic call that refuses to replace.
pub(crate) fn land_new(tmp: tempfile::TempPath, path: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    let landed = tmp.persist_noclobber(path).map_err(|e| (e.error, e.path));
    // tempfile's call does not handle Windows long paths; a hard link does. Dropping `tmp` leaves one name.
    #[cfg(not(unix))]
    let landed = fs::hard_link(&tmp, path).map_err(|e| (e, tmp));
    match landed {
        Ok(()) => Ok(true),
        Err((e, _)) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        // FAT, exFAT and some network drives can do neither, each with its own error code.
        Err((_, tmp)) => copy_new(&tmp, path),
    }
}

/// [`land_new`] on such a drive: an exclusive create, which every filesystem refuses for a taken name.
fn copy_new(tmp: &Path, path: &Path) -> io::Result<bool> {
    let mut to = match fs::OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(e) => return Err(e),
    };
    let copied = fs::File::open(tmp).and_then(|mut from| {
        io::copy(&mut from, &mut to)?;
        to.set_permissions(from.metadata()?.permissions())?;
        to.sync_all()
    });
    drop(to);
    if copied.is_err() {
        let _ = fs::remove_file(path);
    }
    copied.map(|()| true)
}

/// Writes `content` to a temporary file beside `path` and hands it to `land`, which moves it into place
/// (`true`) or leaves the target alone (`false`). `written` sees the temporary file once the bytes are in it,
/// before it gets its final mode.
pub(crate) fn write_landing(
    path: &Path,
    content: &[u8],
    written: &mut dyn FnMut(&Path),
    land: impl FnOnce(tempfile::TempPath) -> io::Result<bool>,
) -> io::Result<bool> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    // Our own exclusive create: a fresh random name, never an existing
    // entry or link. tempfile's default would mark the file temporary on
    // Windows. It starts 0600, so no other user reads the bytes through it,
    // and gets its final mode only once they are written. The marker is the one ide-vfs's watcher skips
    // (`is_atomic_temp`): a reported temporary file could be added to Git by "Add silently".
    let mut tmp = tempfile::Builder::new().prefix(".snip-write.openidea-tmp-").make_in(parent, |p| {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        opts.open(p)
    })?;
    tmp.write_all(content)?;
    tmp.flush()?;
    written(tmp.path());
    let replaces = match fs::symlink_metadata(path) {
        Ok(info) if info.is_file() => {
            tmp.as_file().set_permissions(info.permissions())?;
            true
        }
        // A symlink (never written through) or nothing at the target: a new file's mode.
        Ok(_) => {
            set_fresh_file_mode(&tmp, parent)?;
            true
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            set_fresh_file_mode(&tmp, parent)?;
            false
        }
        Err(err) => return Err(err),
    };
    // Replacing an entry, the bytes must reach the disk before the rename: a power loss in between could
    // otherwise leave neither the old file nor the new one. A new file only risks being missing or short.
    if replaces {
        tmp.as_file().sync_all()?;
    } else {
        sync_new(tmp.as_file())?;
    }
    land(tmp.into_temp_path())
}

/// A plain `fsync` on Apple platforms, where std's `sync_all` is `F_FULLFSYNC`: that also flushes the drive's
/// cache and costs about 3.5 ms a file (a 60,000-file paste spent minutes in it). A batch of writes ends with
/// [`flush_to_disk`] instead.
#[cfg(target_vendor = "apple")]
fn sync_new(file: &fs::File) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: `fsync` only takes the descriptor, which `file` keeps open for the call.
    if unsafe { libc::fsync(file.as_raw_fd()) } == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(not(target_vendor = "apple"))]
fn sync_new(file: &fs::File) -> io::Result<()> {
    file.sync_all()
}

/// Ends a batch of [`write_bytes_file`] calls under `dir`: on Apple platforms one `F_FULLFSYNC` on the folder
/// makes the drive holding it write out what the batch's plain `fsync`s left in its cache (one call per
/// drive). Elsewhere every write already synced to disk.
pub fn flush_to_disk(dir: &Path) {
    #[cfg(target_vendor = "apple")]
    if let Ok(dir) = fs::File::open(dir) {
        // Best effort: the plain fsyncs before it already handed the bytes to the drive.
        let _ = dir.sync_all();
    }
    #[cfg(not(target_vendor = "apple"))]
    let _ = dir;
}

/// Gives the temporary file of a new target the mode a new file created in `dir` gets (0666 less the umask, or
/// what a default ACL makes of it), read from an empty probe file created there and removed at once. Reading
/// the umask itself would need `umask(2)`, which sets it for every thread while it is read.
#[cfg(unix)]
fn set_fresh_file_mode(tmp: &tempfile::NamedTempFile, dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let probe = tempfile::Builder::new()
        .prefix(".snip-mode.")
        .make_in(dir, |p| fs::OpenOptions::new().write(true).create_new(true).mode(0o666).open(p))?;
    let mode = probe.as_file().metadata()?.permissions().mode() & 0o7777;
    drop(probe);
    tmp.as_file().set_permissions(fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_fresh_file_mode(_tmp: &tempfile::NamedTempFile, _dir: &Path) -> io::Result<()> {
    Ok(())
}

pub fn delete_file(path: &Path) -> io::Result<()> {
    fs::remove_file(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn walk(input: &Path, root: &Path) -> Vec<String> {
        list_files_recursive(input, |_| true)
            .map(|item| match item {
                WalkItem::File(p) => p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"),
                WalkItem::UnreadableDir(p) => format!("!{}", p.display()),
                WalkItem::SymlinkedDir(p) => format!("@{}", p.strip_prefix(root).unwrap().display()),
            })
            .collect()
    }

    #[test]
    fn a_temporary_file_has_a_name_the_watcher_skips() {
        let dir = tempfile::tempdir().unwrap();
        let mut seen = None;
        write_bytes_file_observed(&dir.path().join("a.zip"), b"x", &mut |tmp| seen = Some(tmp.to_owned())).unwrap();
        let name = seen.unwrap().file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with('.') && name.contains(".openidea-tmp-"), "{name}");
    }

    #[test]
    fn a_name_taken_while_the_bytes_are_written_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        let mut appear = |_: &Path| fs::write(&path, "external").unwrap();
        assert!(!write_landing(&path, b"pasted", &mut appear, |tmp| land_new(tmp, &path)).unwrap());
        assert_eq!(fs::read(&path).unwrap(), b"external");

        // A filesystem without hard links.
        let tmp = dir.path().join("tmp");
        fs::write(&tmp, "pasted").unwrap();
        assert!(!copy_new(&tmp, &path).unwrap());
        assert_eq!(fs::read(&path).unwrap(), b"external");
        assert!(copy_new(&tmp, &dir.path().join("free.txt")).unwrap());
        assert_eq!(fs::read(dir.path().join("free.txt")).unwrap(), b"pasted");

        fs::remove_file(&tmp).unwrap();
        assert!(create_file(&dir.path().join("sub/new.txt"), b"x").unwrap());
        assert!(!replace_file_if(&path, b"pasted", || false).unwrap());
        assert_eq!(fs::read(&path).unwrap(), b"external");
        let names = |d: &Path| fs::read_dir(d).unwrap().count();
        assert_eq!((names(dir.path()), names(&dir.path().join("sub"))), (3, 1), "a temporary file was left");
    }

    #[test]
    fn decode_is_strict_and_keeps_bom() {
        assert_eq!(decode_utf8_or_skip(b"\xEF\xBB\xBFabc".to_vec()).as_deref(), Some("\u{FEFF}abc"));
        assert_eq!(decode_utf8_or_skip(Vec::new()).as_deref(), Some(""));
        // Big5, UTF-16 LE with BOM, embedded NUL.
        assert_eq!(decode_utf8_or_skip(vec![0xa4, 0xe9, 0xa5, 0xbb]), None);
        assert_eq!(decode_utf8_or_skip(vec![0xff, 0xfe, 0x41, 0x00]), None);
        assert_eq!(decode_utf8_or_skip(b"a\0b".to_vec()), None);
    }

    #[test]
    fn file_body_keeps_non_text_bytes() {
        assert_eq!(decode_utf8_or_bytes(b"abc".to_vec()), FileBody::Text("abc".into()));
        assert_eq!(decode_utf8_or_bytes(Vec::new()), FileBody::Text(String::new()));
        assert_eq!(decode_utf8_or_bytes(vec![0]), FileBody::NonText(vec![0]));
        assert_eq!(decode_utf8_or_bytes(vec![0xa4, 0xe9]), FileBody::NonText(vec![0xa4, 0xe9]));
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x/logo.png");
        write_bytes_file(&p, &[0x89, 0, 0xff]).unwrap();
        assert_eq!(read_file_body(&p).unwrap(), FileBody::NonText(vec![0x89, 0, 0xff]));
        assert!(read_file_body(&dir.path().join("missing")).is_err());
    }

    #[test]
    fn target_encoding_classifies_what_is_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let p = |n: &str| dir.path().join(n);
        fs::write(p("plain.txt"), "ascii\n").unwrap();
        fs::write(p("empty.txt"), "").unwrap();
        fs::write(p("legacy.txt"), [0xa4, 0xe9, 0xa5, 0xbb, 0x0a]).unwrap();
        let sparse_nuls = fs::File::create(p("sparse.bin")).unwrap();
        sparse_nuls.set_len(8 * 1024 * 1024 + 1).unwrap();

        assert_eq!(target_encoding(&p("missing")), TargetEncoding::Absent);
        assert_eq!(target_encoding(dir.path()), TargetEncoding::Absent);
        assert_eq!(target_encoding(&p("plain.txt")), TargetEncoding::Utf8);
        assert_eq!(target_encoding(&p("empty.txt")), TargetEncoding::Utf8);
        assert_eq!(target_encoding(&p("legacy.txt")), TargetEncoding::Other);
        assert_eq!(target_encoding(&p("sparse.bin")), TargetEncoding::Other);
        assert!(must_not_overwrite(&p("legacy.txt")));
        assert!(must_not_overwrite(&p("sparse.bin")));
        assert!(!must_not_overwrite(&p("plain.txt")));
        assert!(!must_not_overwrite(&p("empty.txt")));
        assert!(!must_not_overwrite(&p("missing")));
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_target_is_unverifiable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("unreadable.bin");
        fs::write(&p, [0xff, 0xfe, 0x41, 0x00]).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o200)).unwrap();
        // Root reads anything; the check is meaningless there.
        if fs::read(&p).is_err() {
            assert_eq!(target_encoding(&p), TargetEncoding::Unverifiable);
            assert!(must_not_overwrite(&p));
        }
        fs::set_permissions(&p, fs::Permissions::from_mode(0o600)).unwrap();
    }

    #[test]
    fn target_encoding_accepts_utf8_over_8_mib() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("large-utf8.txt");
        let mut bytes = Vec::with_capacity(8 * 1024 * 1024 + 32);
        bytes.extend_from_slice(b"\xEF\xBB\xBF");
        bytes.resize(8 * 1024 * 1024 + 16, b'a');
        fs::write(&p, &bytes).unwrap();

        assert_eq!(target_encoding(&p), TargetEncoding::Utf8);
        assert!(!must_not_overwrite(&p));
    }

    #[test]
    fn target_encoding_rejects_nul_past_8_mib() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("late-nul.bin");
        let mut bytes = vec![b'a'; 8 * 1024 * 1024 + 16];
        bytes.push(0);
        bytes.extend_from_slice(b"tail\n");
        fs::write(&p, &bytes).unwrap();

        assert_eq!(target_encoding(&p), TargetEncoding::Other);
        assert!(must_not_overwrite(&p));
    }

    #[test]
    fn target_encoding_handles_multibyte_utf8_across_chunk_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("straddling-utf8.txt");
        let mut bytes = vec![b'a'; 8 * 1024 * 1024 + 64];
        // Place 2-, 3- and 4-byte UTF-8 characters straddling 8 KiB, 64 KiB and 8 MiB boundaries.
        let placements: &[(usize, &str)] = &[
            (8 * 1024 - 1, "é"),         // 2 bytes, 1+1 split across 8 KiB
            (64 * 1024 - 1, "你"),       // 3 bytes, 1+2 split across 64 KiB
            (2 * 64 * 1024 - 2, "你"),   // 3 bytes, 2+1 split across 128 KiB
            (3 * 64 * 1024 - 1, "😀"),   // 4 bytes, 1+3 split across 192 KiB
            (4 * 64 * 1024 - 2, "😀"),   // 4 bytes, 2+2 split across 256 KiB
            (5 * 64 * 1024 - 3, "😀"),   // 4 bytes, 3+1 split across 320 KiB
            (8 * 1024 * 1024 - 2, "你"), // 3 bytes, 2+1 split across 8 MiB
        ];
        for &(offset, ch) in placements {
            let encoded = ch.as_bytes();
            bytes[offset..offset + encoded.len()].copy_from_slice(encoded);
        }
        fs::write(&p, &bytes).unwrap();

        assert_eq!(target_encoding(&p), TargetEncoding::Utf8);
        assert!(!must_not_overwrite(&p));
    }

    #[test]
    fn target_encoding_rejects_invalid_utf8_at_end_of_large_file() {
        let dir = tempfile::tempdir().unwrap();

        let p_bad = dir.path().join("late-invalid.txt");
        let mut bad = vec![b'a'; 8 * 1024 * 1024 + 16];
        bad.extend_from_slice(&[0xa4, 0xe9]); // invalid UTF-8 (Big5)
        fs::write(&p_bad, &bad).unwrap();
        assert_eq!(target_encoding(&p_bad), TargetEncoding::Other);
        assert!(must_not_overwrite(&p_bad));

        let p_trunc = dir.path().join("late-truncated.txt");
        let mut trunc = vec![b'a'; 8 * 1024 * 1024 + 16];
        trunc.extend_from_slice(&[0xe4, 0xbd]); // incomplete 3-byte UTF-8 sequence at EOF
        fs::write(&p_trunc, &trunc).unwrap();
        assert_eq!(target_encoding(&p_trunc), TargetEncoding::Other);
        assert!(must_not_overwrite(&p_trunc));
    }

    #[test]
    fn walks_recursively_sorted_with_empty_files_and_pruning() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("src/nested")).unwrap();
        fs::create_dir_all(root.join("node_modules/dep")).unwrap();
        fs::write(root.join("src/main.ts"), "main").unwrap();
        fs::write(root.join("src/nested/empty.ts"), "").unwrap();
        fs::write(root.join("src/B.ts"), "b").unwrap();
        fs::write(root.join("node_modules/dep/index.js"), "dep").unwrap();

        assert_eq!(walk(&root.join("src"), root), ["src/B.ts", "src/main.ts", "src/nested/empty.ts"]);
        assert_eq!(read_text_file(&root.join("src/nested/empty.ts")).unwrap(), Some(String::new()));

        let pruned: Vec<_> = list_files_recursive(root, |d| !d.ends_with("node_modules")).collect();
        assert_eq!(pruned.len(), 3);
        assert!(pruned.iter().all(|i| matches!(i, WalkItem::File(p) if !p.starts_with(root.join("node_modules")))));

        // A plain file input yields itself; a missing one yields nothing.
        assert_eq!(walk(&root.join("src/main.ts"), root), ["src/main.ts"]);
        assert!(walk(&root.join("missing"), root).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_follow_only_when_selected() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("packages/ui")).unwrap();
        fs::create_dir_all(root.join("node_modules")).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("packages/ui/index.ts"), "ui").unwrap();
        fs::write(root.join("src/a.ts"), "a").unwrap();
        symlink(root.join("packages/ui"), root.join("node_modules/ui")).unwrap();
        symlink(root, root.join("packages/loop")).unwrap();
        symlink(root.join("nowhere"), root.join("src/dangling.ts")).unwrap();

        // The selected link is walked.
        assert_eq!(walk(&root.join("node_modules/ui"), root), ["node_modules/ui/index.ts"]);
        // A link back to an ancestor is not followed during recursion; it is reported.
        assert_eq!(walk(&root.join("packages"), root), ["@packages/loop", "packages/ui/index.ts"]);
        // A dangling link is yielded; reading it is the caller's failure.
        assert_eq!(walk(&root.join("src"), root), ["src/a.ts", "src/dangling.ts"]);
        assert!(read_text_file(&root.join("src/dangling.ts")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_directory_is_reported_not_fatal() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("locked")).unwrap();
        fs::write(root.join("ok.ts"), "ok").unwrap();
        let locked = root.join("locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let items: Vec<_> = list_files_recursive(root, |_| true).collect();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        if fs::read_dir(&locked).is_ok() && items.len() == 1 {
            return; // running as root
        }
        assert_eq!(items, [WalkItem::UnreadableDir(locked), WalkItem::File(root.join("ok.ts"))]);
    }

    #[test]
    fn write_creates_parents_and_delete_removes() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a/b/c.txt");
        write_text_file(&p, "héllo").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "héllo");
        delete_file(&p).unwrap();
        assert!(!p.exists());
        assert!(delete_file(&p).is_err());
    }

    /// An overwrite REPLACES the directory entry instead of truncating the
    /// file in place: a handle opened before the write still reads the old
    /// bytes afterwards. Platform-independent — a hard link's other name or
    /// a symlink's target is exactly such a handle's file.
    #[test]
    fn write_replaces_the_entry_not_the_open_file() {
        use std::io::Read;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f.txt");
        write_text_file(&p, "old").unwrap();
        let mut before = fs::File::open(&p).unwrap();
        write_text_file(&p, "brand new").unwrap();
        let mut seen = String::new();
        before.read_to_string(&mut seen).unwrap();
        assert_eq!(seen, "old", "the previous entry's bytes must survive an overwrite");
        assert_eq!(fs::read_to_string(&p).unwrap(), "brand new");
        // A second overwrite replaces the replaced entry again.
        write_text_file(&p, "again").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "again");
        // Nothing temporary is left in the folder.
        let left: Vec<_> =
            fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(left, vec!["f.txt".to_string()]);
    }

    /// A symlink at the write target is itself replaced, never written
    /// through: whatever the link points at keeps its bytes.
    #[cfg(unix)]
    #[test]
    fn write_replaces_a_symlink_entry_not_its_target() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("real.txt");
        fs::write(&target, "precious\n").unwrap();
        let link = dir.path().join("link.txt");
        symlink(&target, &link).unwrap();
        write_text_file(&link, "owned\n").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "precious\n");
        assert_eq!(fs::read_to_string(&link).unwrap(), "owned\n");
        assert!(
            !fs::symlink_metadata(&link).unwrap().file_type().is_symlink(),
            "the link entry itself is now a regular file"
        );
    }

    /// X12: the temporary file holds the new bytes as 0600 until it is set to the final mode, so another user
    /// never reads them through a wider mode; a new file then ends up with the mode a fresh file gets here
    /// (0666 less umask), an existing one keeps its own.
    #[cfg(unix)]
    #[test]
    fn the_temporary_file_is_0600_until_it_gets_the_final_mode() {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let fresh = dir.path().join("fresh");
        fs::OpenOptions::new().write(true).create_new(true).mode(0o666).open(&fresh).unwrap();
        let fresh_mode = mode(&fresh);

        let mut seen = Vec::new();
        let new = dir.path().join("new.bin");
        write_bytes_file_observed(&new, b"\0secret", &mut |tmp| seen.push(mode(tmp))).unwrap();
        assert_eq!(seen, [0o600], "while the bytes are written");
        assert_eq!(mode(&new), fresh_mode, "a new file");

        let existing = dir.path().join("existing.txt");
        fs::write(&existing, "old").unwrap();
        fs::set_permissions(&existing, fs::Permissions::from_mode(0o640)).unwrap();
        seen.clear();
        write_bytes_file_observed(&existing, b"new", &mut |tmp| seen.push(mode(tmp))).unwrap();
        assert_eq!(seen, [0o600]);
        assert_eq!(mode(&existing), 0o640, "an existing file keeps its mode");
        assert_eq!(fs::read(&existing).unwrap(), b"new");
        let left: Vec<_> = fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left.len(), 3, "no temporary or probe file is left: {left:?}");
    }
}
