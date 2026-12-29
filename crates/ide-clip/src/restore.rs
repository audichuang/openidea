//! Restore planning: turn a parsed payload into file actions.
//!
//! Port of ClipCodeVSCode `src/restore.ts` and `src/restoreBase.ts`
//! (commit 0aa24c8).

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::mem::size_of;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::format::{ChangeType, ParsedEntry, ascii_trim};
use crate::fsutil::{create_file, delete_file, flush_to_disk, must_not_overwrite, replace_file_if};
use crate::nontext;
use crate::paths::{
    RejectReason, has_git_segment, lands_in_git_dir, resolve_delete_target, resolve_write_target, safe_restore_target,
};

/// One file from the payload; `parse_clipboard` produces these.
pub type RestoreEntry = ParsedEntry;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateOperation {
    pub relative_path: String,
    pub absolute_path: PathBuf,
    /// The text to write; empty for a non-text entry (see `non_text`), whose
    /// Base64 is never exposed to a preview.
    pub content: String,
    pub existed: bool,
    /// The root this target was validated against.
    pub root_path: PathBuf,
    /// A non-text entry's verified bytes: written as is instead of `content`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub non_text: Option<NonTextWrite>,
}

impl CreateOperation {
    /// Raw size of a non-text entry, for a preview's "non-text file · 4.0 KB".
    pub fn non_text_size(&self) -> Option<u64> {
        self.non_text.as_ref().map(|n| n.bytes.len() as u64)
    }

    /// An existing target that already holds exactly these bytes: reported
    /// unchanged, never written, and no overwrite permission is needed.
    pub fn is_identical(&self) -> bool {
        self.existed && self.non_text.as_ref().is_some_and(|n| n.identical)
    }
}

/// The bytes of a non-text entry, length and SHA-256 already verified.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NonTextWrite {
    #[serde(with = "nontext::serde_bytes_base64")]
    pub bytes: Vec<u8>,
    /// The target held exactly these bytes when the plan was made.
    pub identical: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteOperation {
    pub relative_path: String,
    pub absolute_path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SkipReason {
    AlreadyAbsent,
    UnresolvedPath,
    AmbiguousPath,
    PlaceholderBody,
    /// The file on disk is not UTF-8 (or cannot be verified). Writing UTF-8
    /// over it would silently change its encoding.
    NonUtf8Target,
    /// A non-text entry whose Base64 does not decode, or whose size or
    /// SHA-256 differs from its placeholder line.
    CorruptNonText,
    /// The target path exists and is not a regular file (a directory): paste never replaces it.
    TargetNotFile,
    /// Two or more entries map to the same file (letter case on a case-insensitive file system, a symlinked
    /// folder, an explicit mapping): every one of them is skipped.
    TargetCollision,
    /// One of the target's parent paths is an existing file, so no folder can be created for it.
    ParentNotFolder,
}

impl SkipReason {
    /// The exact TS reason string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AlreadyAbsent => "ALREADY_ABSENT",
            Self::UnresolvedPath => "UNRESOLVED_PATH",
            Self::AmbiguousPath => "AMBIGUOUS_PATH",
            Self::PlaceholderBody => "PLACEHOLDER_BODY",
            Self::NonUtf8Target => "NON_UTF8_TARGET",
            Self::CorruptNonText => "CORRUPT_NON_TEXT",
            Self::TargetNotFile => "TARGET_NOT_FILE",
            Self::TargetCollision => "TARGET_COLLISION",
            Self::ParentNotFolder => "PARENT_NOT_FOLDER",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedOperation {
    pub raw_path: String,
    pub relative_path: Option<String>,
    pub reason: SkipReason,
    /// Additional explanation without changing the TS-compatible reason code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<SkipDetail>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SkipDetail {
    ProtectedGitMetadata,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestorePlan {
    /// Every root the plan was validated against; re-checked before writes.
    pub roots: Vec<PathBuf>,
    pub create_operations: Vec<CreateOperation>,
    pub delete_operations: Vec<DeleteOperation>,
    pub skipped_operations: Vec<SkippedOperation>,
}

impl RestorePlan {
    /// Owned buffer capacities, excluding this inline struct and allocator
    /// bookkeeping. This includes spare vector slots and spare string/path
    /// capacity; content length alone is not a retained-memory estimate.
    pub fn retained_heap_bytes(&self) -> usize {
        let mut bytes = self.roots.capacity() * size_of::<PathBuf>()
            + self.create_operations.capacity() * size_of::<CreateOperation>()
            + self.delete_operations.capacity() * size_of::<DeleteOperation>()
            + self.skipped_operations.capacity() * size_of::<SkippedOperation>();
        for root in &self.roots {
            bytes = bytes.saturating_add(root.capacity());
        }
        for op in &self.create_operations {
            bytes = bytes
                .saturating_add(op.relative_path.capacity())
                .saturating_add(op.absolute_path.capacity())
                .saturating_add(op.content.capacity())
                .saturating_add(op.root_path.capacity())
                .saturating_add(op.non_text.as_ref().map_or(0, |n| n.bytes.capacity()));
        }
        for op in &self.delete_operations {
            bytes = bytes.saturating_add(op.relative_path.capacity()).saturating_add(op.absolute_path.capacity());
        }
        for op in &self.skipped_operations {
            bytes = bytes
                .saturating_add(op.raw_path.capacity())
                .saturating_add(op.relative_path.as_ref().map_or(0, String::capacity));
        }
        bytes
    }

    /// Create operations whose target exists now: the overwrites a paste needs
    /// permission for. A non-text target that already holds the same bytes is
    /// not one: it is left unchanged.
    pub fn existing_targets(&self) -> usize {
        self.create_operations.iter().filter(|o| o.existed && !o.is_identical()).count()
    }
}

/// What the user confirmed. Unchecked operations are indices into the
/// plan's `create_operations` / `delete_operations`; they are not run and
/// not counted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreSelection {
    pub overwrite_existing: bool,
    pub skip_existing: bool,
    pub unchecked_creates: BTreeSet<usize>,
    pub unchecked_deletes: BTreeSet<usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreExecutionResult {
    pub created_count: usize,
    pub overwritten_count: usize,
    pub skipped_existing_count: usize,
    /// Non-text targets that already held the pasted bytes: not written.
    #[serde(default)]
    pub unchanged_count: usize,
    /// Entries refused during planning, separate from keeping existing files.
    #[serde(default)]
    pub planned_skipped_count: usize,
    pub deleted_count: usize,
    pub errors: Vec<String>,
}

impl RestoreExecutionResult {
    /// Rows that wrote nothing: refused at planning, kept as existing files, or failed while writing (each
    /// failed row has one entry in `errors`).
    pub fn total_skipped(&self) -> usize {
        self.planned_skipped_count.saturating_add(self.skipped_existing_count).saturating_add(self.errors.len())
    }
}

pub fn plan_restore<P: AsRef<Path>>(roots: &[P], entries: &[RestoreEntry]) -> RestorePlan {
    let mut plan = RestorePlan {
        roots: roots.iter().map(|r| r.as_ref().to_path_buf()).collect(),
        create_operations: Vec::new(),
        delete_operations: Vec::new(),
        skipped_operations: Vec::new(),
    };

    for entry in entries {
        let skip = |relative_path, reason| SkippedOperation {
            raw_path: entry.path.clone(),
            relative_path,
            reason,
            detail: None,
        };
        let protected = || SkippedOperation {
            detail: Some(SkipDetail::ProtectedGitMetadata),
            ..skip(None, SkipReason::UnresolvedPath)
        };

        if has_git_segment(&entry.path) {
            plan.skipped_operations.push(protected());
            continue;
        }

        if entry.change_types.contains(&ChangeType::Deleted) {
            match resolve_delete_target(roots, &entry.path) {
                Ok(t) if lands_in_git_dir(&t.absolute_path) => {
                    plan.skipped_operations.push(protected());
                }
                Ok(t) => plan
                    .delete_operations
                    .push(DeleteOperation { relative_path: t.relative_path, absolute_path: t.absolute_path }),
                Err(e) => {
                    let reason = match e.reason {
                        RejectReason::MissingPath => SkipReason::AlreadyAbsent,
                        RejectReason::AmbiguousPath => SkipReason::AmbiguousPath,
                        _ => SkipReason::UnresolvedPath,
                    };
                    // An UNRESOLVED path carries no relative path, even one
                    // refused for escaping through a symlink.
                    let rel = if reason == SkipReason::UnresolvedPath { None } else { e.relative_path };
                    plan.skipped_operations.push(skip(rel, reason));
                }
            }
            continue;
        }

        // Before the generic guard: the non-text placeholder starts like any
        // other placeholder, which is what makes an older reader skip it.
        // A text file that starts with the placeholder line arrives escaped and un-escaped here: it is
        // restored as the text it is, neither decoded nor skipped.
        let parsed = if entry.escaped_placeholder { None } else { nontext::parse_body(&entry.content) };
        let non_text = match parsed {
            Some(Ok(bytes)) => Some(bytes),
            Some(Err(_)) => {
                plan.skipped_operations.push(skip(None, SkipReason::CorruptNonText));
                continue;
            }
            None => None,
        };

        if non_text.is_none() && !entry.escaped_placeholder && is_placeholder_body(&entry.content) {
            plan.skipped_operations.push(skip(None, SkipReason::PlaceholderBody));
            continue;
        }

        let t = match resolve_write_target(roots, &entry.path) {
            Ok(t) => t,
            Err(e) => {
                let op = if e.reason == RejectReason::AmbiguousPath {
                    skip(e.relative_path, SkipReason::AmbiguousPath)
                } else {
                    skip(None, SkipReason::UnresolvedPath)
                };
                plan.skipped_operations.push(op);
                continue;
            }
        };

        // Also through a symlink, or into a destination that is itself a
        // Git directory.
        if has_git_segment(&t.relative_path) || lands_in_git_dir(&t.absolute_path) {
            plan.skipped_operations.push(protected());
            continue;
        }

        // A directory (or another non-file) at the target: this row is skipped, the others go on.
        if fs::metadata(&t.absolute_path).is_ok_and(|m| !m.is_file()) {
            plan.skipped_operations.push(skip(Some(t.relative_path), SkipReason::TargetNotFile));
            continue;
        }

        // A file where a parent folder must be: nothing can be created below it. This row is skipped too.
        if parent_is_file(&t.absolute_path) {
            plan.skipped_operations.push(skip(Some(t.relative_path), SkipReason::ParentNotFolder));
            continue;
        }

        // Raw bytes are written as is: there is no encoding to preserve.
        if non_text.is_none() && must_not_overwrite(&t.absolute_path) {
            plan.skipped_operations.push(skip(Some(t.relative_path), SkipReason::NonUtf8Target));
            continue;
        }

        let existed = t.existed || t.absolute_path.exists();
        let non_text =
            non_text.map(|bytes| NonTextWrite { identical: existed && holds_bytes(&t.absolute_path, &bytes), bytes });
        let content = if non_text.is_some() { String::new() } else { entry.content.clone() };
        plan.create_operations.push(CreateOperation {
            relative_path: t.relative_path,
            absolute_path: t.absolute_path,
            content,
            existed,
            root_path: t.root_path,
            non_text,
        });
    }

    plan
}

/// Whether the nearest existing ancestor of `path` is not a folder (an existing file lies where a parent
/// folder is needed). Missing ancestors are fine: the write creates them.
fn parent_is_file(path: &Path) -> bool {
    for ancestor in path.ancestors().skip(1) {
        match fs::metadata(ancestor) {
            Ok(m) => return !m.is_dir(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            // Not a directory further up (a file above a missing name): same situation.
            Err(e) if e.kind() == std::io::ErrorKind::NotADirectory => return true,
            Err(_) => return false,
        }
    }
    false
}

/// Whether the regular file at `path` holds exactly `bytes` (size first, so a
/// different-sized file is not read).
fn holds_bytes(path: &Path, bytes: &[u8]) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == bytes.len() as u64)
        && fs::read(path).is_ok_and(|on_disk| on_disk == bytes)
}

/// The copy side substitutes a one-line comment for a file it could not
/// embed. Only the FIRST line is tested, so trailing noise (a footer, a
/// stray line) cannot disarm the guard. Accepted false positive: a real file
/// whose first line is one of these markers is skipped.
fn is_placeholder_body(content: &str) -> bool {
    let body = ascii_trim(content);
    let first = ascii_trim(body.split('\n').next().unwrap_or(""));
    first.starts_with("// File skipped: ")
        || first == "// Unable to read file content"
        || first == "// Error reading file content"
}

/// Runs the confirmed part of `plan`. Containment and encoding are
/// re-checked right before each write: the filesystem may have changed
/// while the user was looking at the preview.
///
/// Operations run serially in plan order, so ops that depend on each other
/// (see [`has_path_dependencies`]) are always deterministic.
pub fn execute_restore_plan(plan: &RestorePlan, selection: &RestoreSelection) -> RestoreExecutionResult {
    execute_restore_plan_observed(plan, selection, &|_| true, &|_| true, &mut |_, _| {}, &mut |_| {})
}

/// Why a row was left alone: another program wrote its file after the preview. The UI translates this text,
/// like those of `io_error_text`.
pub(crate) const CHANGED_SINCE_PREVIEW: &str = "Another program changed it after the preview, so it was left as it is";

/// Why a row was left alone: replacing or deleting its file would have lost the only copy. Translated like
/// [`CHANGED_SINCE_PREVIEW`].
pub const NOT_KEPT: &str = "Its current content could not be saved to Local History, so it was left as it is";

/// [`execute_restore_plan`] with a sink that observes every file as soon
/// as its write committed (created or overwritten; a skipped row wrote
/// nothing): a remote worker's e2e paste-hold keys on the first.
///
/// `unchanged` says whether an existing file is still the one the preview showed; it is asked right before
/// that file is replaced or deleted. A file planned as new is never written over one that appeared since.
/// `keep` is told every file before that check, while it holds its content; `false` leaves the file alone.
/// `after_delete` is told each file that was deleted.
pub fn execute_restore_plan_observed(
    plan: &RestorePlan,
    selection: &RestoreSelection,
    keep: &dyn Fn(&Path) -> bool,
    unchanged: &dyn Fn(&Path) -> bool,
    after_write: &mut dyn FnMut(&CreateOperation, &CreateOutcome),
    after_delete: &mut dyn FnMut(&Path),
) -> RestoreExecutionResult {
    let mut result =
        RestoreExecutionResult { planned_skipped_count: plan.skipped_operations.len(), ..Default::default() };

    for (i, op) in plan.create_operations.iter().enumerate() {
        if selection.unchecked_creates.contains(&i) {
            continue;
        }
        // The plan's FULL root set, not only the op's own root.
        match run_create(&plan.roots, selection, op, keep, unchanged) {
            Ok(outcome @ (CreateOutcome::Created | CreateOutcome::Overwritten)) => {
                match outcome {
                    CreateOutcome::Created => result.created_count += 1,
                    CreateOutcome::Overwritten => result.overwritten_count += 1,
                    CreateOutcome::Skipped | CreateOutcome::Unchanged => unreachable!(),
                }
                after_write(op, &outcome);
            }
            Ok(CreateOutcome::Skipped) => result.skipped_existing_count += 1,
            Ok(CreateOutcome::Unchanged) => result.unchanged_count += 1,
            Err(message) => result.errors.push(message),
        }
    }

    for (i, op) in plan.delete_operations.iter().enumerate() {
        if selection.unchecked_deletes.contains(&i) {
            continue;
        }
        // A symlink appearing between plan and execute must not turn a
        // contained target into one outside the workspace.
        if !safe_restore_target(&plan.roots, &op.absolute_path) || has_git_segment(&op.relative_path) {
            result.errors.push(format!("{}: unsafe path", op.relative_path));
            continue;
        }
        if op.absolute_path.exists() {
            if !keep(&op.absolute_path) {
                result.errors.push(format!("{}: {NOT_KEPT}", op.relative_path));
                continue;
            }
            if !unchanged(&op.absolute_path) {
                result.errors.push(format!("{}: {CHANGED_SINCE_PREVIEW}", op.relative_path));
                continue;
            }
            match delete_file(&op.absolute_path) {
                Ok(()) => {
                    result.deleted_count += 1;
                    after_delete(&op.absolute_path);
                }
                Err(e) => result.errors.push(format!("{}: {}", op.relative_path, io_error_text(&e))),
            }
        }
    }

    if result.created_count + result.overwritten_count > 0 {
        for root in &plan.roots {
            flush_to_disk(root);
        }
    }
    result
}

/// What one create operation ended in. A skipped row wrote nothing.
pub enum CreateOutcome {
    Created,
    Overwritten,
    Skipped,
    /// A non-text target already held the bytes; nothing was written.
    Unchanged,
}

fn run_create(
    roots: &[PathBuf],
    selection: &RestoreSelection,
    op: &CreateOperation,
    keep: &dyn Fn(&Path) -> bool,
    unchanged: &dyn Fn(&Path) -> bool,
) -> Result<CreateOutcome, String> {
    let path = &op.absolute_path;
    if !safe_restore_target(roots, path) || has_git_segment(&op.relative_path) {
        return Err(format!("{}: unsafe path", op.relative_path));
    }
    let changed = || Err(format!("{}: {CHANGED_SINCE_PREVIEW}", op.relative_path));
    let non_text = op.non_text.as_ref().map(|n| n.bytes.as_slice());
    let bytes = non_text.unwrap_or(op.content.as_bytes());
    let landed = if op.existed {
        let kept = || if unchanged(path) { Ok(CreateOutcome::Skipped) } else { changed() };
        if non_text.is_none() && must_not_overwrite(path) {
            return kept();
        }
        match fs::metadata(path) {
            Ok(info) if info.is_dir() => return kept(),
            Ok(_) if non_text.is_some_and(|b| holds_bytes(path, b)) => return Ok(CreateOutcome::Unchanged),
            Ok(_) if selection.skip_existing || !selection.overwrite_existing => return Ok(CreateOutcome::Skipped),
            // A hard link that appeared after the preview needs no check of its
            // own: the write replaces this entry, never the shared file.
            _ if !keep(path) => return Err(format!("{}: {NOT_KEPT}", op.relative_path)),
            _ => replace_file_if(path, bytes, || unchanged(path)),
        }
    } else if !keep(path) {
        // Its file is gone, but an editor can still have the text unsaved.
        return Err(format!("{}: {NOT_KEPT}", op.relative_path));
    } else {
        create_file(path, bytes)
    };
    match landed {
        Ok(true) if op.existed => Ok(CreateOutcome::Overwritten),
        Ok(true) => Ok(CreateOutcome::Created),
        Ok(false) => changed(),
        Err(e) => Err(format!("{}: {}", op.relative_path, io_error_text(&e))),
    }
}

/// What a failed write or delete says to the user (spec "Pasting": never the raw OS message). The UI
/// translates these exact texts (`src/features/vcs/clipNonText.tsx`, `errorLineText`).
fn io_error_text(e: &std::io::Error) -> &'static str {
    use std::io::ErrorKind::*;
    match e.kind() {
        PermissionDenied => "Folder is not writable",
        NotFound => "File or folder not found",
        AlreadyExists => "A file or folder already exists at that path",
        NotADirectory => "A file is in the way of its parent folder",
        IsADirectory => "The target is a folder",
        StorageFull => "The disk is full",
        ReadOnlyFilesystem => "The file system is read-only",
        _ => "Could not apply the change",
    }
}

/// True if any path equals another, or is an ancestor directory of another
/// (a file at `src` plus a file at `src/a.ts`): such outcomes depend on
/// order. `src` vs `srcfoo` does not conflict.
pub fn has_path_dependencies<P: AsRef<Path>>(paths: &[P]) -> bool {
    let paths: Vec<String> = paths.iter().map(|p| p.as_ref().to_string_lossy().into_owned()).collect();
    let set: HashSet<&str> = paths.iter().map(String::as_str).collect();
    if set.len() != paths.len() {
        return true;
    }
    paths.iter().any(|p| p.char_indices().any(|(i, c)| (c == '/' || c == '\\') && set.contains(&p[..i])))
}

// ---- restoreBase: "off by one folder level" detection ----

/// A one-level offset applied to every relative path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RestoreBase {
    /// Drop a redundant leading `segment/`.
    Strip { segment: String },
    /// Nest everything under an existing `prefix/`.
    Add { prefix: String },
    /// Swap a leading `from/` for `to/` (`""`: the destination root itself).
    Replace { from: String, to: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreBaseSuggestion {
    pub base: RestoreBase,
    /// Human description for the confirmation prompt.
    pub label: String,
    /// Subdir-bearing files that land in an existing dir under this base.
    pub matched: usize,
    /// Subdir-bearing files considered.
    pub total: usize,
}

/// Directory lookups, as slash-joined path strings (as in TS).
pub trait DirProbe {
    fn is_dir(&self, abs_path: &str) -> bool;
    fn child_dirs(&self, root_abs_path: &str) -> Vec<String>;
}

/// Real-filesystem `DirProbe`.
pub struct FsProbe;

impl DirProbe for FsProbe {
    fn is_dir(&self, abs_path: &str) -> bool {
        fs::metadata(abs_path).is_ok_and(|m| m.is_dir())
    }

    fn child_dirs(&self, root_abs_path: &str) -> Vec<String> {
        let Ok(entries) = fs::read_dir(root_abs_path) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect()
    }
}

pub fn apply_restore_base(base: &RestoreBase, relative_path: &str) -> String {
    match base {
        RestoreBase::Add { prefix } => format!("{prefix}/{relative_path}"),
        RestoreBase::Strip { segment } => match relative_path.split_once('/') {
            Some((first, rest)) if first == segment => rest.to_owned(),
            _ => relative_path.to_owned(),
        },
        RestoreBase::Replace { from, to } => {
            match relative_path.strip_prefix(from.as_str()).and_then(|r| r.strip_prefix('/')) {
                Some(rest) if to.is_empty() => rest.to_owned(),
                Some(rest) => format!("{to}/{rest}"),
                None => relative_path.to_owned(),
            }
        }
    }
}

/// Rejects POSIX absolutes, Windows drive paths and UNC paths.
pub fn is_relative(p: &str) -> bool {
    let b = p.as_bytes();
    let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'/' || b[2] == b'\\');
    !p.is_empty() && !p.starts_with('/') && !drive && !p.starts_with('\\')
}

fn join_path(root: &str, rel: &str) -> String {
    format!("{}/{rel}", root.trim_end_matches('/'))
}

fn base_name_of(p: &str) -> String {
    let p = p.replace('\\', "/");
    p.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_owned()
}

/// True when `rel`'s parent directory already exists under `primary_root`.
fn parent_exists(primary_root: &str, rel: &str, probe: &dyn DirProbe) -> bool {
    rel.rfind('/').is_some_and(|i| probe.is_dir(&join_path(primary_root, &rel[..i])))
}

fn first_segments<'a>(multi: &[&'a str]) -> BTreeSet<&'a str> {
    multi.iter().map(|p| p.split_once('/').map_or(*p, |(first, _)| first)).collect()
}

fn suggest_from_source_root(
    primary_root: &str,
    rels: &[&str],
    probe: &dyn DirProbe,
    source_root: &str,
) -> Option<RestoreBaseSuggestion> {
    if rels.is_empty() {
        return None;
    }
    let target_name = base_name_of(primary_root);
    // Same-named root: the paths are already anchored correctly.
    if target_name == source_root {
        return None;
    }
    let all = |base, label| Some(RestoreBaseSuggestion { base, label, matched: rels.len(), total: rels.len() });

    let multi: Vec<&str> = rels.iter().copied().filter(|p| p.contains('/')).collect();
    let firsts = first_segments(&multi);
    // Relocating is only safe when the paths do NOT already land here: in a
    // flat-layout repo (proj/proj) the same-named folder always exists.
    let already_anchored = rels.iter().any(|p| parent_exists(primary_root, p, probe));

    // Copied from the parent: strip this repo's own folder name.
    if !multi.is_empty() && firsts.len() == 1 && firsts.first() == Some(&target_name.as_str()) {
        if already_anchored {
            return None;
        }
        let label = format!("remove the leading \"{target_name}/\"");
        return all(RestoreBase::Strip { segment: target_name }, label);
    }

    // Copied with the repo as root, and that folder exists here.
    if probe.is_dir(&format!("{}/{source_root}", primary_root.trim_end_matches('/'))) {
        if already_anchored {
            return None;
        }
        let label = format!("place everything under \"{source_root}/\"");
        let prefix = source_root.to_owned();
        return all(RestoreBase::Add { prefix }, label);
    }

    // A genuinely different location: don't guess.
    None
}

/// How far [`suggest_folder_match`] looks for folders besides the repositories it is given.
const MATCH_SCAN_DEPTH: usize = 4;
const MATCH_SCAN_DIRS: usize = 5000;

/// A payload whose shared folders sit elsewhere here (`aaa/ccc/repo-1/…` into a project holding
/// `bbb/ddd/repo-1`): swaps the shared leading folders, up to the deepest one named like exactly one
/// folder here, for that folder. `repos` are folders relative to `primary_root` known without a scan
/// (the project's repositories, at any depth); the rest is a shallow scan. Several namesakes, or
/// paths that already land in an existing folder, suggest nothing.
pub fn suggest_folder_match(
    primary_root: &str,
    relative_paths: &[String],
    probe: &dyn DirProbe,
    repos: &[String],
) -> Option<RestoreBaseSuggestion> {
    let rels: Vec<&str> = relative_paths.iter().map(String::as_str).filter(|p| is_relative(p)).collect();
    let mut common: Vec<&str> = rels.first()?.split('/').collect();
    for p in &rels {
        let dirs: Vec<&str> = p.split('/').collect();
        let shared = common.iter().zip(&dirs[..dirs.len() - 1]).take_while(|(a, b)| a == b).count();
        common.truncate(shared);
    }
    if common.is_empty() {
        return None;
    }
    // Paths whose first folder exists here are already anchored on this project.
    if probe.is_dir(&join_path(primary_root, common[0])) {
        return None;
    }
    let windows = primary_root.as_bytes().get(1) == Some(&b':') || primary_root.starts_with("\\\\");
    let same = |a: &str, b: &str| if windows { a.eq_ignore_ascii_case(b) } else { a == b };
    let root_name = base_name_of(primary_root);
    // None: no namesake at any depth; Some(None): one that must not be guessed (several, or the same place).
    let find = |dirs: &[String]| -> Option<Option<RestoreBaseSuggestion>> {
        for k in (0..common.len()).rev() {
            let from = common[..=k].join("/");
            let mut hits: Vec<&str> = dirs
                .iter()
                .map(String::as_str)
                .filter(|d| !d.is_empty() && same(&base_name_of(d), common[k]))
                .collect();
            if same(&root_name, common[k]) {
                hits.push("");
            }
            hits.sort_unstable();
            hits.dedup();
            match hits.as_slice() {
                [] => continue,
                [to] if *to != from => {
                    let to = (*to).to_owned();
                    let label = if to.is_empty() {
                        format!("remove the leading \"{from}/\"")
                    } else {
                        format!("\"{to}/\" instead of \"{from}/\"")
                    };
                    let n = rels.len();
                    let base = RestoreBase::Replace { from, to };
                    return Some(Some(RestoreBaseSuggestion { base, label, matched: n, total: n }));
                }
                _ => return Some(None),
            }
        }
        None
    };

    // A repository wins over plain folders, and spares the scan.
    let mut dirs: Vec<String> = repos.iter().map(|r| r.replace('\\', "/").trim_matches('/').to_owned()).collect();
    if let Some(found) = find(&dirs) {
        return found;
    }
    let mut level = vec![String::new()];
    for _ in 0..MATCH_SCAN_DEPTH {
        let mut next = Vec::new();
        for rel in &level {
            let abs = if rel.is_empty() { primary_root.to_owned() } else { join_path(primary_root, rel) };
            for name in probe.child_dirs(&abs) {
                if name.starts_with('.') || ["node_modules", "target"].contains(&name.as_str()) {
                    continue;
                }
                next.push(if rel.is_empty() { name } else { format!("{rel}/{name}") });
            }
        }
        dirs.extend(next.iter().cloned());
        if dirs.len() > MATCH_SCAN_DIRS {
            break;
        }
        level = next;
    }
    find(&dirs).flatten()
}

pub fn suggest_restore_base(
    primary_root: &str,
    relative_paths: &[String],
    probe: &dyn DirProbe,
    source_root: Option<&str>,
) -> Option<RestoreBaseSuggestion> {
    let rels: Vec<&str> = relative_paths.iter().map(String::as_str).filter(|p| is_relative(p)).collect();

    // Source-root metadata aligns deterministically, even for one file.
    if let Some(source_root) = source_root.filter(|s| !s.is_empty()) {
        return suggest_from_source_root(primary_root, &rels, probe, source_root);
    }

    // The heuristic needs >= 2 subdir-bearing paths so one coincidental path
    // cannot drive a relocation.
    let multi: Vec<&str> = rels.iter().copied().filter(|p| p.contains('/')).collect();
    if multi.len() < 2 {
        return None;
    }

    let score = |base: Option<&RestoreBase>| {
        multi
            .iter()
            .filter(|p| match base {
                Some(b) => parent_exists(primary_root, &apply_restore_base(b, p), probe),
                None => parent_exists(primary_root, p, probe),
            })
            .count()
    };
    let identity_score = score(None);

    let mut candidates: Vec<(RestoreBase, usize, String)> = Vec::new();

    // strip: every subdir-bearing path shares one leading segment AND it is
    // the workspace folder's own name (not a legit top folder like
    // `examples/`).
    let firsts = first_segments(&multi);
    if firsts.len() == 1 && firsts.first() == Some(&base_name_of(primary_root).as_str()) {
        let segment = firsts.first().unwrap().to_string();
        let label = format!("remove the leading \"{segment}/\"");
        let base = RestoreBase::Strip { segment };
        candidates.push((base.clone(), score(Some(&base)), label));
    }

    // add: nest under each directory that already exists at the root.
    for prefix in probe.child_dirs(primary_root) {
        let label = format!("place everything under \"{prefix}/\"");
        let base = RestoreBase::Add { prefix };
        candidates.push((base.clone(), score(Some(&base)), label));
    }
    if candidates.is_empty() {
        return None;
    }

    // The winning score must be unique, except that a basename-anchored
    // strip may win a tie since it is unambiguous.
    let max_score = candidates.iter().map(|c| c.1).max().unwrap_or(0);
    let top: Vec<_> = candidates.into_iter().filter(|c| c.1 == max_score).collect();
    let best = if top.len() == 1 {
        top.into_iter().next()
    } else {
        top.into_iter().find(|c| matches!(c.0, RestoreBase::Strip { .. }))
    }?;

    // Only a confident offset: beat identity and match a majority.
    if best.1 <= identity_score || best.1 * 2 < multi.len() {
        return None;
    }
    Some(RestoreBaseSuggestion { base: best.0, label: best.2, matched: best.1, total: multi.len() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::PayloadFile;
    use crate::format::{BuildPayloadOptions, build_payload, parse_clipboard};

    const HEADER: &str = "// file: $FILE_PATH";

    fn entry(path: &str, content: &str) -> RestoreEntry {
        RestoreEntry {
            path: path.into(),
            content: content.into(),
            change_types: BTreeSet::new(),
            escaped_placeholder: false,
        }
    }

    fn deleted(path: &str) -> RestoreEntry {
        RestoreEntry { change_types: [ChangeType::Deleted].into(), ..entry(path, "") }
    }

    fn tmp() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        (dir, root)
    }

    fn overwrite() -> RestoreSelection {
        RestoreSelection { overwrite_existing: true, ..Default::default() }
    }

    fn rels(plan: &RestorePlan) -> Vec<&str> {
        plan.create_operations.iter().map(|o| o.relative_path.as_str()).collect()
    }

    fn read(p: PathBuf) -> String {
        fs::read_to_string(p).unwrap()
    }

    #[test]
    fn restore_unmatched_absolute_paths_keep_their_directory_tree() {
        let (_d, root) = tmp();
        let paths = [
            (
                r"D:\Users\author\.m2\repository\library.jar!\com\example\Library$Inner.java",
                "D/Users/author/.m2/repository/library.jar!/com/example/Library$Inner.java",
            ),
            ("/foreign/checkout/src/New.kt", "foreign/checkout/src/New.kt"),
            (r"\\server\share\arbitrary\New.txt", "server/share/arbitrary/New.txt"),
        ];
        let payload: Vec<String> =
            paths.iter().enumerate().map(|(i, (src, _))| format!("// file: {src}\ncontent-{i}")).collect();
        let entries = parse_clipboard(&payload.join("\n"), HEADER);
        let plan = plan_restore(&[&root], &entries);
        assert_eq!(rels(&plan), paths.map(|p| p.1));
        assert!(plan.skipped_operations.is_empty());
        let result = execute_restore_plan(&plan, &RestoreSelection::default());
        assert_eq!(result.created_count, paths.len());
        assert!(result.errors.is_empty());
        for (i, (_, rel)) in paths.iter().enumerate() {
            assert_eq!(read(root.join(rel)), format!("content-{i}"));
        }
    }

    /// A Git directory's shape: what `paths::is_git_dir` recognises.
    fn fake_git_dir(dir: &Path) {
        fs::create_dir_all(dir.join("objects")).unwrap();
        fs::create_dir_all(dir.join("refs")).unwrap();
        fs::create_dir_all(dir.join("hooks")).unwrap();
        fs::write(dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    }

    #[test]
    fn a_destination_that_is_a_git_directory_skips_every_entry() {
        let (_d, root) = tmp();
        let bare = root.join("bare.git");
        fake_git_dir(&bare);
        let entries = [entry("hooks/pre-commit", "x"), entry("config", "y")];
        let plan = plan_restore(&[&bare], &entries);
        assert!(plan.create_operations.is_empty());
        assert_eq!(plan.skipped_operations.len(), 2);
        assert!(plan.skipped_operations.iter().all(|s| s.reason == SkipReason::UnresolvedPath));
        assert!(!bare.join("hooks/pre-commit").exists());
    }

    /// A folder symlink inside the destination that leads into `.git`: the
    /// entry's path has no `.git` segment, but its write would land there.
    /// That entry is a skipped row; the others are written.
    #[cfg(unix)]
    #[test]
    fn an_entry_reaching_git_through_a_symlink_is_skipped_and_the_rest_written() {
        let (_d, root) = tmp();
        fake_git_dir(&root.join(".git"));
        std::os::unix::fs::symlink(root.join(".git"), root.join("gitlink")).unwrap();
        fs::write(root.join("gitlink/config"), "[core]\n").unwrap();
        let entries = [entry("gitlink/hooks/pre-commit", "owned"), deleted("gitlink/config"), entry("ok.txt", "fine")];
        let plan = plan_restore(&[&root], &entries);
        assert_eq!(rels(&plan), ["ok.txt"]);
        assert!(plan.delete_operations.is_empty());
        assert_eq!(plan.skipped_operations.len(), 2);
        let result = execute_restore_plan(&plan, &overwrite());
        assert_eq!(result.created_count, 1);
        assert!(!root.join(".git/hooks/pre-commit").exists());
        assert!(root.join(".git/config").exists());
    }

    /// A folder that turns into a symlink to `.git` after the preview: the
    /// write is refused as unsafe, and the other files still land.
    #[cfg(unix)]
    #[test]
    fn a_symlink_into_git_appearing_after_the_plan_refuses_only_that_write() {
        let (_d, root) = tmp();
        fake_git_dir(&root.join(".git"));
        fs::create_dir(root.join("sub")).unwrap();
        let entries = [entry("sub/pre-commit", "owned"), entry("ok.txt", "x")];
        let plan = plan_restore(&[&root], &entries);
        assert_eq!(rels(&plan), ["sub/pre-commit", "ok.txt"]);
        fs::remove_dir(root.join("sub")).unwrap();
        std::os::unix::fs::symlink(root.join(".git/hooks"), root.join("sub")).unwrap();
        let result = execute_restore_plan(&plan, &overwrite());
        assert_eq!(result.created_count, 1);
        assert_eq!(result.errors, ["sub/pre-commit: unsafe path"]);
        assert!(!root.join(".git/hooks/pre-commit").exists());
        assert_eq!(read(root.join("ok.txt")), "x");
    }

    /// A hard link inside the destination sharing its inode with a Git
    /// directory's file: the overwrite REPLACES the alias's directory entry,
    /// so `.git/config` keeps its bytes and the alias path ends up a
    /// regular file holding the pasted content. Same behaviour on every
    /// OS — nothing reads a link count.
    #[cfg(unix)]
    #[test]
    fn an_overwrite_of_a_hard_link_alias_of_git_metadata_writes_a_new_file() {
        let (_d, root) = tmp();
        fake_git_dir(&root.join(".git"));
        fs::write(root.join(".git/config"), "[core]\n").unwrap();
        fs::hard_link(root.join(".git/config"), root.join("config-alias.txt")).unwrap();
        let entries = [entry("config-alias.txt", "owned"), entry("ok.txt", "x")];
        let plan = plan_restore(&[&root], &entries);
        assert_eq!(rels(&plan), ["config-alias.txt", "ok.txt"]);
        assert!(plan.skipped_operations.is_empty());
        let result = execute_restore_plan(&plan, &overwrite());
        assert!(result.errors.is_empty());
        assert_eq!(result.created_count, 1);
        assert_eq!(result.overwritten_count, 1);
        assert_eq!(read(root.join(".git/config")), "[core]\n");
        assert_eq!(read(root.join("config-alias.txt")), "owned");
        assert_eq!(read(root.join("ok.txt")), "x");
    }

    /// The same alias trick against a file outside the destination's roots:
    /// the entry is replaced here, the outside name keeps its bytes.
    #[cfg(unix)]
    #[test]
    fn an_overwrite_of_a_hard_link_alias_outside_the_roots_writes_a_new_file() {
        let (_d, root) = tmp();
        let outside_dir = tempfile::tempdir().unwrap();
        let outside = outside_dir.path().join("precious.txt");
        fs::write(&outside, "keep\n").unwrap();
        fs::hard_link(&outside, root.join("alias.txt")).unwrap();
        let plan = plan_restore(&[&root], &[entry("alias.txt", "owned")]);
        assert_eq!(rels(&plan), ["alias.txt"]);
        let result = execute_restore_plan(&plan, &overwrite());
        assert!(result.errors.is_empty());
        assert_eq!(result.overwritten_count, 1);
        assert_eq!(fs::read_to_string(&outside).unwrap(), "keep\n");
        assert_eq!(read(root.join("alias.txt")), "owned");
    }

    #[test]
    fn restore_creates_skips_overwrites_and_deletes() {
        let (_d, root) = tmp();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/old.ts"), "old").unwrap();
        fs::write(root.join("src/delete.ts"), "delete").unwrap();
        let entries = [
            entry("src/new.ts", "new"),
            entry("src/old.ts", "updated"),
            deleted("src/delete.ts"),
            entry("../bad.ts", "bad"),
        ];
        let plan = plan_restore(&[&root], &entries);
        assert_eq!(plan.create_operations.len(), 2);
        assert_eq!(plan.delete_operations.len(), 1);
        assert_eq!(plan.skipped_operations.len(), 1);

        let only_creates =
            RestoreSelection { skip_existing: true, unchecked_deletes: [0].into(), ..Default::default() };
        let skipped = execute_restore_plan(&plan, &only_creates);
        assert_eq!(skipped.created_count, 1);
        assert_eq!(skipped.skipped_existing_count, 1);
        assert_eq!(skipped.deleted_count, 0);
        assert_eq!(read(root.join("src/old.ts")), "old");
        assert!(root.join("src/delete.ts").exists());

        let overwrite_plan = plan_restore(&[&root], &entries[1..2]);
        let overwritten = execute_restore_plan(&overwrite_plan, &overwrite());
        assert_eq!(overwritten.overwritten_count, 1);
        assert_eq!(read(root.join("src/old.ts")), "updated");

        let deletes = RestorePlan { create_operations: vec![], ..plan };
        let r = execute_restore_plan(&deletes, &RestoreSelection::default());
        assert_eq!(r.deleted_count, 1);
        assert!(!root.join("src/delete.ts").exists());
    }

    #[test]
    fn restore_unchecked_create_is_not_written() {
        let (_d, root) = tmp();
        let plan = plan_restore(&[&root], &[entry("a.ts", "a"), entry("b.ts", "b")]);
        let selection = RestoreSelection { unchecked_creates: [0].into(), ..Default::default() };
        let r = execute_restore_plan(&plan, &selection);
        assert_eq!(r.created_count, 1);
        assert!(!root.join("a.ts").exists());
        assert_eq!(read(root.join("b.ts")), "b");
    }

    #[test]
    fn restore_large_batch_with_one_existing_file() {
        let (_d, root) = tmp();
        let entries: Vec<_> = (0..50).map(|i| entry(&format!("src/file-{i}.ts"), &format!("content-{i}"))).collect();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/file-0.ts"), "stale").unwrap();
        let plan = plan_restore(&[&root], &entries);
        assert_eq!(plan.create_operations.len(), 50);
        let r = execute_restore_plan(&plan, &overwrite());
        assert_eq!(r.created_count, 49);
        assert_eq!(r.overwritten_count, 1);
        assert_eq!(r.skipped_existing_count, 0);
        assert!(r.errors.is_empty());
        for i in 0..50 {
            assert_eq!(read(root.join(format!("src/file-{i}.ts"))), format!("content-{i}"));
        }
    }

    #[test]
    fn restore_never_writes_over_what_an_earlier_row_created() {
        let (_d, root) = tmp();
        let plan = plan_restore(&[&root], &[entry("src/dup.ts", "first"), entry("src/dup.ts", "second")]);
        assert_eq!(plan.create_operations.len(), 2);
        let r = execute_restore_plan(&plan, &overwrite());
        assert_eq!((r.created_count, r.overwritten_count), (1, 0));
        assert_eq!(r.errors, [format!("src/dup.ts: {CHANGED_SINCE_PREVIEW}")]);
        assert_eq!(read(root.join("src/dup.ts")), "first");
    }

    #[test]
    fn restore_has_path_dependencies_boundaries() {
        assert!(!has_path_dependencies(&["/r/a.ts", "/r/b.ts"]));
        assert!(has_path_dependencies(&["/r/a.ts", "/r/a.ts"]));
        assert!(has_path_dependencies(&["/r/src", "/r/src/a.ts"]));
        assert!(!has_path_dependencies(&["/r/src", "/r/srcfoo"]));
        assert!(has_path_dependencies(&["/r/a/b/c.ts", "/r/a"]));
    }

    #[test]
    fn restore_sibling_root_labels_and_ambiguous_legacy_paths() {
        let (_d, parent) = tmp();
        let primary = parent.join("app");
        let sibling = parent.join("shared-lib");
        fs::create_dir_all(primary.join("src")).unwrap();
        fs::create_dir_all(sibling.join("src")).unwrap();
        fs::write(primary.join("src/same.ts"), "primary").unwrap();
        fs::write(sibling.join("src/same.ts"), "sibling").unwrap();
        let plan = plan_restore(
            &[&primary, &sibling],
            &[entry("shared-lib/src/new.ts", "new"), entry("src/same.ts", "ambiguous")],
        );
        assert_eq!(plan.create_operations.len(), 1);
        assert_eq!(plan.create_operations[0].absolute_path, sibling.join("src").join("new.ts"));
        assert_eq!(plan.skipped_operations.len(), 1);
        assert_eq!(plan.skipped_operations[0].reason, SkipReason::AmbiguousPath);
    }

    #[test]
    fn restore_placeholder_bodies_are_skipped() {
        let (_d, root) = tmp();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/big.log"), "the real 1.2 MB file").unwrap();
        let plan = plan_restore(
            &[&root],
            &[
                entry("src/big.log", "// File skipped: size exceeds limit (1234567 bytes)"),
                entry("src/unreadable.ts", "// Unable to read file content"),
                entry("src/failed.ts", "// Error reading file content"),
                // Trailing noise must not disarm the first-line guard.
                entry("src/real.ts", "// File skipped: size exceeds limit (1 bytes)\nbut there is real content too"),
            ],
        );
        assert!(plan.create_operations.is_empty());
        assert_eq!(plan.skipped_operations.len(), 4);
        assert!(plan.skipped_operations.iter().all(|o| o.reason == SkipReason::PlaceholderBody));
        execute_restore_plan(&plan, &overwrite());
        assert_eq!(read(root.join("src/big.log")), "the real 1.2 MB file");
    }

    #[test]
    fn restore_footer_does_not_turn_placeholder_into_content() {
        let (_d, root) = tmp();
        fs::create_dir_all(root.join("src")).unwrap();
        let original = "x".repeat(1100);
        fs::write(root.join("src/large.txt"), &original).unwrap();
        let post_text = "</files>";
        let payload = build_payload(&BuildPayloadOptions {
            header_format: HEADER.into(),
            post_text: post_text.into(),
            add_extra_line_between_files: true,
            files: vec![PayloadFile {
                path: "src/large.txt".into(),
                skipped_reason: Some("size exceeds limit (1100 bytes)".into()),
                ..Default::default()
            }],
            ..Default::default()
        });
        assert!(payload.contains("// File skipped: size exceeds limit (1100 bytes)"));
        assert!(payload.trim_end().ends_with(post_text));

        for (name, text) in [
            ("as built", payload.clone()),
            ("trailing newline", format!("{payload}\n")),
            ("CRLF", payload.replace('\n', "\r\n")),
        ] {
            let parsed = parse_clipboard(&text, HEADER);
            assert_eq!(parsed.len(), 1, "{name}");
            assert!(!parsed[0].content.contains(post_text), "{name}");
        }

        // A legacy payload without an end marker glues the footer on; the
        // guard must still hold.
        let legacy: Vec<&str> = payload.split('\n').filter(|l| *l != "// clipcode-end").collect();
        let legacy_entries = parse_clipboard(&legacy.join("\n"), HEADER);
        assert!(legacy_entries[0].content.contains(post_text));
        let legacy_plan = plan_restore(&[&root], &legacy_entries);
        assert!(legacy_plan.create_operations.is_empty());
        assert_eq!(legacy_plan.skipped_operations[0].reason, SkipReason::PlaceholderBody);

        let plan = plan_restore(&[&root], &parse_clipboard(&payload, HEADER));
        assert!(plan.create_operations.is_empty());
        assert_eq!(plan.skipped_operations[0].reason, SkipReason::PlaceholderBody);
        execute_restore_plan(&plan, &overwrite());
        assert_eq!(read(root.join("src/large.txt")), original);
    }

    #[test]
    fn restore_footer_is_not_appended_to_the_last_file() {
        let (_d, root) = tmp();
        let payload = build_payload(&BuildPayloadOptions {
            header_format: HEADER.into(),
            pre_text: "HEADER NOTE".into(),
            post_text: "Please review the code above.".into(),
            add_extra_line_between_files: true,
            files: ["A", "B"]
                .map(|n| PayloadFile {
                    path: format!("src/{n}.ts"),
                    content: Some(format!("class {n}")),
                    ..Default::default()
                })
                .into(),
            ..Default::default()
        });
        let entries = parse_clipboard(&payload, HEADER);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].content, "class B");
        let plan = plan_restore(&[&root], &entries);
        execute_restore_plan(&plan, &overwrite());
        assert_eq!(read(root.join("src/B.ts")), "class B");
    }

    #[test]
    fn restore_never_overwrites_non_utf8_target() {
        let (_d, root) = tmp();
        let big5 = [0xa4, 0xe9, 0xa5, 0xbb, 0x0a];
        fs::write(root.join("legacy.txt"), big5).unwrap();
        fs::write(root.join("plain.txt"), "ascii\n").unwrap();
        let plan = plan_restore(&[&root], &[entry("legacy.txt", "replacement"), entry("plain.txt", "replacement")]);
        assert_eq!(rels(&plan), ["plain.txt"]);
        assert_eq!(plan.skipped_operations[0].reason, SkipReason::NonUtf8Target);
        execute_restore_plan(&plan, &overwrite());
        assert_eq!(fs::read(root.join("legacy.txt")).unwrap(), big5);
        assert_eq!(read(root.join("plain.txt")), "replacement");
    }

    #[cfg(unix)]
    #[test]
    fn restore_unverifiable_target_is_not_overwritten() {
        use std::os::unix::fs::PermissionsExt;
        let (_d, root) = tmp();
        let target = root.join("unreadable.bin");
        fs::write(&target, [0xff, 0xfe, 0x41, 0x00]).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o200)).unwrap();
        // Root can read anything; the check is meaningless there.
        if fs::read(&target).is_ok() {
            return;
        }
        let plan = plan_restore(&[&root], &[entry("unreadable.bin", "x")]);
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(plan.create_operations.is_empty());
        assert_eq!(plan.skipped_operations[0].reason, SkipReason::NonUtf8Target);
    }

    #[test]
    fn restore_encoding_is_rechecked_at_write_time() {
        let (_d, root) = tmp();
        let target = root.join("race.txt");
        fs::write(&target, "original").unwrap();
        let plan = plan_restore(&[&root], &[entry("race.txt", "replacement")]);
        assert_eq!(plan.create_operations.len(), 1);
        let big5 = [0xa4, 0xe9, 0xa5, 0xbb];
        fs::write(&target, big5).unwrap();
        execute_restore_plan(&plan, &overwrite());
        assert_eq!(fs::read(&target).unwrap(), big5);
    }

    #[cfg(unix)]
    #[test]
    fn restore_containment_is_rechecked_at_write_time() {
        let (_d, parent) = tmp();
        let root = parent.join("root");
        let outside = parent.join("outside");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let plan = plan_restore(&[&root], &[entry("sub/x.txt", "x")]);
        assert_eq!(plan.create_operations.len(), 1);
        std::os::unix::fs::symlink(&outside, root.join("sub")).unwrap();
        let r = execute_restore_plan(&plan, &overwrite());
        assert_eq!(r.errors, ["sub/x.txt: unsafe path"]);
        assert!(!outside.join("x.txt").exists());
    }

    // ---- restoreBase ----

    struct Probe {
        dirs: HashSet<String>,
        children: Vec<String>,
    }

    impl DirProbe for Probe {
        fn is_dir(&self, p: &str) -> bool {
            self.dirs.contains(p.trim_end_matches('/'))
        }
        fn child_dirs(&self, _: &str) -> Vec<String> {
            self.children.clone()
        }
    }

    fn probe(dirs: &[&str], children: &[&str]) -> Probe {
        Probe {
            dirs: dirs.iter().map(|s| s.to_string()).collect(),
            children: children.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn suggest(root: &str, paths: &[&str], p: &Probe, source_root: Option<&str>) -> Option<RestoreBaseSuggestion> {
        let paths: Vec<String> = paths.iter().map(|s| s.to_string()).collect();
        suggest_restore_base(root, &paths, p, source_root)
    }

    fn add(prefix: &str) -> RestoreBase {
        RestoreBase::Add { prefix: prefix.into() }
    }

    fn strip(segment: &str) -> RestoreBase {
        RestoreBase::Strip { segment: segment.into() }
    }

    const REPO: &str = "sample-web-shop";

    #[test]
    fn restore_base_apply_adds_and_strips() {
        assert_eq!(apply_restore_base(&add("repo"), "src/a.ts"), "repo/src/a.ts");
        assert_eq!(apply_restore_base(&strip("repo"), "repo/src/a.ts"), "src/a.ts");
        assert_eq!(apply_restore_base(&strip("repo"), "src/a.ts"), "src/a.ts");
    }

    #[test]
    fn restore_base_suggests_adding_missing_wrapper() {
        let p = probe(&["/work/sample-web-shop", "/work/sample-web-shop/src", "/work/sample-web-shop/lib"], &[REPO]);
        let s = suggest("/work", &["src/a.ts", "src/b.ts", "lib/c.ts"], &p, None).unwrap();
        assert_eq!(s.base, add(REPO));
        assert_eq!(s.matched, 3);
    }

    #[test]
    fn restore_base_suggests_stripping_redundant_wrapper() {
        let p = probe(&["/work/sample-web-shop/src", "/work/sample-web-shop/lib"], &["src", "lib"]);
        let s = suggest("/work/sample-web-shop", &["sample-web-shop/src/a.ts", "sample-web-shop/lib/c.ts"], &p, None)
            .unwrap();
        assert_eq!(s.base, strip(REPO));
    }

    #[test]
    fn restore_base_no_suggestion_cases() {
        let aligned = probe(&["/work/src", "/work/lib"], &["src", "lib"]);
        assert!(suggest("/work", &["src/a.ts", "lib/c.ts"], &aligned, None).is_none());
        assert!(suggest("/work", &["src/a.ts", "lib/c.ts"], &probe(&[], &[]), None).is_none());
        let repo = probe(&["/work/sample-web-shop"], &[REPO]);
        assert!(suggest("/work", &["a.ts", "README.md"], &repo, None).is_none());
        // Ambiguous add: two child dirs match equally well.
        let two =
            probe(&["/work/repo-a", "/work/repo-a/src", "/work/repo-b", "/work/repo-b/src"], &["repo-a", "repo-b"]);
        assert!(suggest("/work", &["src/a.ts", "src/b.ts"], &two, None).is_none());
        // A top folder not named like the workspace is never stripped.
        assert!(suggest("/work", &["examples/src/a.ts", "examples/lib/b.ts"], &aligned, None).is_none());
        let one = probe(&["/work/sample-web-shop", "/work/sample-web-shop/src"], &[REPO]);
        assert!(suggest("/work", &["src/a.ts"], &one, None).is_none());
        // Majority required.
        assert!(suggest("/work", &["src/a.ts", "lib/b.ts", "app/c.ts", "web/d.ts"], &one, None).is_none());
    }

    #[test]
    fn restore_base_metadata_cases() {
        let p = probe(&["/work/sample-web-shop"], &[REPO, "other"]);
        assert_eq!(suggest("/work", &["src/a.ts", "lib/b.ts"], &p, Some(REPO)).unwrap().base, add(REPO));
        let p = probe(&["/work/sample-web-shop"], &[REPO]);
        assert_eq!(suggest("/work", &["src/a.ts"], &p, Some(REPO)).unwrap().base, add(REPO));
        assert_eq!(suggest("/work", &["README.md"], &p, Some(REPO)).unwrap().base, add(REPO));
        let s = suggest(
            "/work/sample-web-shop",
            &["sample-web-shop/src/a.ts", "sample-web-shop/lib/b.ts"],
            &probe(&[], &[]),
            Some("work"),
        );
        assert_eq!(s.unwrap().base, strip(REPO));
        let same = probe(&["/work/sample-web-shop/src"], &["src"]);
        assert!(suggest("/work/sample-web-shop", &["src/a.ts", "lib/b.ts"], &same, Some(REPO)).is_none());
        let bar = probe(&["/work/bar/src"], &["src"]);
        assert!(suggest("/work/bar", &["src/a.ts", "lib/b.ts"], &bar, Some("foo")).is_none());
        // Flat-layout repo: already-anchored paths are left alone.
        let flat = probe(&["/t/mypkg-2/mypkg", "/t/mypkg-2/mypkg/sub", "/t/mypkg-2/tests"], &["mypkg", "tests"]);
        assert!(
            suggest("/t/mypkg-2", &["mypkg/sub/core.py", "tests/test_core.py", "setup.py"], &flat, Some("mypkg"))
                .is_none()
        );
    }

    fn folder_match(root: &str, paths: &[&str], p: &Probe, repos: &[&str]) -> Option<RestoreBase> {
        let paths: Vec<String> = paths.iter().map(|s| s.to_string()).collect();
        let repos: Vec<String> = repos.iter().map(|s| s.to_string()).collect();
        suggest_folder_match(root, &paths, p, &repos).map(|s| s.base)
    }

    fn replace(from: &str, to: &str) -> RestoreBase {
        RestoreBase::Replace { from: from.into(), to: to.into() }
    }

    #[test]
    fn folder_match_swaps_the_shared_folders_for_the_namesake_here() {
        let paths = ["aaa/ccc/repo-1/src/a.rs", "aaa/ccc/repo-1/README.md"];
        let none = probe(&[], &[]);
        assert_eq!(
            folder_match("/w", &paths, &none, &["bbb/ddd/repo-1"]),
            Some(replace("aaa/ccc/repo-1", "bbb/ddd/repo-1"))
        );
        // The destination itself is the namesake: drop the leading folders.
        assert_eq!(folder_match("/x/repo-1", &paths, &none, &[]), Some(replace("aaa/ccc/repo-1", "")));
        // The deepest shared folder wins over a shallower one.
        assert_eq!(
            folder_match("/w", &paths, &none, &["zzz/aaa", "bbb/repo-1"]),
            Some(replace("aaa/ccc/repo-1", "bbb/repo-1"))
        );
        // Found by the scan, not only among repositories.
        struct Tree;
        impl DirProbe for Tree {
            fn is_dir(&self, _: &str) -> bool {
                false
            }
            fn child_dirs(&self, p: &str) -> Vec<String> {
                match p {
                    "/w" => vec!["bbb".into(), ".git".into(), "node_modules".into()],
                    "/w/bbb" | "/w/.git" | "/w/node_modules" => vec!["repo-1".into()],
                    _ => Vec::new(),
                }
            }
        }
        let owned: Vec<String> = paths.iter().map(|s| s.to_string()).collect();
        let scanned = suggest_folder_match("/w", &owned, &Tree, &[]).map(|s| s.base);
        assert_eq!(scanned, Some(replace("aaa/ccc/repo-1", "bbb/repo-1")));
        assert_eq!(
            apply_restore_base(&replace("aaa/ccc/repo-1", "bbb/repo-1"), "aaa/ccc/repo-1/src/a.rs"),
            "bbb/repo-1/src/a.rs"
        );
        assert_eq!(apply_restore_base(&replace("aaa/ccc/repo-1", ""), "aaa/ccc/repo-1/src/a.rs"), "src/a.rs");
        assert_eq!(apply_restore_base(&replace("aaa", "b"), "aaa2/x"), "aaa2/x");
    }

    #[test]
    fn folder_match_does_not_guess() {
        let paths = ["aaa/ccc/repo-1/src/a.rs", "aaa/ccc/repo-1/README.md"];
        let none = probe(&[], &[]);
        assert_eq!(folder_match("/w", &paths, &none, &["b/repo-1", "c/repo-1"]), None, "two namesakes");
        assert_eq!(folder_match("/w", &paths, &probe(&["/w/aaa"], &[]), &["b/repo-1"]), None, "already lands");
        // A new folder under this project's own tree is not someone else's `tests/`.
        let own = probe(&["/w/src"], &[]);
        assert_eq!(
            folder_match("/w", &["src/new/tests/a.rs", "src/new/tests/b.rs"], &own, &["tests"]),
            None,
            "own tree"
        );
        assert_eq!(folder_match("/w", &["aaa/x.rs", "README.md"], &none, &["b/aaa"]), None, "no shared folder");
        assert_eq!(folder_match("/w", &paths, &none, &["b/other"]), None, "no namesake");
        assert_eq!(folder_match("/w", &paths, &none, &["aaa/ccc/repo-1"]), None, "same place");
    }

    #[test]
    fn restore_moved_entry_creates_new_path_and_leaves_old_path_untouched() {
        let (_d, root) = tmp();
        fs::write(root.join("old-name.txt"), "old content\n").unwrap();
        let payload = "// file: [MOVED] new-name.txt\nnew content\n";
        let entries = parse_clipboard(payload, HEADER);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "new-name.txt");

        let plan = plan_restore(&[&root], &entries);
        assert_eq!(plan.create_operations.len(), 1);
        assert_eq!(plan.create_operations[0].relative_path, "new-name.txt");
        assert!(plan.delete_operations.is_empty());

        execute_restore_plan(&plan, &overwrite());
        assert_eq!(read(root.join("new-name.txt")), "new content");
        assert_eq!(read(root.join("old-name.txt")), "old content\n");
    }

    #[test]
    fn relative_entry_paths() {
        assert!(is_relative("src/a.rs"));
        assert!(!is_relative(""));
        assert!(!is_relative("/abs"));
        assert!(!is_relative("C:/x"));
        assert!(!is_relative("\\\\server\\x"));
    }

    #[test]
    fn plan_restore_refuses_git_path_segments() {
        let (_d, root) = tmp();
        let entries = vec![
            entry(".git/config", "hacked"),
            entry("sub/.git/hooks/pre-commit", "hacked"),
            entry(".GIT/config", "hacked"),
            entry(".gitignore", "valid"),
            entry(".github/workflow.yml", "valid"),
            entry("foo.git/file", "valid"),
        ];

        let plan = plan_restore(&[&root], &entries);

        assert_eq!(plan.skipped_operations.len(), 3);
        assert_eq!(plan.skipped_operations[0].raw_path, ".git/config");
        assert_eq!(plan.skipped_operations[0].reason, SkipReason::UnresolvedPath);
        assert_eq!(plan.skipped_operations[1].raw_path, "sub/.git/hooks/pre-commit");
        assert_eq!(plan.skipped_operations[1].reason, SkipReason::UnresolvedPath);
        assert_eq!(plan.skipped_operations[2].raw_path, ".GIT/config");
        assert_eq!(plan.skipped_operations[2].reason, SkipReason::UnresolvedPath);

        assert_eq!(plan.create_operations.len(), 3);
        assert_eq!(plan.create_operations[0].relative_path, ".gitignore");
        assert_eq!(plan.create_operations[1].relative_path, ".github/workflow.yml");
        assert_eq!(plan.create_operations[2].relative_path, "foo.git/file");
        assert!(plan.skipped_operations.iter().all(|op| op.detail == Some(SkipDetail::ProtectedGitMetadata)));
    }

    #[test]
    fn planned_skips_and_kept_existing_files_are_counted_once() {
        let (_d, root) = tmp();
        fs::write(root.join("existing.txt"), "keep").unwrap();
        let plan = plan_restore(
            &[&root],
            &[
                entry(".git/hooks/pre-commit", "unsafe"),
                entry("new.txt", "new"),
                entry("existing.txt", "replace"),
                entry("unchecked.txt", "unchecked"),
            ],
        );
        let unchecked = plan.create_operations.iter().position(|op| op.relative_path == "unchecked.txt").unwrap();
        let result = execute_restore_plan(
            &plan,
            &RestoreSelection {
                skip_existing: true,
                unchecked_creates: [unchecked].into_iter().collect(),
                ..Default::default()
            },
        );
        assert_eq!(result.planned_skipped_count, 1);
        assert_eq!(result.skipped_existing_count, 1);
        assert_eq!(result.total_skipped(), 2);
        assert_eq!(result.created_count, 1);
        assert!(result.errors.is_empty());
        assert!(!root.join(".git/hooks/pre-commit").exists());
        assert!(!root.join("unchecked.txt").exists());
        assert_eq!(read(root.join("existing.txt")), "keep");
        let only_skips = plan_restore(&[&root], &[entry(".git/config", "unsafe")]);
        let result = execute_restore_plan(&only_skips, &RestoreSelection::default());
        assert_eq!(result.total_skipped(), 1);
        assert_eq!(result.created_count + result.overwritten_count + result.deleted_count, 0);
    }

    #[cfg(unix)]
    #[test]
    fn protected_skip_detail_survives_symlinks_and_metadata_destinations() {
        let (_d, root) = tmp();
        fake_git_dir(&root.join(".git"));
        fs::write(root.join(".git/config"), "safe").unwrap();
        std::os::unix::fs::symlink(".git", root.join("metadata")).unwrap();
        for (base, path) in [(&root, "metadata/config"), (&root.join(".git"), "config")] {
            let plan = plan_restore(&[base], &[entry(path, "unsafe")]);
            assert_eq!(plan.skipped_operations.len(), 1);
            assert_eq!(plan.skipped_operations[0].reason, SkipReason::UnresolvedPath);
            assert_eq!(plan.skipped_operations[0].detail, Some(SkipDetail::ProtectedGitMetadata));
        }
        assert_eq!(read(root.join(".git/config")), "safe");
    }

    #[test]
    fn plan_restore_refuses_git_path_segments_on_delete() {
        let (_d, root) = tmp();
        let mut del_entry = entry(".git/config", "");
        del_entry.change_types = BTreeSet::from([ChangeType::Deleted]);
        let mut del_sub = entry("sub/.git/hooks", "");
        del_sub.change_types = BTreeSet::from([ChangeType::Deleted]);
        let mut del_caps = entry(".GIT/config", "");
        del_caps.change_types = BTreeSet::from([ChangeType::Deleted]);

        let plan = plan_restore(&[&root], &[del_entry, del_sub, del_caps]);
        assert_eq!(plan.delete_operations.len(), 0);
        assert_eq!(plan.skipped_operations.len(), 3);
        for op in &plan.skipped_operations {
            assert_eq!(op.reason, SkipReason::UnresolvedPath);
        }
    }

    #[test]
    fn execute_restore_plan_guards_against_git_path_segments() {
        let (_d, root) = tmp();
        let op = CreateOperation {
            relative_path: ".git/config".to_string(),
            absolute_path: root.join(".git/config"),
            content: "evil".to_string(),
            existed: false,
            root_path: root.clone(),
            non_text: None,
        };
        let plan = RestorePlan {
            roots: vec![root.clone()],
            create_operations: vec![op],
            delete_operations: vec![DeleteOperation {
                relative_path: ".git/config".to_string(),
                absolute_path: root.join(".git/config"),
            }],
            skipped_operations: vec![],
        };
        let result = execute_restore_plan(&plan, &overwrite());
        assert_eq!(result.created_count, 0);
        assert_eq!(result.deleted_count, 0);
        assert_eq!(result.errors.len(), 2);
        assert!(result.errors[0].contains(".git/config: unsafe path"));
        assert!(result.errors[1].contains(".git/config: unsafe path"));
    }

    // ---- non-text files (docs/clipcode/non-text-files.md) ----

    const PNG: &[u8] =
        &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D', b'R'];
    const BIG5: &[u8] = &[0xa4, 0xe9, 0xa5, 0xbb, 0x0a, 0xb4, 0xfa, 0xb8, 0xd5, 0x0a];

    fn non_text_payload(header: &str, files: &[(&str, &[u8])], text: &[(&str, &str)]) -> String {
        let mut list: Vec<PayloadFile> = files
            .iter()
            .map(|(p, b)| PayloadFile { path: (*p).into(), non_text: Some(b.to_vec()), ..Default::default() })
            .collect();
        list.extend(text.iter().map(|(p, c)| PayloadFile {
            path: (*p).into(),
            content: Some((*c).into()),
            ..Default::default()
        }));
        build_payload(&BuildPayloadOptions {
            header_format: header.into(),
            add_extra_line_between_files: true,
            files: list,
            ..Default::default()
        })
    }

    #[test]
    fn non_text_files_round_trip_byte_for_byte() {
        let big: Vec<u8> = (0..5000u32).map(|i| (i * 31 % 256) as u8).collect();
        let files: [(&str, &[u8]); 4] =
            [("img/logo.png", PNG), ("legacy/big5.txt", BIG5), ("nul.bin", &[0x00]), ("big.bin", &big)];
        let payload = non_text_payload(HEADER, &files, &[("src/a.ts", "a")]);
        for (name, text) in [("LF", payload.clone()), ("CRLF", payload.replace('\n', "\r\n"))] {
            let (_d, root) = tmp();
            let plan = plan_restore(&[&root], &parse_clipboard(&text, HEADER));
            assert!(plan.skipped_operations.is_empty(), "{name}: {:?}", plan.skipped_operations);
            for op in &plan.create_operations[..4] {
                assert!(op.content.is_empty(), "{name}: the Base64 never reaches content");
            }
            let r = execute_restore_plan(&plan, &RestoreSelection::default());
            assert_eq!(r.created_count, 5, "{name}");
            for (path, bytes) in files {
                assert_eq!(fs::read(root.join(path)).unwrap(), bytes, "{name}: {path}");
            }
            assert_eq!(read(root.join("src/a.ts")), "a");
        }
    }

    #[test]
    fn an_empty_file_stays_a_text_entry() {
        let payload = build_payload(&BuildPayloadOptions {
            header_format: HEADER.into(),
            files: vec![PayloadFile { path: "empty.txt".into(), content: Some(String::new()), ..Default::default() }],
            ..Default::default()
        });
        assert!(!payload.contains("non-text"));
        assert_eq!(nontext::parse_body(&parse_clipboard(&payload, HEADER)[0].content), None);
    }

    #[test]
    fn header_shaped_base64_lines_round_trip_through_escaping() {
        let (_d, root) = tmp();
        // `A$FILE_PATH` matches any line starting with `A`; a zero byte at the
        // start of every 57-byte chunk makes each Base64 line start with `A`.
        let header = "A$FILE_PATH";
        let bytes: Vec<u8> = (0..300usize).map(|i| if i % 57 == 0 { 0 } else { (i % 251) as u8 + 1 }).collect();
        let payload = non_text_payload(header, &[("img/a.bin", &bytes)], &[]);
        assert!(payload.contains("\n//clipcode-esc: A"), "{payload}");
        let entries = parse_clipboard(&payload, header);
        assert_eq!(entries.len(), 1);
        let plan = plan_restore(&[&root], &entries);
        execute_restore_plan(&plan, &RestoreSelection::default());
        assert_eq!(fs::read(root.join("img/a.bin")).unwrap(), bytes);
    }

    #[test]
    fn text_that_starts_like_a_non_text_placeholder_round_trips_as_text() {
        let (_d, root) = tmp();
        let fake = "// File skipped: non-text file, 3 bytes, sha256 039058c6f2c0cb492c533b0a4d14ef77cc0f78abccced5287d84a1a2011cfb81; base64 follows\nAQID\n";
        assert!(nontext::parse_body(fake).is_some());
        let payload = build_payload(&BuildPayloadOptions {
            header_format: HEADER.into(),
            files: vec![PayloadFile { path: "fake.txt".into(), content: Some(fake.into()), ..Default::default() }],
            ..Default::default()
        });
        assert!(
            payload.contains("\n//clipcode-esc: //clipcode-esc: // File skipped: non-text file, 3 bytes"),
            "{payload}"
        );
        let entries = parse_clipboard(&payload, HEADER);
        assert!(entries[0].escaped_placeholder);
        let plan = plan_restore(&[&root], &entries);
        assert!(plan.skipped_operations.is_empty(), "{:?}", plan.skipped_operations);
        execute_restore_plan(&plan, &RestoreSelection::default());
        assert_eq!(fs::read_to_string(root.join("fake.txt")).unwrap().trim_end(), fake.trim_end());
        // A real non-text entry is not marked escaped.
        let real = non_text_payload(HEADER, &[("a.png", PNG)], &[]);
        assert!(!parse_clipboard(&real, HEADER)[0].escaped_placeholder);
    }

    /// `// $FILE_PATH` matches the placeholder line itself, so a real non-text entry is header-escaped too; that
    /// escape must not be read as the placeholder-specific one of a text file.
    #[test]
    fn non_text_round_trips_under_a_header_format_that_matches_the_placeholder() {
        const LOOSE: &str = "// $FILE_PATH";
        let (_d, root) = tmp();
        let raw: &[u8] = &[0, 255, 1];
        let fake = "// File skipped: non-text file, 3 bytes, sha256 039058c6f2c0cb492c533b0a4d14ef77cc0f78abccced5287d84a1a2011cfb81; base64 follows\nnot base64, just text!\n";
        let payload = non_text_payload(LOOSE, &[("a.bin", raw)], &[("fake.txt", fake)]);
        assert!(
            payload.contains("\n//clipcode-esc: //clipcode-esc: // File skipped: non-text file, 3 bytes"),
            "{payload}"
        );
        let entries = parse_clipboard(&payload, LOOSE);
        assert!(!entries[0].escaped_placeholder);
        assert!(entries[1].escaped_placeholder);
        let plan = plan_restore(&[&root], &entries);
        assert!(plan.skipped_operations.is_empty(), "{:?}", plan.skipped_operations);
        execute_restore_plan(&plan, &RestoreSelection::default());
        assert_eq!(fs::read(root.join("a.bin")).unwrap(), raw);
        assert_eq!(fs::read_to_string(root.join("fake.txt")).unwrap().trim_end(), fake.trim_end());
    }

    /// A write error is user text, never the raw OS message, and keeps the path.
    #[cfg(unix)]
    #[test]
    fn a_permission_error_is_user_text_not_the_os_message() {
        use std::os::unix::fs::PermissionsExt;
        let (_d, root) = tmp();
        fs::create_dir_all(root.join("ro")).unwrap();
        fs::set_permissions(root.join("ro"), fs::Permissions::from_mode(0o555)).unwrap();
        // A superuser writes anyway: nothing to observe.
        if fs::write(root.join("ro/probe"), "x").is_ok() {
            return;
        }
        let payload = non_text_payload(HEADER, &[("ro/new.png", PNG)], &[("ro/new.txt", "t")]);
        let plan = plan_restore(&[&root], &parse_clipboard(&payload, HEADER));
        let result = execute_restore_plan(&plan, &RestoreSelection::default());
        fs::set_permissions(root.join("ro"), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(result.errors, ["ro/new.png: Folder is not writable", "ro/new.txt: Folder is not writable"]);
    }

    #[test]
    fn io_errors_map_to_user_text() {
        use std::io::{Error, ErrorKind};
        let text = |k| io_error_text(&Error::from(k));
        assert_eq!(text(ErrorKind::PermissionDenied), "Folder is not writable");
        assert_eq!(text(ErrorKind::NotFound), "File or folder not found");
        assert_eq!(text(ErrorKind::StorageFull), "The disk is full");
        assert_eq!(text(ErrorKind::ReadOnlyFilesystem), "The file system is read-only");
        // An unknown error never leaks the OS wording.
        // EACCES on Unix, ERROR_ACCESS_DENIED on Windows.
        let denied = if cfg!(windows) { 5 } else { 13 };
        assert_eq!(io_error_text(&Error::from_raw_os_error(denied)), "Folder is not writable");
        assert_eq!(io_error_text(&Error::other("boom (os error 99)")), "Could not apply the change");
    }

    #[test]
    fn corrupted_non_text_entries_skip_only_that_file() {
        let (_d, root) = tmp();
        let payload = non_text_payload(HEADER, &[("ok.png", PNG)], &[("src/a.ts", "a")]);
        let good = parse_clipboard(&payload, HEADER);
        let body = &good[0].content;
        let truncated = body[..body.len() - 4].to_string();
        let first = body.split('\n').next().unwrap();
        let wrong_sha = body.replacen(&first[first.len() - 70..first.len() - 16], &"0".repeat(54), 1);
        assert_ne!(&wrong_sha, body);
        let entries = [
            entry("trunc.png", &truncated),
            entry("sha.png", &wrong_sha),
            good[0].clone(),
            good[1].clone(),
            entry("short.png", &format!("{first}\nAAAA")),
        ];
        let plan = plan_restore(&[&root], &entries);
        assert_eq!(rels(&plan), ["ok.png", "src/a.ts"]);
        let skipped: Vec<_> = plan.skipped_operations.iter().map(|s| (s.raw_path.as_str(), s.reason)).collect();
        assert_eq!(
            skipped,
            [
                ("trunc.png", SkipReason::CorruptNonText),
                ("sha.png", SkipReason::CorruptNonText),
                ("short.png", SkipReason::CorruptNonText),
            ]
        );
        assert_eq!(SkipReason::CorruptNonText.as_str(), "CORRUPT_NON_TEXT");
        let r = execute_restore_plan(&plan, &RestoreSelection::default());
        assert_eq!((r.created_count, r.planned_skipped_count), (2, 3));
        assert!(!root.join("trunc.png").exists() && !root.join("sha.png").exists());
        assert_eq!(fs::read(root.join("ok.png")).unwrap(), PNG);
    }

    /// The previous release only had the generic first-line guard: it skips
    /// the entry and never writes Base64 into the target.
    #[test]
    fn a_reader_without_non_text_support_skips_the_entry() {
        let payload = non_text_payload(HEADER, &[("img/logo.png", PNG)], &[]);
        let entries = parse_clipboard(&payload, HEADER);
        assert!(is_placeholder_body(&entries[0].content));
        let crlf = parse_clipboard(&payload.replace('\n', "\r\n"), HEADER);
        assert!(is_placeholder_body(&crlf[0].content));
    }

    #[test]
    fn existing_targets_identical_unchanged_different_follows_overwrite() {
        let payload = non_text_payload(HEADER, &[("same.png", PNG), ("diff.png", PNG), ("big5.txt", BIG5)], &[]);
        let entries = parse_clipboard(&payload, HEADER);
        let setup = || {
            let (d, root) = tmp();
            fs::write(root.join("same.png"), PNG).unwrap();
            fs::write(root.join("diff.png"), b"old").unwrap();
            // A non-UTF-8 target: the encoding guard does not apply to raw bytes.
            fs::write(root.join("big5.txt"), [0xa4, 0xe9]).unwrap();
            (d, root)
        };

        let (_d, root) = setup();
        let plan = plan_restore(&[&root], &entries);
        assert!(plan.skipped_operations.is_empty());
        let identical: Vec<_> = plan.create_operations.iter().map(|o| (o.existed, o.is_identical())).collect();
        assert_eq!(identical, [(true, true), (true, false), (true, false)]);
        assert_eq!(plan.create_operations[0].non_text_size(), Some(PNG.len() as u64));
        assert_eq!(plan.existing_targets(), 2);
        let kept = execute_restore_plan(&plan, &RestoreSelection::default());
        assert_eq!((kept.unchanged_count, kept.skipped_existing_count, kept.overwritten_count), (1, 2, 0));
        assert_eq!(fs::read(root.join("diff.png")).unwrap(), b"old");

        let (_d, root) = setup();
        let mtime = fs::metadata(root.join("same.png")).unwrap().modified().unwrap();
        let plan = plan_restore(&[&root], &entries);
        let r = execute_restore_plan(&plan, &overwrite());
        assert_eq!((r.unchanged_count, r.overwritten_count), (1, 2));
        assert_eq!(fs::read(root.join("diff.png")).unwrap(), PNG);
        assert_eq!(fs::read(root.join("big5.txt")).unwrap(), BIG5);
        assert_eq!(fs::metadata(root.join("same.png")).unwrap().modified().unwrap(), mtime);
    }

    #[test]
    fn non_text_operation_serializes_bytes_as_base64() {
        let (_d, root) = tmp();
        let plan = plan_restore(&[&root], &parse_clipboard(&non_text_payload(HEADER, &[("a.bin", PNG)], &[]), HEADER));
        let json = serde_json::to_value(&plan).unwrap();
        assert_eq!(json["createOperations"][0]["nonText"]["bytes"], nontext::encode(PNG));
        let back: RestorePlan = serde_json::from_value(json).unwrap();
        assert_eq!(back, plan);
        // A text-only plan keeps today's wire shape.
        let text = plan_restore(&[&root], &[entry("a.ts", "a")]);
        assert!(serde_json::to_value(&text).unwrap()["createOperations"][0].get("nonText").is_none());
    }

    #[test]
    fn existing_targets_counts_creates_onto_existing_files() {
        let create = |path: &str, existed: bool| CreateOperation {
            relative_path: path.into(),
            absolute_path: PathBuf::from(path),
            content: String::new(),
            existed,
            root_path: PathBuf::new(),
            non_text: None,
        };
        let plan = RestorePlan {
            roots: Vec::new(),
            create_operations: vec![create("a.txt", true), create("b.txt", false), create("c.txt", true)],
            delete_operations: Vec::new(),
            skipped_operations: Vec::new(),
        };
        assert_eq!(plan.existing_targets(), 2);
    }
}
