//! Keeps git's index in step with a file refactoring, the way `git mv` does: index
//! entries under a moved path move to the new path with their staged blob and mode, so
//! staged content stays staged and unstaged edits stay unstaged. Paths git doesn't
//! track, moves across repositories, and folders outside a repository are left alone.

use crate::FileMove;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// Resolve repository ownership before moving directories changes their ancestry.
pub(crate) struct RepositoryMoves {
    root: PathBuf,
    paths: Vec<(String, String)>,
}

#[derive(Clone, Copy)]
pub(crate) enum WorkspaceOrder {
    Sequence,
    /// Undo/redo already knows each staged file's two endpoints.
    Endpoints,
}

struct IndexMove {
    /// `(mode, object id, old path, new path)`, paths relative to `root` with `/`.
    entries: Vec<(String, String, String, String)>,
    /// New paths of intent-to-add entries (`git add -N`): their index blob is a
    /// placeholder, so they are re-added with `add -N` rather than staged as empty files.
    intent_to_add: Vec<String>,
}

pub(crate) struct LocatedRename {
    root: PathBuf,
    old: String,
    new: String,
}

/// Only repositories whose root is in the project directory mappings are touched.
pub(crate) fn plan(moves: &[FileMove], allowed: &[PathBuf]) -> Vec<RepositoryMoves> {
    group_locations(locate_ordered(moves, allowed).into_iter().flatten())
}

pub(crate) fn locate_ordered(moves: &[FileMove], allowed: &[PathBuf]) -> Vec<Option<LocatedRename>> {
    locate_with(moves, allowed, &mut |dir, args| run(dir, args, None).map(|out| out.stdout))
}

fn locate_with(
    moves: &[FileMove],
    allowed: &[PathBuf],
    run: &mut impl FnMut(&Path, &[&str]) -> Option<Vec<u8>>,
) -> Vec<Option<LocatedRename>> {
    if allowed.is_empty() {
        return std::iter::repeat_with(|| None).take(moves.len()).collect();
    }
    // The project's configured roots can have a different spelling (/var vs /private/var).
    let allowed: Vec<_> = allowed.iter().map(|r| dunce::canonicalize(r).unwrap_or_else(|_| r.clone())).collect();
    let mut roots = HashMap::new();
    moves
        .iter()
        .map(|m| {
            let (root, old) = locate(&m.from, &allowed, &mut roots, run)?;
            let (dest, new) = locate(&m.to, &allowed, &mut roots, run)?;
            (root == dest && old != new).then_some(LocatedRename { root, old, new })
        })
        .collect()
}

pub(crate) fn group_locations(moves: impl Iterator<Item = LocatedRename>) -> Vec<RepositoryMoves> {
    let mut groups: Vec<RepositoryMoves> = Vec::new();
    for LocatedRename { root, old, new } in moves {
        if let Some(group) = groups.iter_mut().find(|g| g.root == root) {
            group.paths.push((old, new));
        } else {
            groups.push(RepositoryMoves { root, paths: vec![(old, new)] });
        }
    }
    groups
}

#[cfg(test)]
fn read_moves(
    group: &RepositoryMoves,
    run: &mut impl FnMut(&Path, &[&str]) -> Option<Vec<u8>>,
) -> std::io::Result<Vec<IndexMove>> {
    read_repository_moves(group, run, None)
}

fn read_repository_moves(
    group: &RepositoryMoves,
    run: &mut impl FnMut(&Path, &[&str]) -> Option<Vec<u8>>,
    workspace: Option<WorkspaceOrder>,
) -> std::io::Result<Vec<IndexMove>> {
    let mut planned = Vec::new();
    let mut pathspecs = std::collections::BTreeSet::new();
    for (old, new) in &group.paths {
        pathspecs.insert(format!(":(literal){old}"));
        pathspecs.insert(format!(":(literal){new}"));
        // A staged file can occupy a parent that is now a directory on disk.
        // Glob paths with a wildcard match files at this depth without recursing.
        for (end, _) in new.match_indices('/') {
            let mut escaped = String::new();
            // Character classes keep metacharacters literal without introducing Windows path separators.
            for c in new[..end].chars() {
                match c {
                    '[' => escaped.push_str("[[]"),
                    '*' => escaped.push_str("[*]"),
                    '?' => escaped.push_str("[?]"),
                    '\\' => escaped.push_str(r"[\\]"),
                    _ => escaped.push(c),
                }
            }
            pathspecs.insert(format!(":(glob){escaped}*"));
        }
    }
    let pathspecs: Vec<_> = pathspecs.into_iter().collect();
    let mut outputs = Vec::new();
    let mut remaining = pathspecs.as_slice();
    while !remaining.is_empty() {
        // Reserve room for Git's executable and fixed arguments. Paths use `/`,
        // so two quotes and a separator cover their Windows argument overhead.
        let mut units = FIXED_COMMAND_UNITS;
        let count = remaining
            .iter()
            .take_while(|pathspec| {
                units += pathspec.encode_utf16().count() + 3;
                units <= COMMAND_UNIT_BUDGET
            })
            .count()
            .max(1);
        let mut args = vec!["ls-files", "--stage", "--debug", "-z", "--"];
        args.extend(remaining[..count].iter().map(String::as_str));
        // Reading flags directly avoids worktree diffs and their clean filters.
        let bytes = run(&group.root, &args).ok_or_else(|| std::io::Error::other("could not read index entries"))?;
        outputs.push(bytes);
        remaining = &remaining[count..];
    }
    let mut parsed: Vec<_> = outputs.iter().flat_map(|bytes| parse_entries(bytes)).collect();
    parsed.sort_unstable_by_key(|&(meta, path, flags)| (path, meta, flags));
    parsed.dedup();
    if let Some(order) = workspace
        && (group.paths.len() > 1 || matches!(order, WorkspaceOrder::Endpoints))
    {
        return workspace_entries(&group.paths, &parsed, order);
    }
    let occupied = |path: &[u8]| parsed.binary_search_by_key(&path, |row| row.1).is_ok();
    for (old, new) in &group.paths {
        let selected: Vec<_> = parsed
            .iter()
            .filter(|(_, path, _)| {
                path.strip_prefix(old.as_bytes()).is_some_and(|rest| rest.is_empty() || rest.starts_with(b"/"))
            })
            .collect();
        // One invalid path suppresses only its own move, as with separate reads.
        let Some(selected): Option<Vec<_>> = selected
            .into_iter()
            .map(|(meta, path, flags)| Some((std::str::from_utf8(meta).ok()?, std::str::from_utf8(path).ok()?, *flags)))
            .collect()
        else {
            continue;
        };
        if selected.iter().any(|(_, _, flags)| flags & (SKIP_WORKTREE | ASSUME_UNCHANGED) != 0) {
            continue;
        }
        let mut intent_to_add = Vec::new();
        let entries: Vec<_> = selected
            .into_iter()
            .filter_map(|(meta, path, flags)| {
                // Conflicted entries and submodule links retain their index paths.
                let (mode, oid) = stage_zero_blob(meta)?;
                let target = format!("{new}{}", &path[old.len()..]);
                if flags & INTENT_TO_ADD != 0 {
                    intent_to_add.push(target.clone());
                }
                Some((mode.to_owned(), oid.to_owned(), path.to_owned(), target))
            })
            .collect();
        for (_, _, _, target) in &entries {
            let children = format!("{target}/");
            let first = parsed.partition_point(|row| row.1 < children.as_bytes());
            if occupied(target.as_bytes())
                || target.match_indices('/').any(|(end, _)| occupied(&target.as_bytes()[..end]))
                || parsed.get(first).is_some_and(|row| row.1.starts_with(children.as_bytes()))
            {
                return Err(std::io::Error::other(format!("existing index entry overlaps {target}")));
            }
        }
        if !entries.is_empty() {
            planned.push(IndexMove { entries, intent_to_add });
        }
    }
    Ok(planned)
}

fn stage_zero_blob(meta: &str) -> Option<(&str, &str)> {
    let mut fields = meta.split(' ');
    let (mode, oid, stage) = (fields.next()?, fields.next()?, fields.next()?);
    (stage == "0" && mode != "160000").then_some((mode, oid))
}

/// WorkspaceEdit renames are ordered. Follow each original index row through intermediate
/// names in memory, so even an intent-to-add entry is written only at its final, existing path.
fn workspace_entries(
    paths: &[(String, String)],
    rows: &[(&[u8], &[u8], u32)],
    order: WorkspaceOrder,
) -> std::io::Result<Vec<IndexMove>> {
    use std::borrow::Cow;
    use std::collections::BTreeSet;
    struct Row<'a> {
        original: &'a [u8],
        current: Cow<'a, [u8]>,
        meta: &'a [u8],
        flags: u32,
        stationary: bool,
    }
    let mut rows: Vec<_> = rows
        .iter()
        .map(|&(meta, path, flags)| Row {
            original: path,
            current: Cow::Borrowed(path),
            meta,
            flags,
            stationary: false,
        })
        .collect();
    let below = |path: &[u8], root: &str| {
        path.strip_prefix(root.as_bytes()).is_some_and(|suffix| suffix.is_empty() || suffix.starts_with(b"/"))
    };
    if matches!(order, WorkspaceOrder::Endpoints) {
        let ends: HashMap<_, _> = paths.iter().map(|(old, new)| (old.as_bytes(), new)).collect();
        for row in &mut rows {
            if let Some(new) = ends.get(row.original)
                && row.flags & (SKIP_WORKTREE | ASSUME_UNCHANGED) == 0
                && std::str::from_utf8(row.meta).ok().and_then(stage_zero_blob).is_some()
            {
                row.current = Cow::Owned(new.as_bytes().to_vec());
            }
        }
    } else {
        for (old, new) in paths {
            let excluded = rows.iter().filter(|r| !r.stationary && below(&r.current, old)).any(|r| {
                r.flags & (SKIP_WORKTREE | ASSUME_UNCHANGED) != 0
                    || std::str::from_utf8(&r.current).is_err()
                    || std::str::from_utf8(r.meta).is_err()
            });
            for row in rows.iter_mut().filter(|r| !r.stationary) {
                if below(&row.current, old) {
                    // Conflicted entries and submodule links stay at their original paths.
                    if excluded || std::str::from_utf8(row.meta).ok().and_then(stage_zero_blob).is_none() {
                        row.stationary = true;
                        row.current = Cow::Borrowed(row.original);
                        continue;
                    }
                    let mut target = new.as_bytes().to_vec();
                    target.extend_from_slice(&row.current[old.len()..]);
                    row.current = Cow::Owned(target);
                } else if below(&row.current, new) {
                    // A staged entry left over at an absent destination never belonged to this file.
                    row.stationary = true;
                }
            }
        }
    }
    let mut occupied: BTreeSet<Vec<u8>> =
        rows.iter().filter(|r| r.original == r.current.as_ref()).map(|r| r.original.to_owned()).collect();
    let mut result = IndexMove { entries: Vec::new(), intent_to_add: Vec::new() };
    for row in rows.into_iter().filter(|r| r.original != r.current.as_ref()) {
        let target = String::from_utf8(row.current.into_owned()).map_err(std::io::Error::other)?;
        let descendants = format!("{target}/").into_bytes();
        if occupied.contains(target.as_bytes())
            || target.match_indices('/').any(|(end, _)| occupied.contains(&target.as_bytes()[..end]))
            || occupied.range(descendants.clone()..).next().is_some_and(|path| path.starts_with(&descendants))
        {
            return Err(std::io::Error::other(format!("existing index entry overlaps {target}")));
        }
        occupied.insert(target.as_bytes().to_owned());
        let Some((mode, oid)) = std::str::from_utf8(row.meta).ok().and_then(stage_zero_blob) else { continue };
        if row.flags & INTENT_TO_ADD != 0 {
            result.intent_to_add.push(target.clone());
        }
        result.entries.push((
            mode.to_owned(),
            oid.to_owned(),
            std::str::from_utf8(row.original).map_err(std::io::Error::other)?.to_owned(),
            target,
        ));
    }
    Ok(if result.entries.is_empty() { Vec::new() } else { vec![result] })
}

const COMMAND_UNIT_BUDGET: usize = 16 * 1024;
const FIXED_COMMAND_UNITS: usize = 1024;

const INTENT_TO_ADD: u32 = 0x2000_0000;
const SKIP_WORKTREE: u32 = 0x4000_0000;
const ASSUME_UNCHANGED: u32 = 0x8000;

/// Splits `ls-files --stage --debug -z` output into `(meta, path, flags)`.
/// Each entry is `meta\tpath\0` followed by indented stat lines ending in
/// `size: N\tflags: HEX\n`, which run into the next entry's `meta`.
fn parse_entries(bytes: &[u8]) -> Vec<(&[u8], &[u8], u32)> {
    let mut out = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let Some((record, tail)) = split_once_bytes(rest, b"\0") else { break };
        let Some((meta, path)) = split_once_bytes(record, b"\t") else { break };
        let mut flags_bits = 0;
        rest = tail;
        if tail.starts_with(b"  ctime:")
            && let Some((_, flags)) = split_once_bytes(tail, b"\tflags: ")
            && let Some((flags, next)) = split_once_bytes(flags, b"\n")
        {
            flags_bits = std::str::from_utf8(flags).ok().and_then(|s| u32::from_str_radix(s, 16).ok()).unwrap_or(0);
            rest = next;
        }
        out.push((meta, path, flags_bits));
    }
    out
}

fn split_once_bytes<'a>(bytes: &'a [u8], separator: &[u8]) -> Option<(&'a [u8], &'a [u8])> {
    let i = bytes.windows(separator.len()).position(|part| part == separator)?;
    Some((&bytes[..i], &bytes[i + separator.len()..]))
}

/// Applies all moves in each repository as one index transaction.
pub(crate) fn apply(planned: &[RepositoryMoves]) {
    apply_moves(planned, None);
}

/// Exact index entries committed for this edit, for its inverse. An untracked source or a
/// failed index transaction must not later move someone else's staged destination on Undo.
pub(crate) fn apply_workspace_moves(planned: &[RepositoryMoves], order: WorkspaceOrder) -> Vec<FileMove> {
    apply_moves(planned, Some(order))
}

fn apply_moves(planned: &[RepositoryMoves], workspace: Option<WorkspaceOrder>) -> Vec<FileMove> {
    let mut applied = Vec::new();
    for group in planned {
        match apply_repository(group, workspace) {
            Ok(entries) => applied.extend(entries),
            Err(error) => tracing::warn!("could not move index entries in {}: {error}", group.root.display()),
        }
    }
    applied
}

struct IndexLock(Option<PathBuf>);

impl Drop for IndexLock {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn apply_repository(group: &RepositoryMoves, workspace: Option<WorkspaceOrder>) -> std::io::Result<Vec<FileMove>> {
    use std::io::{Error, ErrorKind};

    let root = &group.root;
    let failed = || Error::other("git index update failed");
    let out = run(root, &["rev-parse", "--git-path", "index"], None).ok_or_else(failed)?;
    let path = String::from_utf8(out.stdout).map_err(|e| Error::new(ErrorKind::InvalidData, e))?;
    let index = match dunce::canonicalize(root.join(path.trim_end_matches(['\n', '\r']))) {
        Ok(index) => index,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut lock_path = index.as_os_str().to_os_string();
    lock_path.push(".lock");
    let lock_path = PathBuf::from(lock_path);
    // Hold Git's real lock throughout preparation, including intent-to-add writes.
    let mut lock = std::fs::OpenOptions::new().write(true).create_new(true).open(&lock_path)?;
    let mut guard = IndexLock(Some(lock_path.clone()));
    let mut read = |dir: &Path, args: &[&str]| run_with_index(dir, args, None, Some(&index)).map(|out| out.stdout);
    let moves = read_repository_moves(group, &mut read, workspace)?;
    if moves.is_empty() {
        return Ok(Vec::new());
    }
    let temporary = tempfile::NamedTempFile::new_in(index.parent().ok_or_else(failed)?)?;
    let metadata = std::fs::metadata(&index)?;
    std::fs::copy(&index, temporary.path())?;
    // Git uses the index timestamp to detect entries that need a racy-clean check.
    temporary.as_file().set_times(std::fs::FileTimes::new().set_modified(metadata.modified()?))?;
    let mut input = Vec::new();
    for m in &moves {
        for (_, oid, old, _) in &m.entries {
            input.extend_from_slice(format!("0 {}\t{old}\0", "0".repeat(oid.len())).as_bytes());
        }
    }
    for m in &moves {
        for (mode, oid, _, new) in &m.entries {
            if !m.intent_to_add.contains(new) {
                input.extend_from_slice(format!("{mode} {oid}\t{new}\0").as_bytes());
            }
        }
    }
    run_with_index(root, &["update-index", "-z", "--index-info"], Some(&input), Some(temporary.path()))
        .ok_or_else(failed)?;
    for m in &moves {
        for new in &m.intent_to_add {
            let pathspec = format!(":(literal){new}");
            run_with_index(root, &["add", "-N", "-f", "--", &pathspec], None, Some(temporary.path()))
                .ok_or_else(failed)?;
        }
    }
    let mut prepared = std::fs::File::open(temporary.path())?;
    std::io::copy(&mut prepared, &mut lock)?;
    lock.set_permissions(std::fs::metadata(&index)?.permissions())?;
    lock.sync_all()?;
    drop(lock);
    std::fs::rename(&lock_path, &index)?;
    guard.0 = None;
    let mut applied = Vec::new();
    if workspace.is_some() {
        for (_, _, old, new) in moves.into_iter().flat_map(|m| m.entries) {
            applied.push(FileMove { from: root.join(old).into(), to: root.join(new).into() });
        }
    }
    Ok(applied)
}

/// The repository root containing `path` and `path` relative to it (`/`-separated).
/// `path` and any of its parent folders need not exist yet (a move creates them), so
/// this resolves from the nearest existing ancestor. `None` outside the `allowed` roots.
fn locate(
    path: &Path,
    allowed: &[PathBuf],
    roots: &mut HashMap<PathBuf, Option<PathBuf>>,
    run: &mut impl FnMut(&Path, &[&str]) -> Option<Vec<u8>>,
) -> Option<(PathBuf, String)> {
    let mut missing = vec![path.file_name()?.to_str()?];
    let mut dir = path.parent()?;
    let base = loop {
        if let Ok(found) = dunce::canonicalize(dir) {
            break found;
        }
        missing.push(dir.file_name()?.to_str()?);
        dir = dir.parent()?;
    };
    // Cache only the exact existing ancestor: descendants can contain nested repos.
    let root = roots
        .entry(base.clone())
        .or_insert_with(|| {
            let top = String::from_utf8(run(&base, &["rev-parse", "--show-toplevel"])?).ok()?;
            dunce::canonicalize(top.trim_end_matches(['\n', '\r'])).ok().filter(|top| allowed.contains(top))
        })
        .clone()?;
    let mut parts = Vec::new();
    for part in base.strip_prefix(&root).ok()?.components() {
        parts.push(part.as_os_str().to_str()?);
    }
    parts.extend(missing.into_iter().rev());
    Some((root, parts.join("/")))
}

/// Runs git in `dir`; `None` when git is missing or the command fails.
fn run(dir: &Path, args: &[&str], stdin: Option<&[u8]>) -> Option<Output> {
    run_with_index(dir, args, stdin, None)
}

fn run_with_index(dir: &Path, args: &[&str], stdin: Option<&[u8]>, index: Option<&Path>) -> Option<Output> {
    let git = ide_vcs::detected_git_executable()?;
    let mut cmd = Command::new(git);
    // A project's own config must not run commands here (untrusted projects included).
    cmd.current_dir(dir)
        .args(["-c", "core.fsmonitor=false", "-c", "core.hooksPath=", "-c", "submodule.recurse=false"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        // A partial clone's lazy fetch would run the repo's own transport command.
        .env("GIT_NO_LAZY_FETCH", "1")
        // Older Git ignores GIT_NO_LAZY_FETCH; exclude standard transports as well.
        .env("GIT_ALLOW_PROTOCOL", "none")
        .env("LC_ALL", "C")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(index) = index {
        cmd.env("GIT_INDEX_FILE", index);
    }
    ide_core::process::prepare(&mut cmd);
    let mut child = cmd.spawn().ok()?;
    if let Some(input) = stdin {
        let mut pipe = child.stdin.take()?;
        let written = pipe.write_all(input);
        drop(pipe);
        if written.is_err() {
            let _ = child.wait();
            return None;
        }
    }
    let out = child.wait_with_output().ok()?;
    if !out.status.success() {
        tracing::debug!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
        return None;
    }
    Some(out)
}

#[cfg(all(test, unix))]
mod tests {
    use super::run;

    #[test]
    fn git_runs_without_lazy_fetch() {
        let tmp = tempfile::tempdir().unwrap();
        let out = run(tmp.path(), &["-c", "alias.probe=!printf '%s|' \"$GIT_NO_LAZY_FETCH\"", "probe"], None).unwrap();
        assert_eq!(String::from_utf8(out.stdout).unwrap(), "1|");
    }

    #[test]
    fn git_does_not_execute_repository_transport() {
        let tmp = tempfile::tempdir().unwrap();
        let git = ide_vcs::detected_git_executable().unwrap();
        for args in [
            vec!["init", "-q"],
            vec!["config", "remote.origin.url", "ssh://invalid.example/repo"],
            vec!["config", "protocol.ssh.allow", "always"],
            vec!["config", "core.sshCommand", "touch execution.marker; exit 1"],
        ] {
            assert!(std::process::Command::new(&git).current_dir(tmp.path()).args(args).status().unwrap().success());
        }
        // Positive control proves the SSH command is executable without the sandbox.
        let out = std::process::Command::new(git)
            .current_dir(tmp.path())
            .env_remove("GIT_ALLOW_PROTOCOL")
            .args(["ls-remote", "origin"])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(tmp.path().join("execution.marker").exists());
        std::fs::remove_file(tmp.path().join("execution.marker")).unwrap();
        assert!(run(tmp.path(), &["ls-remote", "origin"], None).is_none());
        assert!(!tmp.path().join("execution.marker").exists());
    }
}

#[cfg(test)]
mod transaction_tests {
    use crate::{Documents, FileMove, FileMoves};
    use ide_core::{LanguageId, WorkspaceEdit};
    use std::path::Path;
    use std::process::Command;
    use std::sync::Arc;

    fn perform(root: &Path, paths: &[(&str, &str)]) {
        let documents =
            Documents::new(Arc::new(|_| {}), Box::new(|_: &Path, _: Option<&str>| LanguageId::new("plaintext")));
        let moves: Vec<_> = paths
            .iter()
            .map(|(from, to)| FileMove { from: root.join(from).into(), to: root.join(to).into() })
            .collect();
        FileMoves::new()
            .perform(
                &documents,
                None,
                &moves,
                &WorkspaceEdit::default(),
                "Rename",
                Some(&[root.to_path_buf()]),
                &|edit| documents.apply_file_move_edits(edit),
            )
            .unwrap();
    }

    fn git(root: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(root)
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    }

    fn repo() -> tempfile::TempDir {
        let temporary = tempfile::tempdir().unwrap();
        git(temporary.path(), &["init", "-q"]);
        std::fs::create_dir(temporary.path().join("keep")).unwrap();
        std::fs::write(temporary.path().join("keep/base"), "base").unwrap();
        git(temporary.path(), &["add", "."]);
        git(temporary.path(), &["commit", "-qm", "init"]);
        temporary
    }

    #[test]
    fn rename_transfers_the_latest_staged_source() {
        let temporary = repo();
        let root = temporary.path();
        let source = root.join("keep/base");
        let target = root.join("keep/renamed");
        let planned =
            super::plan(&[FileMove { from: source.as_path().into(), to: target.as_path().into() }], &[root.to_owned()]);
        std::fs::write(&source, "later staged").unwrap();
        git(root, &["add", "keep/base"]);
        std::fs::write(&source, "working copy").unwrap();
        std::fs::rename(source, &target).unwrap();
        super::apply(&planned);
        assert_eq!(git(root, &["show", ":keep/renamed"]), "later staged");
        assert_eq!(std::fs::read_to_string(target).unwrap(), "working copy");
    }

    #[test]
    fn rename_preserves_an_independently_staged_destination() {
        let temporary = repo();
        let root = temporary.path();
        let source = root.join("keep/base");
        let target = root.join("keep/renamed");
        let planned =
            super::plan(&[FileMove { from: source.as_path().into(), to: target.as_path().into() }], &[root.to_owned()]);
        std::fs::write(&target, "destination revision").unwrap();
        git(root, &["add", "keep/renamed"]);
        std::fs::remove_file(&target).unwrap();
        std::fs::rename(source, target).unwrap();
        let before = std::fs::read(root.join(".git/index")).unwrap();
        super::apply(&planned);
        assert_eq!(git(root, &["show", ":keep/renamed"]), "destination revision");
        assert_eq!(std::fs::read(root.join(".git/index")).unwrap(), before);
    }

    #[test]
    fn rename_keeps_a_staged_file_at_a_destination_ancestor() {
        let temporary = repo();
        let root = temporary.path();
        let ancestor = root.join("other[1]");
        std::fs::write(&ancestor, "previous file").unwrap();
        git(root, &["add", ":(literal)other[1]"]);
        std::fs::remove_file(&ancestor).unwrap();
        perform(root, &[("keep/base", "other[1]/sub/new")]);
        assert_eq!(git(root, &["show", ":other[1]"]), "previous file");
        assert_eq!(git(root, &["show", ":keep/base"]), "base");
    }

    #[test]
    fn failed_intent_to_add_keeps_the_whole_repository_index_unchanged() {
        let temporary = repo();
        let root = temporary.path();
        git(root, &["sparse-checkout", "set", "--cone", "keep"]);
        std::fs::write(root.join("keep/ita"), "intent").unwrap();
        git(root, &["add", "-N", "keep/ita"]);
        let before = std::fs::read(root.join(".git/index")).unwrap();
        perform(root, &[("keep/base", "keep/renamed"), ("keep/ita", "excluded/ita")]);
        assert_eq!(std::fs::read(root.join(".git/index")).unwrap(), before);
        assert!(!root.join(".git/index.lock").exists());
    }

    #[test]
    fn transaction_preserves_staged_content_intent_to_add_and_other_flags() {
        let temporary = repo();
        let root = temporary.path();
        std::fs::write(root.join("keep/base"), "staged").unwrap();
        std::fs::write(root.join("keep/flagged"), "flagged").unwrap();
        git(root, &["add", "."]);
        git(root, &["update-index", "--assume-unchanged", "keep/flagged"]);
        let staged = git(root, &["rev-parse", ":keep/base"]);
        std::fs::write(root.join("keep/base"), "unstaged").unwrap();
        std::fs::write(root.join("keep/ita"), "intent").unwrap();
        git(root, &["add", "-N", "keep/ita"]);
        perform(root, &[("keep/base", "keep/renamed"), ("keep/ita", "keep/new-ita")]);
        assert_eq!(git(root, &["rev-parse", ":keep/renamed"]), staged);
        assert_eq!(std::fs::read_to_string(root.join("keep/renamed")).unwrap(), "unstaged");
        assert_eq!(git(root, &["ls-files", "-v", "--", "keep/flagged"]), "h keep/flagged\n");
        assert!(git(root, &["ls-files", "--debug", "--", "keep/new-ita"]).contains("flags: 20004000"));
        assert_eq!(git(root, &["ls-files", "--", "keep/base", "keep/ita"]), "");
        assert!(!root.join(".git/index.lock").exists());
    }

    #[test]
    fn transaction_keeps_unrelated_racy_file_visible_to_git_diff() {
        use std::fs::{File, FileTimes};
        use std::time::{Duration, SystemTime, UNIX_EPOCH};

        let temporary = repo();
        let root = temporary.path();
        git(root, &["config", "core.trustctime", "false"]);
        git(root, &["config", "core.checkStat", "minimal"]);
        let seconds = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() - 10;
        let modified = UNIX_EPOCH + Duration::from_secs(seconds);
        let file = root.join("keep/racy");
        std::fs::write(&file, "staged!!").unwrap();
        File::options().write(true).open(&file).unwrap().set_times(FileTimes::new().set_modified(modified)).unwrap();
        git(root, &["add", "keep/racy"]);
        // Equal file/index timestamps require Git's racy-entry content check.
        File::options()
            .write(true)
            .open(root.join(".git/index"))
            .unwrap()
            .set_times(FileTimes::new().set_modified(modified))
            .unwrap();
        std::fs::write(&file, "changed!").unwrap();
        File::options().write(true).open(&file).unwrap().set_times(FileTimes::new().set_modified(modified)).unwrap();
        assert_eq!(git(root, &["diff", "--name-only", "--", "keep/racy"]), "keep/racy\n");
        perform(root, &[("keep/base", "keep/renamed")]);
        assert_eq!(git(root, &["show", ":keep/racy"]), "staged!!");
        assert_eq!(git(root, &["diff", "--name-only", "--", "keep/racy"]), "keep/racy\n");
        assert_eq!(git(root, &["show", ":keep/renamed"]), "base");
        assert!(!root.join(".git/index.lock").exists());
    }

    #[cfg(unix)]
    fn symlink_index(root: &Path) -> std::path::PathBuf {
        use std::os::unix::fs::symlink;

        let target = root.join(".git/actual-index");
        std::fs::rename(root.join(".git/index"), &target).unwrap();
        std::fs::create_dir(root.join(".git/links")).unwrap();
        symlink("../actual-index", root.join(".git/links/hop")).unwrap();
        symlink("links/hop", root.join(".git/index")).unwrap();
        target
    }

    #[cfg(unix)]
    #[test]
    fn transaction_updates_symlink_index_target_and_preserves_relative_link_chain() {
        let temporary = repo();
        let root = temporary.path();
        let target = symlink_index(root);
        let before = std::fs::read(&target).unwrap();
        perform(root, &[("keep/base", "keep/renamed")]);
        assert_eq!(std::fs::read_link(root.join(".git/index")).unwrap(), Path::new("links/hop"));
        assert_eq!(std::fs::read_link(root.join(".git/links/hop")).unwrap(), Path::new("../actual-index"));
        assert_ne!(std::fs::read(&target).unwrap(), before);
        assert_eq!(git(root, &["show", ":keep/renamed"]), "base");
        assert_eq!(git(root, &["ls-files", "--", "keep/base"]), "");
        assert!(!root.join(".git/actual-index.lock").exists());
        assert!(!root.join(".git/index.lock").exists());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_index_target_lock_prevents_any_index_change() {
        let temporary = repo();
        let root = temporary.path();
        let target = symlink_index(root);
        let before = std::fs::read(&target).unwrap();
        let lock = root.join(".git/actual-index.lock");
        std::fs::write(&lock, "other git process").unwrap();
        perform(root, &[("keep/base", "keep/renamed")]);
        assert_eq!(std::fs::read_link(root.join(".git/index")).unwrap(), Path::new("links/hop"));
        assert_eq!(std::fs::read_link(root.join(".git/links/hop")).unwrap(), Path::new("../actual-index"));
        assert_eq!(std::fs::read(&target).unwrap(), before);
        assert_eq!(std::fs::read_to_string(&lock).unwrap(), "other git process");
        assert_eq!(git(root, &["show", ":keep/base"]), "base");
        assert_eq!(git(root, &["ls-files", "--", "keep/renamed"]), "");
        assert!(!root.join(".git/index.lock").exists());
    }

    #[cfg(unix)]
    #[test]
    fn transaction_preserves_shared_repository_index_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let temporary = repo();
        let root = temporary.path();
        let index = root.join(".git/index");
        git(root, &["config", "core.sharedRepository", "0660"]);
        std::fs::set_permissions(&index, std::fs::Permissions::from_mode(0o660)).unwrap();
        let before = std::fs::metadata(&index).unwrap().permissions().mode();
        perform(root, &[("keep/base", "keep/renamed")]);
        // Check before another Git command can refresh the index and mask the mode change.
        assert_eq!(std::fs::metadata(&index).unwrap().permissions().mode(), before);
    }

    #[test]
    fn existing_index_lock_is_preserved_and_prevents_any_index_change() {
        let temporary = repo();
        let root = temporary.path();
        let before = std::fs::read(root.join(".git/index")).unwrap();
        std::fs::write(root.join(".git/index.lock"), "other git process").unwrap();
        perform(root, &[("keep/base", "keep/renamed")]);
        assert_eq!(std::fs::read(root.join(".git/index")).unwrap(), before);
        assert_eq!(std::fs::read_to_string(root.join(".git/index.lock")).unwrap(), "other git process");
    }
}

#[cfg(test)]
mod batch_tests {
    use super::*;

    fn git(root: &Path, args: &[&str]) {
        assert!(Command::new("git").current_dir(root).args(args).output().unwrap().status.success());
    }

    fn mv(root: &Path, from: &str, to: &str) -> FileMove {
        FileMove { from: root.join(from).into(), to: root.join(to).into() }
    }

    fn plan_with(
        moves: &[FileMove],
        allowed: &[PathBuf],
        run: &mut impl FnMut(&Path, &[&str]) -> Option<Vec<u8>>,
    ) -> Vec<IndexMove> {
        group_locations(locate_with(moves, allowed, run).into_iter().flatten())
            .iter()
            .flat_map(|group| read_moves(group, run).unwrap())
            .collect()
    }

    #[test]
    fn batch_reads_each_repository_once_and_preserves_move_order() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        git(root, &["init", "-q"]);
        for name in ["a", "b", "ita", "untracked"] {
            std::fs::write(root.join(name), "content\n").unwrap();
        }
        git(root, &["add", "a", "b"]);
        git(root, &["add", "-N", "ita"]);
        let mut calls = Vec::new();
        let result = plan_with(
            &[
                mv(root, "b", "new/b"),
                mv(root, "ita", "new/ita"),
                mv(root, "a", "new/a"),
                mv(root, "untracked", "new/u"),
            ],
            &[root.to_path_buf()],
            &mut |dir, args| {
                calls.push(args[0].to_owned());
                run(dir, args, None).map(|out| out.stdout)
            },
        );
        assert_eq!(calls, ["rev-parse", "ls-files"]);
        assert_eq!(result.len(), 3);
        assert_eq!(result[0].entries[0].2, "b");
        assert_eq!(result[0].entries[0].3, "new/b");
        assert_eq!(result[1].intent_to_add, ["new/ita"]);
        assert_eq!(result[2].entries[0].2, "a");
    }

    #[test]
    fn large_batch_bounds_arguments_without_losing_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let names: Vec<_> = (0..1000).map(|i| format!("module-{i:04}-abcdefghijklmnopqrstuvwxyz.ts")).collect();
        let moves: Vec<_> = names.iter().map(|name| mv(&root, name, &format!("new-{name}"))).collect();
        let mut reads = 0;
        let result = plan_with(&moves, std::slice::from_ref(&root), &mut |_, args| {
            if args[0] == "rev-parse" {
                return Some(format!("{}\n", root.display()).into_bytes());
            }
            assert_eq!(args[0], "ls-files");
            reads += 1;
            let units: usize = args.iter().map(|arg| arg.encode_utf16().count() + 3).sum();
            assert!(units <= COMMAND_UNIT_BUDGET, "command arguments use {units} units");
            let mut text = String::new();
            for pathspec in &args[5..] {
                let path = pathspec.strip_prefix(":(literal)").unwrap();
                if path.starts_with("new-") {
                    continue;
                }
                text.push_str(&format!("100644 {} 0\t{path}\0  ctime: 0:0\n  size: 1\tflags: 0\n", "1".repeat(40)));
            }
            Some(text.into_bytes())
        });
        assert!(reads > 1, "large batches need multiple bounded reads");
        assert_eq!(result.len(), names.len());
        for (planned, name) in result.iter().zip(&names) {
            assert_eq!(planned.entries.len(), 1);
            assert_eq!(&planned.entries[0].2, name);
            assert_eq!(planned.entries[0].3, format!("new-{name}"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn invalid_utf8_child_suppresses_its_move_but_not_valid_siblings() {
        use std::io::Write;
        use std::process::Stdio;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        git(root, &["init", "-q"]);
        let output = Command::new("git")
            .current_dir(root)
            .args(["hash-object", "-w", "--stdin"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(output.status.success());
        let oid = String::from_utf8(output.stdout).unwrap();
        let mut input = Vec::new();
        for path in [b"folder/bad-\xff".as_slice(), b"folder/valid", b"ok", "replacement-\u{fffd}".as_bytes()] {
            input.extend_from_slice(format!("100644 {}\t", oid.trim()).as_bytes());
            input.extend_from_slice(path);
            input.push(0);
        }
        let mut child = Command::new("git")
            .current_dir(root)
            .args(["update-index", "-z", "--index-info"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(&input).unwrap();
        assert!(child.wait().unwrap().success());
        let planned = plan_with(
            &[
                mv(root, "folder", "newfolder"),
                mv(root, "ok", "renamed"),
                mv(root, "replacement-\u{fffd}", "new-replacement"),
            ],
            &[root.to_path_buf()],
            &mut |dir, args| run(dir, args, None).map(|out| out.stdout),
        );
        assert_eq!(planned.len(), 2);
        assert_eq!(planned[0].entries[0].2, "ok");
        assert_eq!(planned[0].entries[0].3, "renamed");
        assert_eq!(planned[1].entries[0].2, "replacement-\u{fffd}");
    }

    #[test]
    fn excluded_moves_do_not_suppress_siblings_or_cross_repository_gate() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        git(root, &["init", "-q"]);
        std::fs::create_dir(root.join("dir")).unwrap();
        for name in ["dir/skip", "dir/normal", "assumed", "ok"] {
            std::fs::write(root.join(name), "content\n").unwrap();
        }
        git(root, &["add", "."]);
        git(root, &["update-index", "--skip-worktree", "dir/skip"]);
        git(root, &["update-index", "--assume-unchanged", "assumed"]);
        let other = tempfile::tempdir().unwrap();
        git(other.path(), &["init", "-q"]);
        let cross = FileMove { from: root.join("ok").into(), to: other.path().join("other").into() };
        let result = plan_with(
            &[mv(root, "dir", "new"), mv(root, "assumed", "renamed"), cross, mv(root, "ok", "good")],
            &[root.to_path_buf(), other.path().to_path_buf()],
            &mut |dir, args| run(dir, args, None).map(|out| out.stdout),
        );
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].entries[0].3, "good");
    }
}
