//! Commit mode: serialize and replay a range of commits (spec section 4).
//!
//! snip-sync only; the IDE plugins have no counterpart. Selection follows
//! first parents, each commit carries its diff against its first parent, and
//! replay writes the files then commits ONLY those paths, so anything the
//! user had staged stays out of the new commits.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::blob::{BlobRead, BlobReader, NotText};
use crate::commit_batch::{self, CommitBatch};
use crate::fsutil::{flush_to_disk, land_new, must_not_overwrite, write_landing};
use crate::gitrun::{CancelToken, Overflow, RunOptions};
use crate::gitsrc::{Git, GitError, RawZ};
use crate::nontext::{self, NonTextError, NonTextHeader, NonTextSummary};
use crate::paths::{escapes_all_roots, lands_in_git_dir, resolve_write_target};
use crate::restore::CHANGED_SINCE_PREVIEW;
use crate::settings::NonTextMode;
use crate::transfer::{
    DestinationFreshnessSnapshot, capture_replay_file_freshness, revalidate_destination_repo_freshness,
};

/// Replay replaces a symlink at the target instead of writing through it,
/// so only the folder it lands in decides whether it is inside Git.
/// True when a write or delete at `abs` leaves the replay's write `scope`
/// (the folder the user pasted into, at most the repository root), or
/// lands in a Git directory, or where that cannot be established.
fn unsafe_replay_target(scope: &Path, abs: &Path) -> bool {
    escapes_all_roots(&[scope], abs) || abs.parent().is_none_or(lands_in_git_dir)
}
#[cfg(test)]
use crate::workspace::{RepoIdentity, lock_heavy};

/// First line of a commit-mode payload; the rest is JSON.
pub use crate::clip::COMMIT_MARKER;

#[derive(Debug, thiserror::Error)]
pub enum CommitError {
    #[error(transparent)]
    Git(#[from] GitError),
    #[error("no commits selected")]
    Empty,
    #[error("requested {requested} commits, but HEAD has only {available} along its first parents")]
    NotEnoughCommits { requested: usize, available: usize },
    #[error("commits are not contiguous: following first parents back from {tip}, {at} has {}, so {base} is never reached", first_parent.as_deref().map_or("no parent".to_string(), |p| format!("first parent {p}")))]
    Discontinuous {
        base: String,
        tip: String,
        /// The oldest commit of the chain that is not in `base`'s history.
        at: String,
        first_parent: Option<String>,
    },
    #[error("not a snip-sync commits payload")]
    NotCommitPayload,
    #[error("invalid commits payload: {0}")]
    InvalidPayload(String),
    /// The replay's write scope is the folder the user pasted into; a
    /// target outside it is refused, and replaying the whole repository
    /// means opening the repository root.
    #[error("{path} lies outside the opened folder ({scope}); open the repository root to replay the whole repository")]
    OutsideScope { path: String, scope: PathBuf },
    /// The clipboard document (marker, newline, JSON) would exceed the cap.
    /// `actual` is the size already measured, or a lower bound when a blob
    /// was refused from its header before the body was kept.
    #[error("commit export exceeds {limit} serialized bytes (at least {actual})")]
    PayloadLimit { limit: usize, actual: usize },
}

/// Clipboard document produced by [`copy_commits_with`].
///
/// `text` is exactly [`to_clipboard_text`] of `payload`, counted by the same
/// serde JSON encoder. Native code can put `text` on the clipboard and use
/// `payload` for [`copy_summary`] without serializing a second time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitExport {
    pub payload: CommitsPayload,
    pub text: String,
    /// What the copy dialog shows; under Exclude, what Include would add.
    pub non_text: NonTextSummary,
}

/// How a commit export treats non-text files. Commits mode has no text size
/// limit, so the non-text limit travels with the mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommitNonTextOptions {
    pub mode: NonTextMode,
    /// `maxNonTextFileSizeKB` in bytes ([`crate::settings::Settings::max_non_text_file_bytes`]).
    pub max_file_bytes: u64,
}

impl Default for CommitNonTextOptions {
    /// Exclude, with the default 30 MB limit for the summary.
    fn default() -> Self {
        Self {
            mode: NonTextMode::Exclude,
            max_file_bytes: crate::settings::Settings::default().max_non_text_file_bytes(),
        }
    }
}

impl CommitNonTextOptions {
    pub fn from_settings(settings: &crate::settings::Settings, mode: NonTextMode) -> Self {
        Self { mode, max_file_bytes: settings.max_non_text_file_bytes() }
    }
}

/// A non-text file's bytes in commits mode, next to `"content": null` and its
/// `notCopied` reason. An older reader ignores the field and skips the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitNonText {
    pub size: u64,
    /// Lowercase hex SHA-256 of the raw bytes.
    pub sha256: String,
    /// Standard Base64, unwrapped.
    pub base64: String,
}

impl CommitNonText {
    pub fn new(bytes: &[u8]) -> Self {
        Self { size: bytes.len() as u64, sha256: nontext::sha256_hex(bytes), base64: nontext::encode(bytes) }
    }

    /// The bytes, after the same length and SHA-256 check as files mode.
    pub fn decode(&self) -> Result<Vec<u8>, NonTextError> {
        let header = NonTextHeader { size: self.size, sha256: self.sha256.clone() };
        nontext::decode_verified(&self.base64, &header)
    }

    /// What the field adds to a file's JSON (`,"nonText":{...}`) for `size`
    /// raw bytes, without encoding them.
    fn wire_len(size: u64) -> usize {
        let empty = Self { size, sha256: "0".repeat(64), base64: String::new() };
        let json = serde_json::to_string(&empty).expect("non-text field serializes");
        ",\"nonText\":".len() + json.len() + nontext::encoded_len(size) as usize
    }
}

/// Non-text bookkeeping of one export.
#[derive(Default)]
struct NonTextState {
    options: CommitNonTextOptions,
    summary: NonTextSummary,
    /// Exclude: what the `nonText` fields would add.
    include_extra: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FileChange {
    Added,
    Modified,
    Deleted,
    /// `old_path` holds the source path.
    Renamed,
}

/// Why a file is listed without content. Replay neither writes nor deletes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum NotCopiedReason {
    Binary,
    NonUtf8,
    /// The path itself is not UTF-8; `path` is a lossy rendering.
    NonUtf8Path,
    /// A symlink or submodule: not a regular text file.
    UnsupportedType,
    Unreadable,
}

impl From<NotText> for NotCopiedReason {
    fn from(r: NotText) -> Self {
        match r {
            NotText::Binary => Self::Binary,
            NotText::NotUtf8 => Self::NonUtf8,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitFile {
    pub path: String,
    pub old_path: Option<String>,
    pub change: FileChange,
    /// Full content after the change; `None` for deletions and not-copied.
    pub content: Option<String>,
    pub not_copied: Option<NotCopiedReason>,
    /// A non-text file's bytes (`BINARY` / `NON_UTF8`), when the copy
    /// included them. Absent otherwise, so the wire stays today's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub non_text: Option<CommitNonText>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitRecord {
    /// Raw message (`%B`), replayed verbatim.
    pub message: String,
    pub author_name: String,
    pub author_email: String,
    /// Strict ISO 8601 with the original offset (`%aI`).
    pub author_date: String,
    pub files: Vec<CommitFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitsPayload {
    /// Oldest first, the order they are replayed in.
    pub commits: Vec<CommitRecord>,
}

impl CommitsPayload {
    /// Owned buffer capacities, excluding this inline struct and allocator
    /// bookkeeping. Wire fields and serialization are unchanged.
    pub fn retained_heap_bytes(&self) -> usize {
        let mut bytes = self.commits.capacity() * std::mem::size_of::<CommitRecord>();
        for commit in &self.commits {
            bytes = bytes
                .saturating_add(commit.message.capacity())
                .saturating_add(commit.author_name.capacity())
                .saturating_add(commit.author_email.capacity())
                .saturating_add(commit.author_date.capacity())
                .saturating_add(commit.files.capacity() * std::mem::size_of::<CommitFile>());
            for file in &commit.files {
                bytes = bytes
                    .saturating_add(file.path.capacity())
                    .saturating_add(file.old_path.as_ref().map_or(0, String::capacity))
                    .saturating_add(file.content.as_ref().map_or(0, String::capacity))
                    .saturating_add(file.non_text.as_ref().map_or(0, |n| n.sha256.capacity() + n.base64.capacity()));
            }
        }
        bytes
    }
}

fn contiguous_chain(
    git: &Git,
    rev_list_out: &[u8],
    opts: &RunOptions,
) -> Result<Vec<(String, Option<String>)>, CommitError> {
    // `rev-list --parents` lines: `<sha> [<first parent> ...]`, newest first.
    let chain: Vec<(String, Option<String>)> = String::from_utf8_lossy(rev_list_out)
        .lines()
        .filter_map(|l| {
            let mut it = l.split(' ');
            let sha = it.next().filter(|s| !s.is_empty())?;
            Some((sha.to_string(), it.next().map(str::to_string)))
        })
        .collect();
    if let Some((oldest, None)) = chain.last() {
        // A shallow boundary looks parentless; it is not a real root.
        if git.is_shallow_with(opts)? {
            return Err(GitError::Shallow(oldest.clone()).into());
        }
    }
    Ok(chain)
}

/// The commits of `base..tip` (base excluded), oldest first. Every commit
/// must lie on `tip`'s first-parent chain down to `base`.
pub fn select_range(git: &Git, base: &str, tip: &str, opts: &RunOptions) -> Result<Vec<String>, CommitError> {
    let base = git.resolve_commit_with(base, opts)?;
    let tip = git.resolve_commit_with(tip, opts)?;
    let range = format!("{base}..{tip}");
    let out = git_bytes(git, &["rev-list", "--first-parent", "--parents", &range], opts)?;
    let chain = contiguous_chain(git, &out, opts)?;
    let Some((oldest, first_parent)) = chain.last() else {
        return Err(CommitError::Empty);
    };
    // `base..tip` drops everything reachable from base, so the chain is
    // contiguous exactly when its oldest commit sits directly on base.
    if first_parent.as_deref() != Some(base.as_str()) {
        return Err(CommitError::Discontinuous { at: oldest.clone(), first_parent: first_parent.clone(), base, tip });
    }
    Ok(chain.into_iter().rev().map(|(sha, _)| sha).collect())
}

/// The last `n` commits on HEAD's first-parent chain, oldest first.
pub fn select_last(git: &Git, n: usize, opts: &RunOptions) -> Result<Vec<String>, CommitError> {
    select_last_from(git, "HEAD", n, opts)
}

/// Select from an explicit tip, including a root on a non-current branch.
pub fn select_last_from(git: &Git, tip: &str, n: usize, opts: &RunOptions) -> Result<Vec<String>, CommitError> {
    if n == 0 {
        return Err(CommitError::Empty);
    }
    let tip = git.resolve_commit_with(tip, opts)?;
    let count = n.to_string();
    let out = git_bytes(git, &["rev-list", "--first-parent", "--parents", "-n", &count, &tip], opts)?;
    let chain = contiguous_chain(git, &out, opts)?;
    if chain.len() < n {
        return Err(CommitError::NotEnoughCommits { requested: n, available: chain.len() });
    }
    Ok(chain.into_iter().rev().map(|(sha, _)| sha).collect())
}

fn is_special_mode(mode: &str) -> bool {
    // 120000 = symlink, 160000 = submodule (gitlink).
    mode == "120000" || mode == "160000"
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Reads `shas` (oldest first, as the selectors return them).
///
/// Legacy entry point: [`RunOptions::default`] and no total document cap.
/// A UI that must cancel or bound the clipboard uses [`copy_commits_with`].
/// Both share one reader. This wrapper does not apply the strict cap.
pub fn copy_commits(git: &Git, shas: &[String]) -> Result<CommitsPayload, CommitError> {
    let mut non_text = NonTextState::default();
    let (payload, _) = export_commits_counted(git, shas, &RunOptions::default(), None, None, &mut non_text)?;
    Ok(payload)
}

/// Strict export of already-resolved commits for the native workbench.
///
/// `shas` is oldest first, the order [`select_last`] and [`select_range`]
/// return. Selection itself stays with the caller. `opts` is passed into
/// every Git process this call starts: commit metadata, the parent and
/// shallow checks, `diff-tree`, each `cat-file --batch` read, and closing
/// that session. Cancel kills and reaps that process tree; the budget slot
/// is released only after cleanup.
///
/// `max_serialized_bytes` counts the whole clipboard document: the commit
/// marker, the newline after it, and the JSON [`to_clipboard_text`] emits
/// (keys, escapes, commas, nulls). It is not [`RunOptions::max_stdout`].
/// A single Git command can still fail with [`GitError::OutputLimit`] when
/// its own stdout cap is hit, including when `opts.overflow` is
/// [`crate::gitrun::Overflow::Truncate`] — a short read is not a commit.
///
/// Admission walks one commit, then one diff record. A blob body is stored
/// only when its raw size still fits in the bytes left for that file's
/// JSON; a larger body is classified by a streaming scan and discarded.
/// Valid text that cannot fit fails the whole export with
/// [`CommitError::PayloadLimit`] (`actual` is then a lower bound: the
/// document size if those bytes were inserted without JSON escapes).
/// Binary, non-UTF-8, unreadable, symlink, and submodule files keep
/// [`NotCopiedReason`] and omit content, so their raw size is not itself
/// the budget. Nothing is truncated or dropped just to finish under the cap.
///
/// The returned [`CommitExport::text`] is `to_clipboard_text(&payload)` and
/// its length is at most `max_serialized_bytes`. Replay and
/// [`copy_summary`] keep using `payload`. Wire shape is unchanged.
///
/// ```ignore
/// let export = copy_commits_with(&git, &oids, &opts, max_bytes)?;
/// clipboard.write(&export.text);
/// let summary = copy_summary(&export.payload, &export.text);
/// ```
pub fn copy_commits_with(
    git: &Git,
    shas: &[String],
    opts: &RunOptions,
    max_serialized_bytes: usize,
) -> Result<CommitExport, CommitError> {
    copy_commits_with_non_text(git, shas, opts, max_serialized_bytes, CommitNonTextOptions::default())
}

/// [`copy_commits_with`] that carries non-text files under
/// [`NonTextMode::Include`] (`nonText`, within `non_text.max_file_bytes`).
/// Exclude writes today's payload and reports what Include would add in
/// [`CommitExport::non_text`].
pub fn copy_commits_with_non_text(
    git: &Git,
    shas: &[String],
    opts: &RunOptions,
    max_serialized_bytes: usize,
    non_text: CommitNonTextOptions,
) -> Result<CommitExport, CommitError> {
    copy_commits_of_paths(git, shas, None, opts, max_serialized_bytes, non_text)
}

/// [`copy_commits_with_non_text`] with only the files of `only` (repository-relative files or folders).
/// A commit left without any of its files is left out: replayed, it would be an empty commit.
pub fn copy_commits_of_paths(
    git: &Git,
    shas: &[String],
    only: Option<&BTreeSet<String>>,
    opts: &RunOptions,
    max_serialized_bytes: usize,
    non_text: CommitNonTextOptions,
) -> Result<CommitExport, CommitError> {
    let mut state = NonTextState { options: non_text, ..Default::default() };
    let (payload, ends) = export_commits_counted(git, shas, opts, Some(max_serialized_bytes), only, &mut state)?;
    let total_wire_len = ends.last().copied().unwrap_or(EMPTY_PAYLOAD_WIRE_LEN);
    let text = if ends.len() > 1 && total_wire_len >= PARALLEL_WIRE_LEN {
        to_clipboard_text_parallel(&payload, &ends, opts.cancel.as_ref())?
    } else {
        to_clipboard_text_bounded(&payload, total_wire_len, max_serialized_bytes, opts.cancel.as_ref())?
    };
    debug_assert_eq!(text.len(), total_wire_len);
    let mut summary = state.summary;
    summary.estimated_include_payload_bytes = text.len().saturating_add(state.include_extra);
    Ok(CommitExport { payload, text, non_text: summary })
}

const EMPTY_PAYLOAD_WIRE_LEN: usize = COMMIT_MARKER.len() + 1 + 14;

/// From this size on, commits are written on several threads.
const PARALLEL_WIRE_LEN: usize = 1 << 20;

/// Lower bound on the clipboard document for `count` commits.
///
/// An empty record is the smallest [`CommitRecord`] serde emits. Real
/// commits are at least this long, so a bound above `limit` cannot fit.
/// This is one serialization of that empty record, not a growing prefix.
pub(crate) fn min_commit_document_len(count: usize) -> usize {
    let record = empty_commit_record_json_len();
    if count == 0 { EMPTY_PAYLOAD_WIRE_LEN } else { EMPTY_PAYLOAD_WIRE_LEN + count * record + (count - 1) }
}

fn empty_commit_record_json_len() -> usize {
    static LEN: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *LEN.get_or_init(|| {
        let meta = CommitRecordMetaView { message: "", author_name: "", author_email: "", author_date: "", files: &[] };
        serde_json::to_vec(&meta).expect("empty commit record serializes").len()
    })
}

/// The payload, and the length of the document up to and with each commit.
fn export_commits_counted(
    git: &Git,
    shas: &[String],
    opts: &RunOptions,
    limit: Option<usize>,
    only: Option<&BTreeSet<String>>,
    non_text: &mut NonTextState,
) -> Result<(CommitsPayload, Vec<usize>), CommitError> {
    refuse_if_cancelled(opts, "commits")?;
    let empty_wire_len = EMPTY_PAYLOAD_WIRE_LEN;
    if let Some(max) = limit {
        if empty_wire_len > max {
            return Err(CommitError::PayloadLimit { limit: max, actual: empty_wire_len });
        }
    }
    let mut commits = Vec::new();
    let mut ends = Vec::new();
    let mut current_wire_len = empty_wire_len;
    for chunk in shas.chunks(commit_batch::BATCH) {
        refuse_if_cancelled(opts, "commits")?;
        let Some(batch) = CommitBatch::read(git, chunk, opts)? else {
            for sha in chunk {
                refuse_if_cancelled(opts, "commits")?;
                export_one(git, sha, opts, limit, only, &mut commits, &mut current_wire_len, non_text)?;
                ends.resize(commits.len(), current_wire_len);
            }
            continue;
        };
        // One blob reader for the batch: every other Git process of it has ended.
        let mut blobs = BlobReader::new(opts);
        for i in 0..chunk.len() {
            let before = current_wire_len;
            admit_meta(batch.meta(i), opts, limit, &mut commits, &mut current_wire_len)?;
            admit_diff(
                git,
                batch.diff(i),
                opts,
                limit,
                only,
                &mut commits,
                &mut current_wire_len,
                &mut blobs,
                non_text,
            )?;
            drop_emptied(batch.diff(i), &mut commits, &mut current_wire_len, before);
            ends.resize(commits.len(), current_wire_len);
        }
        blobs.close()?;
    }
    refuse_if_cancelled(opts, "commits")?;
    Ok((CommitsPayload { commits }, ends))
}

/// Takes back the last commit when it changed files and `only` kept none of them.
fn drop_emptied(raw: &[u8], commits: &mut Vec<CommitRecord>, current_wire_len: &mut usize, before: usize) {
    if !raw.is_empty() && commits.last().is_some_and(|c| c.files.is_empty()) {
        commits.pop();
        *current_wire_len = before;
    }
}

#[allow(clippy::too_many_arguments)]
fn export_one(
    git: &Git,
    sha: &str,
    opts: &RunOptions,
    limit: Option<usize>,
    only: Option<&BTreeSet<String>>,
    commits: &mut Vec<CommitRecord>,
    current_wire_len: &mut usize,
    non_text: &mut NonTextState,
) -> Result<(), CommitError> {
    refuse_if_cancelled(opts, "export commit")?;
    let before = *current_wire_len;
    let out = read_commit_meta_stdout(git, sha, opts, limit, before)?;
    admit_meta(&out, opts, limit, commits, current_wire_len)?;
    // One diff buffer, capped by this call's stdout limit. Records are
    // admitted as they are parsed; blob bodies are not queued ahead.
    let raw = first_parent_diff(git, sha, opts)?;
    #[cfg(test)]
    trigger_post_diff_cancel_hook_if_active();

    let mut blobs = BlobReader::new(opts);
    admit_diff(git, &raw, opts, limit, only, commits, current_wire_len, &mut blobs, non_text)?;
    blobs.close()?;
    drop_emptied(&raw, commits, current_wire_len, before);
    refuse_if_cancelled(opts, "export commit")?;
    Ok(())
}

fn first_parent_diff(git: &Git, sha: &str, opts: &RunOptions) -> Result<Vec<u8>, CommitError> {
    let parent = parent_or_empty(git, sha, opts)?;
    refuse_if_cancelled(opts, "diff-tree")?;
    git_bytes(git, &["diff-tree", "-r", "-z", "--raw", "--no-abbrev", "--no-commit-id", "-M", &parent, sha], opts)
}

/// Every file each of `shas` changed against its first parent (lossy path), with the blob a copy
/// would read: none for a deletion, a symlink or a submodule.
pub fn changed_blobs(
    git: &Git,
    shas: &[String],
    opts: &RunOptions,
) -> Result<Vec<(String, Option<String>)>, CommitError> {
    let mut found = Vec::new();
    let mut add = |raw: &[u8]| -> Result<(), CommitError> {
        let mut records = RawZ::new(raw);
        while let Some(e) = records.next_entry()? {
            // A name that is not UTF-8 is named in the payload without its content.
            let named = std::iter::once(&e.path).chain(&e.old_path).all(|p| std::str::from_utf8(p).is_ok());
            let carried = e.status != b'D' && !is_special_mode(&e.new_mode) && named;
            let blob = carried.then_some(e.new_oid);
            found.push((lossy(&e.path), blob));
        }
        Ok(())
    };
    for chunk in shas.chunks(commit_batch::BATCH) {
        match CommitBatch::read(git, chunk, opts)? {
            Some(batch) => (0..chunk.len()).try_for_each(|i| add(batch.diff(i)))?,
            None => chunk.iter().try_for_each(|sha| add(&first_parent_diff(git, sha, opts)?))?,
        }
    }
    Ok(found)
}

/// Opens the record of one commit, when its metadata still fits.
fn admit_meta(
    out: &[u8],
    opts: &RunOptions,
    limit: Option<usize>,
    commits: &mut Vec<CommitRecord>,
    current_wire_len: &mut usize,
) -> Result<(), CommitError> {
    let (author_name, author_email, author_date, message) = parse_commit_meta_borrowed(out)?;
    let meta_view = CommitRecordMetaView {
        message: &message,
        author_name: &author_name,
        author_email: &author_email,
        author_date: &author_date,
        files: &[],
    };
    let meta_wire_len = measure_meta(&meta_view, opts.cancel.as_ref())?;
    let commit_comma = if commits.is_empty() { 0 } else { 1 };
    let projected_len = *current_wire_len + commit_comma + meta_wire_len;
    if let Some(max) = limit {
        if projected_len > max {
            return Err(CommitError::PayloadLimit { limit: max, actual: projected_len });
        }
    }
    refuse_if_cancelled(opts, "export commit")?;
    commits.push(CommitRecord {
        message: message.into_owned(),
        author_name: author_name.into_owned(),
        author_email: author_email.into_owned(),
        author_date: author_date.into_owned(),
        files: Vec::new(),
    });
    *current_wire_len = projected_len;
    Ok(())
}

/// Adds the files of one commit's `--raw -z` diff to the last record. The caller closes `blobs`
/// on success (cleanup errors surface); on failure it drops it, which kills and reaps the tree
/// before the slot is released.
#[allow(clippy::too_many_arguments)]
fn admit_diff(
    git: &Git,
    raw: &[u8],
    opts: &RunOptions,
    limit: Option<usize>,
    only: Option<&BTreeSet<String>>,
    commits: &mut [CommitRecord],
    current_wire_len: &mut usize,
    blobs: &mut BlobReader,
    non_text: &mut NonTextState,
) -> Result<(), CommitError> {
    let mut records = RawZ::new(raw);
    while let Some(entry) = records.next_entry()? {
        refuse_if_cancelled(opts, "diff-tree scan")?;
        if only.is_some_and(|only| !crate::paths::is_under(only, &lossy(&entry.path))) {
            continue;
        }
        admit_entry(git, opts, limit, commits, current_wire_len, blobs, entry, non_text)?;
    }
    Ok(())
}

fn read_commit_meta_stdout(
    git: &Git,
    sha: &str,
    opts: &RunOptions,
    limit: Option<usize>,
    current_wire_len: usize,
) -> Result<Vec<u8>, CommitError> {
    // Config such as log.showSignature or i18n.logOutputEncoding would
    // change the bytes the parser reads.
    let args = ["log", "-1", "-z", "--no-show-signature", "--encoding=UTF-8", "--format=%an%x00%ae%x00%aI%x00%B", sha];
    let label = args.join(" ");
    refuse_if_cancelled(opts, &label)?;
    let mut meta_opts = opts.clone();
    let mut payload_limit_on_truncation = false;
    if let Some(max) = limit {
        let remaining = max.saturating_sub(current_wire_len);
        if remaining < opts.max_stdout {
            meta_opts.max_stdout = remaining.saturating_add(1);
            payload_limit_on_truncation = true;
        }
    }
    let out = match git.run_with(&args, &meta_opts) {
        Ok(out) => out,
        Err(GitError::OutputLimit { .. }) if payload_limit_on_truncation => {
            return Err(CommitError::PayloadLimit {
                limit: limit.unwrap(),
                actual: current_wire_len.saturating_add(meta_opts.max_stdout),
            });
        }
        Err(e) => return Err(e.into()),
    };
    if out.truncated {
        if payload_limit_on_truncation {
            return Err(CommitError::PayloadLimit {
                limit: limit.unwrap(),
                actual: current_wire_len.saturating_add(out.stdout.len()),
            });
        }
        return Err(GitError::OutputLimit { args: label, limit: opts.max_stdout }.into());
    }
    Ok(out.stdout)
}

fn parent_or_empty(git: &Git, sha: &str, opts: &RunOptions) -> Result<String, CommitError> {
    match git.parents_with(sha, opts)?.into_iter().next() {
        Some(parent) => Ok(parent),
        None if git.is_shallow_with(opts)? => Err(GitError::Shallow(sha.to_string()).into()),
        // The object format decides which empty tree OID is valid here.
        None => Ok(git.empty_tree_with(opts)?),
    }
}

type BorrowedMeta<'a> =
    (std::borrow::Cow<'a, str>, std::borrow::Cow<'a, str>, std::borrow::Cow<'a, str>, std::borrow::Cow<'a, str>);

fn parse_commit_meta_borrowed<'a>(out: &'a [u8]) -> Result<BorrowedMeta<'a>, CommitError> {
    let mut fields = out.splitn(4, |&b| b == 0);
    let (Some(name), Some(email), Some(date)) = (fields.next(), fields.next(), fields.next()) else {
        return Err(GitError::Malformed("commit metadata".into()).into());
    };
    let mut msg = fields.next().unwrap_or_default();
    if msg.ends_with(b"\0") {
        msg = &msg[..msg.len().saturating_sub(1)];
    }
    Ok((
        String::from_utf8_lossy(name),
        String::from_utf8_lossy(email),
        String::from_utf8_lossy(date),
        String::from_utf8_lossy(msg),
    ))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CommitRecordMetaView<'a> {
    message: &'a str,
    author_name: &'a str,
    author_email: &'a str,
    author_date: &'a str,
    files: &'a [CommitFile],
}

#[allow(clippy::too_many_arguments)]
fn admit_entry(
    git: &Git,
    opts: &RunOptions,
    limit: Option<usize>,
    commits: &mut [CommitRecord],
    current_wire_len: &mut usize,
    blobs: &mut BlobReader,
    entry: crate::gitsrc::RawEntry,
    non_text: &mut NonTextState,
) -> Result<(), CommitError> {
    let change = match entry.status {
        b'A' | b'C' => FileChange::Added,
        b'D' => FileChange::Deleted,
        b'R' => FileChange::Renamed,
        _ => FileChange::Modified,
    };
    let path_ok = std::str::from_utf8(&entry.path).is_ok()
        && entry.old_path.as_deref().is_none_or(|p| std::str::from_utf8(p).is_ok());
    let special = if change == FileChange::Deleted {
        is_special_mode(&entry.old_mode)
    } else {
        is_special_mode(&entry.new_mode) || (change == FileChange::Renamed && is_special_mode(&entry.old_mode))
    };
    let mut file = CommitFile {
        path: lossy(&entry.path),
        old_path: entry.old_path.as_deref().map(lossy),
        change,
        content: None,
        not_copied: None,
        non_text: None,
    };
    if !path_ok {
        file.not_copied = Some(NotCopiedReason::NonUtf8Path);
        return push_file(commits, current_wire_len, file, limit, opts);
    }
    if special {
        file.not_copied = Some(NotCopiedReason::UnsupportedType);
        return push_file(commits, current_wire_len, file, limit, opts);
    }
    if change == FileChange::Deleted {
        // A deletion carries no content and is replayed whatever the pre-deletion
        // blob was (text or not), so the blob is never read or classified.
        return push_file(commits, current_wire_len, file, limit, opts);
    }
    admit_blob(commits, current_wire_len, file, git, blobs, &entry.new_oid, opts, limit, non_text)
}

#[allow(clippy::too_many_arguments)]
fn admit_blob(
    commits: &mut [CommitRecord],
    current_wire_len: &mut usize,
    mut file: CommitFile,
    git: &Git,
    blobs: &mut BlobReader,
    oid: &str,
    opts: &RunOptions,
    limit: Option<usize>,
    non_text: &mut NonTextState,
) -> Result<(), CommitError> {
    let (max_retain, len_empty) = if let Some(max) = limit {
        file.content = Some(String::new());
        file.not_copied = None;
        let commit = commits.last().expect("commit under admission");
        let file_comma = if commit.files.is_empty() { 0 } else { 1 };
        let empty_file_wire_len = measure_file(&mut file, opts.cancel.as_ref())?;
        let len_empty = *current_wire_len + file_comma + empty_file_wire_len;
        file.content = None;
        if len_empty > max {
            return Err(CommitError::PayloadLimit { limit: max, actual: len_empty });
        }
        ((max - len_empty) as u64, Some(len_empty))
    } else {
        (u64::MAX, None)
    };
    file.content = None;
    file.not_copied = None;
    let max_non_text = non_text.options.max_file_bytes;
    let include = non_text.options.mode == NonTextMode::Include;
    // Include reads a non-text body up to its own limit; a body that then does
    // not fit the document fails it in `push_file`, as text does.
    let read_cap = if include { max_retain.max(max_non_text) } else { max_retain };
    match blobs.read_keeping_non_text(git, oid, read_cap)? {
        BlobRead::Missing => {
            file.not_copied = Some(NotCopiedReason::Unreadable);
        }
        BlobRead::Text(t) => {
            file.content = Some(t);
        }
        BlobRead::NonText { kind, bytes } => {
            file.not_copied = Some(kind.into());
            let size = bytes.len() as u64;
            if size > max_non_text {
                non_text.summary.over_limit_count += 1;
            } else {
                non_text.summary.found(&file.path, size);
                if include {
                    file.non_text = Some(CommitNonText::new(&bytes));
                } else {
                    non_text.include_extra += CommitNonText::wire_len(size);
                }
            }
        }
        BlobRead::TooLarge { size, not_text: Some(r) } => {
            file.not_copied = Some(r.into());
            // Over the bytes left for the document (Exclude), or over the
            // non-text limit (Include reads up to it).
            if size > max_non_text {
                non_text.summary.over_limit_count += 1;
            } else {
                non_text.summary.found(&file.path, size);
                non_text.include_extra += CommitNonText::wire_len(size);
            }
        }
        BlobRead::NotText(r) => {
            file.not_copied = Some(r.into());
        }
        BlobRead::NotABlob { .. } => {
            // lenient reader 絕不產出 NotABlob（可達情況不應宣稱 UnsupportedType），保留此分支僅為維持窮舉編譯。
            file.not_copied = Some(NotCopiedReason::UnsupportedType);
        }
        BlobRead::TooLarge { size, not_text: None, .. } => {
            let max = limit.expect("oversize text is only skipped under a cap");
            let base = len_empty.expect("empty-content length");
            let extra = usize::try_from(size).unwrap_or(usize::MAX);
            return Err(CommitError::PayloadLimit { limit: max, actual: base.saturating_add(extra) });
        }
    }
    push_file(commits, current_wire_len, file, limit, opts)
}

fn push_file(
    commits: &mut [CommitRecord],
    current_wire_len: &mut usize,
    mut file: CommitFile,
    limit: Option<usize>,
    opts: &RunOptions,
) -> Result<(), CommitError> {
    refuse_if_cancelled(opts, "commit file admission")?;
    let commit = commits.last_mut().expect("commit under admission");
    let file_comma = if commit.files.is_empty() { 0 } else { 1 };
    let file_wire_len = measure_file(&mut file, opts.cancel.as_ref())?;
    let new_wire_len = *current_wire_len + file_comma + file_wire_len;
    if let Some(max) = limit {
        if new_wire_len > max {
            return Err(CommitError::PayloadLimit { limit: max, actual: new_wire_len });
        }
    }
    commit.files.push(file);
    *current_wire_len = new_wire_len;
    Ok(())
}

fn git_bytes(git: &Git, args: &[&str], opts: &RunOptions) -> Result<Vec<u8>, CommitError> {
    let label = args.join(" ");
    refuse_if_cancelled(opts, &label)?;
    let out = git.run_with(args, opts)?;
    if out.truncated {
        return Err(GitError::OutputLimit { args: label, limit: opts.max_stdout }.into());
    }
    Ok(out.stdout)
}

fn refuse_if_cancelled(opts: &RunOptions, args: &str) -> Result<(), CommitError> {
    if opts.cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
        return Err(GitError::Cancelled { args: args.to_string() }.into());
    }
    Ok(())
}

#[cfg(test)]
#[derive(Clone, Debug, Default)]
struct TestHookState {
    token: Option<CancelToken>,
    writes_before_cancel: usize,
    writes_completed: usize,
    bytes_before_cancel: usize,
    writer_hook_triggered: bool,
    cancel_post_diff: bool,
    post_diff_hook_reached: bool,
}

#[cfg(test)]
thread_local! {
    static TEST_HOOK: std::cell::RefCell<TestHookState> = std::cell::RefCell::new(TestHookState::default());
    static TEST_SERDE_BYTES_COUNTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
struct TestHookGuard;

#[cfg(test)]
impl Drop for TestHookGuard {
    fn drop(&mut self) {
        TEST_HOOK.with(|h| *h.borrow_mut() = TestHookState::default());
    }
}

#[cfg(test)]
fn set_test_hook(state: TestHookState) -> TestHookGuard {
    TEST_HOOK.with(|h| *h.borrow_mut() = state);
    TestHookGuard
}

#[cfg(test)]
fn get_test_hook_state() -> TestHookState {
    TEST_HOOK.with(|h| h.borrow().clone())
}

#[cfg(test)]
fn reset_serde_bytes_counted() {
    TEST_SERDE_BYTES_COUNTED.with(|c| c.set(0));
}

#[cfg(test)]
fn get_serde_bytes_counted() -> usize {
    TEST_SERDE_BYTES_COUNTED.with(|c| c.get())
}

#[cfg(test)]
fn trigger_writer_cancel_after_progress(buf_len: usize) {
    TEST_HOOK.with(|hook| {
        let mut state = hook.borrow_mut();
        if state.writes_before_cancel > 0 && state.token.is_some() && !state.writer_hook_triggered {
            state.writes_completed += 1;
            state.bytes_before_cancel += buf_len;
            if state.writes_completed >= state.writes_before_cancel {
                if let Some(token) = &state.token {
                    token.cancel();
                }
                state.writer_hook_triggered = true;
            }
        }
    });
}

#[cfg(test)]
fn trigger_post_diff_cancel_hook_if_active() {
    TEST_HOOK.with(|hook| {
        let mut state = hook.borrow_mut();
        if state.cancel_post_diff {
            if let Some(token) = &state.token {
                token.cancel();
            }
            state.post_diff_hook_reached = true;
        }
    });
}

#[cfg(test)]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PayloadView<'a> {
    commits: &'a [CommitRecord],
}

struct ByteCounter<'a> {
    count: usize,
    cancel: Option<&'a CancelToken>,
}

impl<'a> Write for ByteCounter<'a> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(token) = self.cancel {
            if token.is_cancelled() {
                return Err(io::Error::other("cancelled"));
            }
        }
        self.count = self.count.saturating_add(buf.len());
        #[cfg(test)]
        {
            TEST_SERDE_BYTES_COUNTED.with(|c| c.set(c.get().saturating_add(buf.len())));
            trigger_writer_cancel_after_progress(buf.len());
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn measure_meta(meta: &CommitRecordMetaView<'_>, cancel: Option<&CancelToken>) -> Result<usize, CommitError> {
    let mut counter = ByteCounter { count: 0, cancel };
    serde_json::to_writer(&mut counter, meta).map_err(|e| {
        if cancel.is_some_and(CancelToken::is_cancelled) {
            CommitError::Git(GitError::Cancelled { args: "meta serialize".to_string() })
        } else {
            CommitError::InvalidPayload(e.to_string())
        }
    })?;
    Ok(counter.count)
}

/// Bytes serde writes for `text` between the quotes. Block counts without a branch, as in `payload_stats`.
fn escaped_len(text: &str) -> usize {
    let mut len = text.len();
    for block in text.as_bytes().chunks(255) {
        let (mut short, mut long) = (0u8, 0u8);
        for &b in block {
            let named = (b == 8) | (b == 9) | (b == 10) | (b == 12) | (b == 13);
            short += u8::from(named | (b == b'"') | (b == b'\\'));
            long += u8::from((b < 0x20) & !named);
        }
        // `\n` for a short one, `\u0001` for any other control character.
        len += usize::from(short) + 5 * usize::from(long);
    }
    len
}

fn measure_file(file: &mut CommitFile, cancel: Option<&CancelToken>) -> Result<usize, CommitError> {
    let content = file.content.take();
    file.content = content.as_ref().map(|_| String::new());
    let rest = measure_whole_file(file, cancel);
    file.content = content;
    let len = rest? + file.content.as_deref().map_or(0, escaped_len);
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(CommitError::Git(GitError::Cancelled { args: "file serialize".to_string() }));
    }
    Ok(len)
}

fn measure_whole_file(file: &CommitFile, cancel: Option<&CancelToken>) -> Result<usize, CommitError> {
    let mut counter = ByteCounter { count: 0, cancel };
    serde_json::to_writer(&mut counter, file).map_err(|e| {
        if cancel.is_some_and(CancelToken::is_cancelled) {
            CommitError::Git(GitError::Cancelled { args: "file serialize".to_string() })
        } else {
            CommitError::InvalidPayload(e.to_string())
        }
    })?;
    Ok(counter.count)
}

struct CancellableBoundedWriter<'a> {
    buffer: Vec<u8>,
    max_bytes: usize,
    cancel: Option<&'a CancelToken>,
}

impl<'a> Write for CancellableBoundedWriter<'a> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(token) = self.cancel {
            if token.is_cancelled() {
                return Err(io::Error::other("cancelled"));
            }
        }
        if self.buffer.len().saturating_add(buf.len()) > self.max_bytes {
            return Err(io::Error::other("payload limit exceeded"));
        }
        self.buffer.extend_from_slice(buf);
        #[cfg(test)]
        {
            TEST_SERDE_BYTES_COUNTED.with(|c| c.set(c.get().saturating_add(buf.len())));
            trigger_writer_cancel_after_progress(buf.len());
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn to_clipboard_text_bounded(
    payload: &CommitsPayload,
    expected_len: usize,
    max_bytes: usize,
    cancel: Option<&CancelToken>,
) -> Result<String, CommitError> {
    if let Some(token) = cancel {
        if token.is_cancelled() {
            return Err(GitError::Cancelled { args: "serialize".to_string() }.into());
        }
    }
    if expected_len > max_bytes {
        return Err(CommitError::PayloadLimit { limit: max_bytes, actual: expected_len });
    }
    let mut buffer = Vec::with_capacity(expected_len);
    buffer.extend_from_slice(COMMIT_MARKER.as_bytes());
    buffer.push(b'\n');
    let mut writer = CancellableBoundedWriter { buffer, max_bytes, cancel };
    serde_json::to_writer(&mut writer, payload).map_err(|_| {
        if cancel.is_some_and(CancelToken::is_cancelled) {
            CommitError::Git(GitError::Cancelled { args: "serialize".to_string() })
        } else {
            CommitError::PayloadLimit { limit: max_bytes, actual: writer.buffer.len() }
        }
    })?;
    if let Some(token) = cancel {
        if token.is_cancelled() {
            return Err(GitError::Cancelled { args: "serialize".to_string() }.into());
        }
    }
    let text = String::from_utf8(writer.buffer).expect("serde JSON is valid utf-8");
    Ok(text)
}

/// [`to_clipboard_text_bounded`] on several threads: each commit is written into its own part of the text, whose
/// place follows from `ends` (the document's length when it ends with that commit).
fn to_clipboard_text_parallel(
    payload: &CommitsPayload,
    ends: &[usize],
    cancel: Option<&CancelToken>,
) -> Result<String, CommitError> {
    let head = format!("{COMMIT_MARKER}\n{{\"commits\":[");
    let tail = b"]}";
    // Zeroed, so its pages take memory only as the commits are written.
    let mut buffer = vec![0; ends.last().copied().unwrap_or(EMPTY_PAYLOAD_WIRE_LEN)];
    let len = buffer.len();
    buffer[..head.len()].copy_from_slice(head.as_bytes());
    buffer[len - tail.len()..].copy_from_slice(tail);
    let mut rest = &mut buffer[head.len()..len - tail.len()];
    let mut at = head.len();
    let mut parts = Vec::with_capacity(ends.len());
    for (i, end) in ends.iter().enumerate() {
        let comma = usize::from(i > 0);
        rest[..comma].fill(b',');
        let (part, after) = std::mem::take(&mut rest)[comma..].split_at_mut(end - tail.len() - at - comma);
        parts.push(part);
        rest = after;
        at = end - tail.len();
    }
    payload.commits.par_iter().zip(parts).try_for_each(|(commit, part)| {
        let max_bytes = part.len();
        let mut writer = CancellableWriter { inner: part, cancel };
        let written = serde_json::to_writer(&mut writer, commit);
        // Room left over would mean a wrong length, and a text no reader takes.
        if written.is_ok() && writer.inner.is_empty() {
            return Ok(());
        }
        Err(if cancel.is_some_and(CancelToken::is_cancelled) {
            CommitError::Git(GitError::Cancelled { args: "serialize".to_string() })
        } else {
            CommitError::PayloadLimit { limit: max_bytes, actual: max_bytes }
        })
    })?;
    Ok(String::from_utf8(buffer).expect("serde JSON is valid utf-8"))
}

struct CancellableWriter<'a> {
    inner: &'a mut [u8],
    cancel: Option<&'a CancelToken>,
}

impl Write for CancellableWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.cancel.is_some_and(CancelToken::is_cancelled) {
            return Err(io::Error::other("cancelled"));
        }
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Marker, newline, and serde JSON of `commits`. Same bytes as
/// [`to_clipboard_text`] for that payload.
#[cfg(test)]
fn wire_len(commits: &[CommitRecord]) -> usize {
    let mut counter = ByteCounter { count: 0, cancel: None };
    counter.write_all(COMMIT_MARKER.as_bytes()).expect("counter write");
    counter.write_all(b"\n").expect("counter write");
    serde_json::to_writer(&mut counter, &PayloadView { commits }).expect("commit payload serializes");
    counter.count
}

/// The clipboard text: marker line, then JSON.
pub fn to_clipboard_text(payload: &CommitsPayload) -> String {
    let mut buf = Vec::new();
    buf.extend_from_slice(COMMIT_MARKER.as_bytes());
    buf.push(b'\n');
    serde_json::to_writer(&mut buf, payload).expect("commit payload always serializes");
    String::from_utf8(buf).expect("commit payload always produces valid utf-8")
}

/// Same rule as [`crate::clip::detect_mode`]: the marker is the first line.
pub fn is_commit_payload(text: &str) -> bool {
    crate::clip::detect_mode(text) == crate::clip::Mode::Commits
}

pub fn parse_commit_payload(text: &str) -> Result<CommitsPayload, CommitError> {
    if !is_commit_payload(text) {
        return Err(CommitError::NotCommitPayload);
    }
    let json = text.split_once('\n').map_or("", |(_, rest)| rest);
    serde_json::from_str(json).map_err(|e| CommitError::InvalidPayload(e.to_string()))
}

/// Copy notification numbers (spec 4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitCopySummary {
    pub commit_count: usize,
    pub file_count: usize,
    /// UTF-16 code units of the clipboard text.
    pub chars: usize,
    pub not_copied_count: usize,
}

/// A commit copy as its status line needs it, without the payload's file
/// contents: what a remote worker sends back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitCopyOutcome {
    pub text: String,
    pub commit_count: usize,
    pub file_count: usize,
    /// UTF-16 code units of `text`.
    pub chars: usize,
    /// (commit index, path) of every file left out, in commit order.
    pub not_copied: Vec<(usize, String)>,
}

impl CommitExport {
    pub fn outcome(self) -> CommitCopyOutcome {
        let sum = copy_summary(&self.payload, &self.text);
        let not_copied = self
            .payload
            .commits
            .iter()
            .enumerate()
            .flat_map(|(n, c)| c.files.iter().filter(|f| f.not_copied.is_some()).map(move |f| (n, f.path.clone())))
            .collect();
        CommitCopyOutcome {
            text: self.text,
            commit_count: sum.commit_count,
            file_count: sum.file_count,
            chars: sum.chars,
            not_copied,
        }
    }
}

pub fn copy_summary(payload: &CommitsPayload, text: &str) -> CommitCopySummary {
    let files = payload.commits.iter().flat_map(|c| &c.files);
    CommitCopySummary {
        commit_count: payload.commits.len(),
        file_count: files.clone().count(),
        chars: crate::stats::utf16_len(text),
        not_copied_count: files.filter(|f| f.not_copied.is_some()).count(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReplayAction {
    /// Write the content (a rename also deletes `old_path` first).
    Write,
    Delete,
    Skip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReplaySkipReason {
    /// See the file's `not_copied`.
    NotCopied,
    /// Rejected by the path rules (`paths`), or not repo-relative.
    UnsafePath,
    /// The file on disk is not UTF-8 or cannot be verified.
    NonUtf8Target,
    /// The file's `nonText` Base64 does not decode, or its size or SHA-256
    /// differs from the recorded one.
    CorruptNonText,
}

impl ReplaySkipReason {
    /// The reason as user text (the preview shows the same wording).
    pub fn describe(self) -> &'static str {
        match self {
            Self::NotCopied => "Not copied",
            Self::UnsafePath => "Unsafe path",
            Self::NonUtf8Target => "Existing file is not UTF-8; not overwritten",
            Self::CorruptNonText => "Corrupt non-text file",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LayoutConflict {
    RenamedFromIsDirectory,
    DeleteTargetIsDirectory,
    DirectoryInTheWay,
    FileInTheWayOfParent,
    /// On a case-insensitive filesystem, the path or one of its folders
    /// differs only in case from an entry on disk or in the index, or from
    /// another path of the same commit. The disk
    /// takes it for that entry, while `commit --only` matches the index
    /// case-sensitively and would fail after the writes (#140).
    CaseAlias,
}

impl LayoutConflict {
    pub fn describe(self) -> &'static str {
        match self {
            Self::RenamedFromIsDirectory => "the renamed-from path is a directory",
            Self::DeleteTargetIsDirectory => "the path to delete is a directory",
            Self::DirectoryInTheWay => "a directory is in the way of the file",
            Self::FileInTheWayOfParent => "a file is in the way of its parent directory",
            Self::CaseAlias => "the path differs only in letter case from another one in the destination or the commit",
        }
    }
}

impl LayoutConflict {
    /// What the user can do instead, when there is something.
    pub fn hint(self) -> Option<&'static str> {
        // File mode writes through the disk's spelling and commits nothing.
        (self == Self::CaseAlias)
            .then_some("paste the files in file mode instead, or first rename the path to match the existing case")
    }
}

impl std::fmt::Display for LayoutConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.describe())
    }
}

/// Why a replay row cannot be compared as regular text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReplayPreviewUnavailable {
    Skipped,
    Symlink,
    Directory,
    Binary,
    TooLarge,
    /// The payload's own text for this row (or an earlier commit's text it
    /// starts from) is over the preview limit; the destination was not the
    /// problem.
    ContentTooLarge,
    Unreadable,
}

/// The bytes before a replay row. Payload references avoid duplicating text
/// in the plan (and in remote preview/check/apply messages).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReplayContentSource {
    Absent,
    Destination,
    Payload { commit_index: usize, file_index: usize },
    Unavailable(ReplayPreviewUnavailable),
}

impl Default for ReplayContentSource {
    fn default() -> Self {
        Self::Unavailable(ReplayPreviewUnavailable::Unreadable)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilePlan {
    pub path: String,
    pub old_path: Option<String>,
    pub change: FileChange,
    pub action: ReplayAction,
    /// The target exists now: a write overwrites, a delete removes it.
    pub existed: bool,
    /// A rename's old path exists once the earlier commits of the batch are
    /// replayed, so the preview can tell a real deletion from a no-op.
    pub old_existed: bool,
    pub not_copied: Option<NotCopiedReason>,
    pub skip_reason: Option<ReplaySkipReason>,
    pub layout_conflict: Option<LayoutConflict>,
    pub absolute_path: Option<PathBuf>,
    pub old_absolute_path: Option<PathBuf>,
    /// Display only; never changes overwrite consent or replay eligibility.
    #[serde(default)]
    pub before: ReplayContentSource,
    #[serde(default)]
    pub old_before: ReplayContentSource,
    /// Raw size of a verified non-text file this row writes; the preview
    /// shows "non-text file" and never its Base64.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub non_text_size: Option<u64>,
}

impl FilePlan {
    /// Destination paths whose on-disk state decides this file's replay: the target and a
    /// rename's old path, with their repo-relative spelling. Nothing for a NotCopied skip:
    /// the payload has no bytes, so no destination change can turn it into a write.
    pub(crate) fn freshness_targets(&self) -> impl Iterator<Item = (&PathBuf, &str)> + '_ {
        let not_copied = self.skip_reason == Some(ReplaySkipReason::NotCopied);
        let target = (!not_copied).then(|| self.absolute_path.as_ref().map(|p| (p, self.path.as_str()))).flatten();
        let old = (!not_copied).then(|| self.old_absolute_path.as_ref().zip(self.old_path.as_deref())).flatten();
        [target, old].into_iter().flatten()
    }

    /// A write onto a target that exists now: what the overwrite gate asks
    /// permission for (spec 4.3, D9). A file a layout conflict refuses is never
    /// written, so it never asks.
    pub fn overwrites_existing(&self) -> bool {
        self.layout_conflict.is_none() && self.action == ReplayAction::Write && self.existed
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitPlan {
    pub message: String,
    pub author_name: String,
    pub author_email: String,
    pub author_date: String,
    /// Index-aligned with the payload commit's `files`.
    pub files: Vec<FilePlan>,
}

impl CommitPlan {
    pub fn refused_by(&self) -> Option<LayoutConflict> {
        self.files.iter().find_map(|f| f.layout_conflict)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitReplayPlan {
    pub root: PathBuf,
    pub commits: Vec<CommitPlan>,
}

impl CommitReplayPlan {
    /// Display metadata can be absent on an older master. It never grants
    /// write permission, so compare only the actual replay operations when
    /// revalidating an Apply sent back by that master.
    pub fn same_operations(&self, other: &Self) -> bool {
        self.root == other.root
            && self.commits.len() == other.commits.len()
            && self.commits.iter().zip(&other.commits).all(|(a, b)| {
                (a.message.as_str(), a.author_name.as_str(), a.author_email.as_str(), a.author_date.as_str())
                    == (b.message.as_str(), b.author_name.as_str(), b.author_email.as_str(), b.author_date.as_str())
                    && a.files.len() == b.files.len()
                    && a.files.iter().zip(&b.files).all(|(a, b)| {
                        (
                            &a.path,
                            &a.old_path,
                            a.change,
                            a.action,
                            a.existed,
                            a.old_existed,
                            a.not_copied,
                            a.skip_reason,
                            a.layout_conflict,
                            &a.absolute_path,
                            &a.old_absolute_path,
                            a.non_text_size,
                        ) == (
                            &b.path,
                            &b.old_path,
                            b.change,
                            b.action,
                            b.existed,
                            b.old_existed,
                            b.not_copied,
                            b.skip_reason,
                            b.layout_conflict,
                            &b.absolute_path,
                            &b.old_absolute_path,
                            b.non_text_size,
                        )
                    })
            })
    }

    /// Owned buffer capacities, excluding this inline struct and allocator
    /// bookkeeping. Includes every replay path and repeated commit metadata.
    pub fn retained_heap_bytes(&self) -> usize {
        let mut bytes = self.root.capacity() + self.commits.capacity() * std::mem::size_of::<CommitPlan>();
        for commit in &self.commits {
            bytes = bytes
                .saturating_add(commit.message.capacity())
                .saturating_add(commit.author_name.capacity())
                .saturating_add(commit.author_email.capacity())
                .saturating_add(commit.author_date.capacity())
                .saturating_add(commit.files.capacity() * std::mem::size_of::<FilePlan>());
            for file in &commit.files {
                bytes = bytes
                    .saturating_add(file.path.capacity())
                    .saturating_add(file.old_path.as_ref().map_or(0, String::capacity))
                    .saturating_add(file.absolute_path.as_ref().map_or(0, PathBuf::capacity))
                    .saturating_add(file.old_absolute_path.as_ref().map_or(0, PathBuf::capacity));
            }
        }
        bytes
    }

    /// The distinct target paths a replay would overwrite: a path that several
    /// commits write counts once (the CLI's `--overwrite` gate and its dry-run
    /// warning count these).
    pub fn existing_writes(&self) -> std::collections::BTreeSet<&str> {
        self.commits
            .iter()
            .flat_map(|c| &c.files)
            .filter(|f| f.overwrites_existing())
            .map(|f| f.path.as_str())
            .collect()
    }
}

/// A repo-relative path that passes the restore path rules. Anything the
/// resolver would rewrite (absolute, root-labelled, `./`) is refused: git
/// only ever produces plain relative paths.
///
/// A parent the batch's earlier commits already replaced (see
/// [`PlannedLayout::replaced`]) is no longer the symlink the disk may still
/// show. Known limit: the containment and Git directory checks below still
/// resolve the real disk, so a path under a deleted link into the repo's own
/// `.git` is previewed as unsafe although Apply, which finds the link gone,
/// writes it.
fn target(root: &Path, path: &str, layout: &PlannedLayout) -> Option<PathBuf> {
    // Like git ("beyond a symbolic link"), refuse paths whose parent
    // directories go through a symlink: containment alone would let the
    // write or delete land on another tracked path.
    let mut dir = root.to_path_buf();
    let parents = path.split('/').collect::<Vec<_>>();
    for segment in &parents[..parents.len().saturating_sub(1)] {
        dir.push(segment);
        if !layout.replaced(&dir) && is_symlink(&dir) {
            return None;
        }
    }
    resolve_write_target(&[root], path)
        .ok()
        .filter(|t| t.relative_path == path)
        .map(|t| t.absolute_path)
        .filter(|abs| !unsafe_replay_target(root, abs))
}

fn plan_file(root: &Path, f: &CommitFile, layout: &PlannedLayout) -> FilePlan {
    let mut plan = FilePlan {
        path: f.path.clone(),
        old_path: f.old_path.clone(),
        change: f.change,
        action: ReplayAction::Skip,
        existed: false,
        old_existed: false,
        not_copied: f.not_copied,
        skip_reason: None,
        layout_conflict: None,
        absolute_path: None,
        old_absolute_path: None,
        before: ReplayContentSource::default(),
        old_before: ReplayContentSource::default(),
        non_text_size: None,
    };
    let deleted = f.change == FileChange::Deleted;
    // A deletion needs no content. Payloads from before this rule marked a deleted non-text
    // file as not copied; the replay still deletes it.
    if deleted && matches!(f.not_copied, Some(NotCopiedReason::Binary | NotCopiedReason::NonUtf8)) {
        plan.not_copied = None;
    }
    // The bytes are verified before anything is planned as writable.
    if let Some(nt) = f.non_text.as_ref().filter(|_| !deleted) {
        if nt.decode().is_err() {
            // The corrupt entry is the reason; the copy side's Binary note must not outrank it.
            plan.not_copied = None;
            plan.skip_reason = Some(ReplaySkipReason::CorruptNonText);
            return plan;
        }
        plan.not_copied = None;
        plan.non_text_size = Some(nt.size);
    }
    // A rename of a non-text file copied without its bytes (Exclude, or a copy from before this rule) moves
    // the file the destination already has at the old path: the replay reads it before the old path goes.
    let moved_size = moved_non_text_size(root, f, layout);
    if let Some(size) = moved_size {
        plan.not_copied = None;
        plan.non_text_size = Some(size);
    }
    let non_text = plan.non_text_size.is_some();
    if !deleted && !non_text && f.content.is_none() && plan.not_copied.is_none() {
        plan.not_copied = Some(NotCopiedReason::Unreadable);
    }
    if plan.not_copied.is_some() {
        plan.skip_reason = Some(ReplaySkipReason::NotCopied);
        return plan;
    }
    let old = f.old_path.as_deref().map(|p| target(root, p, layout));
    let (Some(abs), None | Some(Some(_))) = (target(root, &f.path, layout), &old) else {
        plan.skip_reason = Some(ReplaySkipReason::UnsafePath);
        return plan;
    };
    // A symlink is replaced, not written through: its target is irrelevant.
    // Keep the path on a non-UTF-8 skip so freshness can see that exact file
    // without inventing a second planner. An earlier commit of the batch may
    // have deleted a symlink or non-UTF-8 file at this path or above it (its
    // case-only alias included), so only a path the layout did not replace is
    // checked on disk.
    // A hard link needs no check of its own: the write replaces this entry,
    // never the shared file (see `fsutil::write_text_file`).
    // Raw bytes have no encoding to preserve: the non-UTF-8 guard is for text.
    if !deleted && !non_text && !layout.replaced(&abs) && !is_symlink(&abs) && must_not_overwrite(&abs) {
        plan.skip_reason = Some(ReplaySkipReason::NonUtf8Target);
        plan.existed = abs.exists();
        plan.absolute_path = Some(abs);
        return plan;
    }
    plan.action = if deleted { ReplayAction::Delete } else { ReplayAction::Write };
    // A delete asks the simulated layout (an earlier commit of the batch may
    // have added or removed the file). A write keeps the real disk: overwrite
    // consent protects a file that exists before the replay starts. A file
    // the disk shows only through a symlink parent an earlier commit deletes
    // is that link's target, which the write never reaches.
    plan.existed = if deleted {
        layout.exists(&abs)
    } else {
        abs.exists() && !(layout.shadowed(&abs) && beyond_symlink(root, &abs))
    };
    plan.absolute_path = Some(abs);
    plan.old_absolute_path = old.flatten();
    plan.old_existed = plan.old_absolute_path.as_deref().is_some_and(|o| layout.exists(o));
    plan.before = layout.content_source(plan.absolute_path.as_deref().unwrap());
    plan.old_before =
        plan.old_absolute_path.as_deref().map(|p| layout.content_source(p)).unwrap_or(ReplayContentSource::Absent);
    plan
}

/// The size of the file a bytes-less rename of a non-text file would move, when the destination has it as a
/// regular file at the old path.
fn moved_non_text_size(root: &Path, f: &CommitFile, layout: &PlannedLayout) -> Option<u64> {
    let bytes_less = f.change == FileChange::Renamed
        && f.content.is_none()
        && f.non_text.is_none()
        && matches!(f.not_copied, Some(NotCopiedReason::Binary | NotCopiedReason::NonUtf8));
    if !bytes_less {
        return None;
    }
    let old = target(root, f.old_path.as_deref()?, layout)?;
    if !layout.exists(&old) {
        return None;
    }
    // A file an earlier commit of the batch wrote or moved only exists in the layout: its size comes from
    // there, never from the disk (which has nothing, or an unrelated file, at that path).
    if layout.get(&old).is_some() || layout.shadowed(&old) {
        return layout.non_text_size(&old);
    }
    if is_symlink(&old) {
        return None;
    }
    fs::metadata(&old).ok().filter(|m| m.is_file()).map(|m| m.len())
}

/// Whether a directory between `root` and `abs` is a symlink on disk.
fn beyond_symlink(root: &Path, abs: &Path) -> bool {
    abs.ancestors().skip(1).take_while(|a| *a != root && a.starts_with(root)).any(is_symlink)
}

fn plan_commit(root: &Path, c: &CommitRecord, layout: &PlannedLayout) -> CommitPlan {
    CommitPlan {
        message: c.message.clone(),
        author_name: c.author_name.clone(),
        author_email: c.author_email.clone(),
        author_date: c.author_date.clone(),
        files: c.files.iter().map(|f| plan_file(root, f, layout)).collect(),
    }
}

/// What a path holds once the earlier commits of a batch are replayed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Node {
    File,
    Dir,
    Absent,
}

/// The on-disk tree seen through the effects of the commits planned so far:
/// a path answers from `overrides` first and from `fs::symlink_metadata`
/// otherwise. Empty, it is the plain disk (what `replay_commit` plans against).
///
/// Only the layout is simulated. Symlink checks in `target` and
/// `must_not_overwrite` stay on the real disk, except for a path the layout
/// [`replaced`](Self::replaced): a payload creates no symlinks, but an earlier
/// commit can delete one, and what is left there is then a regular file
/// or nothing. A non-text row writes non-UTF-8 bytes, so a later commit
/// that rewrites the path as text must see it as replaced too.
///
/// A path an earlier commit deleted or wrote as a file is `cut`: whatever the
/// disk shows below it (the old symlink's target included) is gone, so its
/// descendants answer from `overrides` alone, even once a later write makes
/// it a directory again.
///
/// On a case-insensitive filesystem (probed once, at the root) keys fold
/// case as the disk does, so `newdir` finds what an earlier commit did to
/// `NEWDIR`.
#[derive(Debug, Default)]
struct PlannedLayout {
    /// Fold keys to lower case, as `transfer`'s D10 collision check does.
    fold_case: bool,
    overrides: std::collections::HashMap<PathBuf, Node>,
    /// Bytes of a virtual file come from an earlier payload entry. Initial
    /// disk contents remain lazy reads; never duplicate payload text here.
    contents: std::collections::HashMap<PathBuf, ReplayContentSource>,
    /// Raw size of a virtual file an earlier commit wrote as non-text.
    non_text_sizes: std::collections::HashMap<PathBuf, u64>,
    /// The non-absent overrides, by parent key: child key to the path as
    /// first spelled.
    added: std::collections::HashMap<PathBuf, std::collections::HashMap<PathBuf, PathBuf>>,
    /// Keys of paths whose disk contents an earlier commit removed.
    cut: std::collections::HashSet<PathBuf>,
    /// The index's spellings, read only when `fold_case`.
    tracked: TrackedSpellings,
    /// Keys of paths an earlier commit of this replay run wrote to the disk.
    /// A later commit's layout is rebuilt from the disk, so these stand in
    /// for the overrides `plan_commit_replay` carried over.
    written: std::collections::HashSet<PathBuf>,
}

fn folds_case(git: &Git) -> bool {
    let fold_case = crate::transfer::fs_is_case_insensitive(git.root());
    #[cfg(test)]
    let fold_case = fold_case || tests::FORCE_FOLD_CASE.get();
    fold_case
}

fn fold_key(fold_case: bool, path: &Path) -> PathBuf {
    if fold_case { PathBuf::from(path.to_string_lossy().to_lowercase()) } else { path.to_path_buf() }
}

impl PlannedLayout {
    /// A layout for planning or replaying in `git`'s worktree.
    fn new(git: &Git, opts: &RunOptions) -> Result<Self, GitError> {
        let fold_case = folds_case(git);
        Ok(Self {
            fold_case,
            tracked: if fold_case { TrackedSpellings::read(git, opts)? } else { TrackedSpellings::default() },
            ..Self::default()
        })
    }

    fn key(&self, path: &Path) -> PathBuf {
        fold_key(self.fold_case, path)
    }

    fn get(&self, path: &Path) -> Option<Node> {
        if self.overrides.is_empty() {
            return None;
        }
        self.overrides.get(&self.key(path)).copied()
    }

    /// Whether an ancestor of `path` is cut, so the disk below it is gone.
    fn shadowed(&self, path: &Path) -> bool {
        !self.cut.is_empty() && self.key(path).ancestors().skip(1).any(|a| self.cut.contains(a))
    }

    /// Whether the disk no longer decides what `path` is: an earlier commit
    /// changed it, or removed what the disk shows above it.
    fn replaced(&self, path: &Path) -> bool {
        self.get(path).is_some() || self.shadowed(path) || self.written.contains(&self.key(path))
    }

    /// Whether the disk's entries inside `dir` are still there.
    fn disk_children_live(&self, dir: &Path) -> bool {
        self.cut.is_empty() || !(self.cut.contains(&self.key(dir)) || self.shadowed(dir))
    }

    fn node(&self, path: &Path) -> Node {
        if let Some(n) = self.get(path) {
            return n;
        }
        if self.shadowed(path) {
            return Node::Absent;
        }
        match fs::symlink_metadata(path) {
            Ok(m) if m.is_dir() => Node::Dir,
            Ok(_) => Node::File,
            Err(_) => Node::Absent,
        }
    }

    fn content_source(&self, path: &Path) -> ReplayContentSource {
        use ReplayContentSource as Source;
        use ReplayPreviewUnavailable as Why;
        match self.get(path) {
            Some(Node::Absent) => return Source::Absent,
            // A directory has no file bytes. Only a write whose commit
            // removes its children is eligible; conflicting rows are refused.
            Some(Node::Dir) => return Source::Absent,
            Some(Node::File) => return self.contents.get(&self.key(path)).copied().unwrap_or_default(),
            None => {}
        }
        if self.shadowed(path) {
            return Source::Absent;
        }
        match fs::symlink_metadata(path) {
            Ok(m) if m.file_type().is_symlink() => Source::Unavailable(Why::Symlink),
            Ok(m) if m.is_file() => Source::Destination,
            Ok(m) if m.is_dir() => Source::Absent,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {
                Source::Absent
            }
            _ => Source::Unavailable(Why::Unreadable),
        }
    }

    fn is_dir(&self, path: &Path) -> bool {
        self.node(path) == Node::Dir
    }

    /// The size of a virtual file an earlier commit wrote as non-text.
    fn non_text_size(&self, path: &Path) -> Option<u64> {
        match self.get(path) {
            Some(Node::File) => self.non_text_sizes.get(&self.key(path)).copied(),
            _ => None,
        }
    }

    /// Like `Path::exists`: a symlink counts by its target on disk.
    fn exists(&self, path: &Path) -> bool {
        match self.get(path) {
            Some(n) => n != Node::Absent,
            None => !self.shadowed(path) && path.exists(),
        }
    }

    fn set(&mut self, path: &Path, node: Node) {
        let key = self.key(path);
        self.contents.remove(&key);
        self.non_text_sizes.remove(&key);
        if node != Node::Dir {
            self.cut.insert(key.clone());
        }
        self.overrides.insert(key.clone(), node);
        let Some(parent) = key.parent().map(Path::to_path_buf) else {
            return;
        };
        if node == Node::Absent {
            if let Some(set) = self.added.get_mut(&parent) {
                set.remove(&key);
            }
        } else {
            self.added.entry(parent).or_default().entry(key).or_insert_with(|| path.to_path_buf());
        }
    }

    /// The entries of `dir`: disk entries minus those overridden as absent,
    /// plus overridden entries directly inside it.
    fn children(&self, dir: &Path) -> Vec<(PathBuf, Node)> {
        let mut out: std::collections::HashMap<PathBuf, (PathBuf, Node)> = std::collections::HashMap::new();
        let entries = self.disk_children_live(dir).then(|| fs::read_dir(dir));
        if let Some(Ok(entries)) = entries {
            for entry in entries {
                let Ok(entry) = entry else {
                    // An unreadable entry counts as a live file nobody deletes,
                    // so `dir` is never taken for empty.
                    let path = dir.join("<unreadable entry>");
                    out.insert(self.key(&path), (path, Node::File));
                    continue;
                };
                let node = match entry.file_type() {
                    Ok(t) if t.is_dir() => Node::Dir,
                    _ => Node::File,
                };
                out.insert(self.key(&entry.path()), (entry.path(), node));
            }
        }
        out.retain(|key, _| self.overrides.get(key) != Some(&Node::Absent));
        for (key, path) in self.added.get(&self.key(dir)).into_iter().flatten() {
            out.insert(key.clone(), (path.clone(), self.overrides[key]));
        }
        out.into_values().collect()
    }

    /// Whether `dir` still holds an entry. Stops at the first live one.
    fn has_children(&self, dir: &Path) -> bool {
        if self.added.get(&self.key(dir)).is_some_and(|set| !set.is_empty()) {
            return true;
        }
        if !self.disk_children_live(dir) {
            return false;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return false;
        };
        entries.into_iter().any(|entry| match entry {
            Ok(entry) => self.get(&entry.path()) != Some(Node::Absent),
            Err(_) => true,
        })
    }

    /// Records what replaying `files` leaves behind, in replay's order:
    /// deletions (a rename's old path included) first, removing the parents
    /// they empty, then the writes with their parent directories.
    fn apply(&mut self, root: &Path, files: &[FilePlan], commit_index: usize) {
        let live = files.iter().filter(|f| f.action != ReplayAction::Skip);
        // All files go first and the emptied parents are walked afterwards:
        // the final set does not depend on the order, and each directory is
        // read once per walk instead of once per removed file.
        let mut parents = Vec::new();
        for f in live.clone() {
            let del = (f.action == ReplayAction::Delete).then_some(f.absolute_path.as_deref()).flatten();
            for abs in f.old_absolute_path.as_deref().into_iter().chain(del) {
                if self.node(abs) == Node::File {
                    self.set(abs, Node::Absent);
                    parents.extend(abs.parent());
                }
            }
            let del = (f.action == ReplayAction::Delete).then_some(&f.path);
            for rel in f.old_path.iter().chain(del) {
                self.tracked.remove(rel);
            }
        }
        parents.sort_unstable();
        parents.dedup();
        for parent in parents {
            self.prune_empty(root, parent);
        }
        for (file_index, f) in files.iter().enumerate().filter(|(_, f)| f.action == ReplayAction::Write) {
            let Some(abs) = f.absolute_path.as_deref() else {
                continue;
            };
            self.tracked.insert(&f.path);
            self.set(abs, Node::File);
            // A non-text write is never shown as text to a later row.
            let source = if f.non_text_size.is_some() {
                ReplayContentSource::Unavailable(ReplayPreviewUnavailable::Binary)
            } else {
                ReplayContentSource::Payload { commit_index, file_index }
            };
            self.contents.insert(self.key(abs), source);
            if let Some(size) = f.non_text_size {
                self.non_text_sizes.insert(self.key(abs), size);
            }
            for a in abs.ancestors().skip(1) {
                if a == root || !a.starts_with(root) {
                    break;
                }
                self.set(a, Node::Dir);
            }
        }
    }

    /// Mirrors `delete`: a removed file walks up, dropping each parent it
    /// leaves empty; the root stays.
    fn prune_empty(&mut self, root: &Path, from: &Path) {
        let mut dir = Some(from);
        while let Some(d) = dir.filter(|d| *d != root && d.starts_with(root)) {
            if self.node(d) != Node::Dir || self.has_children(d) {
                break;
            }
            self.set(d, Node::Absent);
            dir = d.parent();
        }
    }
}

/// The index's paths and their folders by case-folded spelling, each
/// spelling with the number of tracked files at or below it.
#[derive(Debug, Default)]
struct TrackedSpellings(std::collections::HashMap<String, std::collections::HashMap<String, usize>>);

impl TrackedSpellings {
    /// Read the complete index: a partial or failed read cannot safely rule
    /// out a case alias. Keep the caller's deadline, queue and cancel token.
    fn read(git: &Git, opts: &RunOptions) -> Result<Self, GitError> {
        let opts = RunOptions { overflow: Overflow::Error, ..opts.clone() };
        let list = git.run_with(&["ls-files", "-z"], &opts)?;
        let mut out = Self::default();
        for path in list.stdout.split(|&b| b == 0).filter(|p| !p.is_empty()) {
            out.insert(&String::from_utf8_lossy(path));
        }
        Ok(out)
    }

    /// `rel` and each folder above it, shortest first.
    fn prefixes(rel: &str) -> impl Iterator<Item = &str> {
        rel.match_indices('/').map(|(i, _)| &rel[..i]).chain(std::iter::once(rel))
    }

    fn has(&self, rel: &str) -> bool {
        self.0.get(&rel.to_lowercase()).is_some_and(|s| s.contains_key(rel))
    }

    fn insert(&mut self, rel: &str) {
        if self.has(rel) {
            return;
        }
        for p in Self::prefixes(rel) {
            *self.0.entry(p.to_lowercase()).or_default().entry(p.to_string()).or_default() += 1;
        }
    }

    fn remove(&mut self, rel: &str) {
        if !self.has(rel) {
            return;
        }
        for p in Self::prefixes(rel) {
            let key = p.to_lowercase();
            let Some(set) = self.0.get_mut(&key) else {
                continue;
            };
            if let Some(n) = set.get_mut(p) {
                *n -= 1;
                if *n == 0 {
                    set.remove(p);
                }
            }
            if set.is_empty() {
                self.0.remove(&key);
            }
        }
    }

    /// Whether the index holds `rel` or a folder of it under another case
    /// only.
    fn aliases(&self, rel: &str) -> bool {
        Self::prefixes(rel).any(|p| self.0.get(&p.to_lowercase()).is_some_and(|set| !set.contains_key(p)))
    }
}

// Count real key comparisons in the scaling regression test.
#[derive(Eq)]
struct CaseSpelling(PathBuf);

impl std::hash::Hash for CaseSpelling {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl PartialEq for CaseSpelling {
    fn eq(&self, other: &Self) -> bool {
        #[cfg(test)]
        tests::CASE_ALIAS_COMPARISONS.update(|n| n + 1);
        self.0 == other.0
    }
}

struct CaseChildren {
    exact: std::collections::HashSet<CaseSpelling>,
    folded: std::collections::HashSet<CaseSpelling>,
}

impl CaseChildren {
    fn read(layout: &PlannedLayout, parent: &Path) -> Self {
        let mut out = Self { exact: Default::default(), folded: Default::default() };
        for (path, _) in layout.children(parent) {
            out.folded.insert(CaseSpelling(layout.key(&path)));
            out.exact.insert(CaseSpelling(path));
        }
        out
    }

    fn aliases(&self, path: &Path, key: PathBuf) -> bool {
        !self.exact.contains(&CaseSpelling(path.to_path_buf())) && self.folded.contains(&CaseSpelling(key))
    }
}

/// Whether `abs` (repo-relative `rel`) or one of its folders differs only in
/// case from an entry on disk or in the index, as the batch's earlier commits
/// left them. An entry spelled exactly as `rel` wins. This commit's own
/// deletions do not clear an alias: `commit --only` given both spellings
/// leaves a case rename staged and uncommitted. Only asked on a
/// case-insensitive filesystem.
fn case_alias(
    root: &Path,
    abs: &Path,
    rel: &str,
    layout: &PlannedLayout,
    children: &mut std::collections::HashMap<PathBuf, CaseChildren>,
) -> bool {
    let on_disk = abs
        .ancestors()
        .take_while(|a| *a != root && a.starts_with(root))
        .filter(|a| layout.node(a) != Node::Absent)
        .any(|a| {
            let Some(parent) = a.parent() else {
                return false;
            };
            let entries = children.entry(parent.to_path_buf()).or_insert_with(|| CaseChildren::read(layout, parent));
            entries.aliases(a, layout.key(a))
        });
    on_disk || layout.tracked.aliases(rel)
}

/// Planned writes and deletes the layout would make fail halfway
/// through a commit, as `(file index, reason)`: a directory where a file is
/// deleted, a directory where a file is written (unless this commit's own
/// deletions empty it, as `delete` removes emptied parents), or a file where
/// a write needs a directory (unless this commit deletes that file), or, on
/// a case-insensitive filesystem, a path whose spelling differs only in case
/// from another path of this commit or from a [`case_alias`].
fn layout_conflicts(root: &Path, files: &[FilePlan], layout: &PlannedLayout) -> Vec<(usize, LayoutConflict)> {
    let mut deleted = std::collections::HashSet::new();
    for f in files.iter().filter(|f| f.action != ReplayAction::Skip) {
        deleted.extend(f.old_absolute_path.as_deref());
        if f.action == ReplayAction::Delete {
            deleted.extend(f.absolute_path.as_deref());
        }
    }
    // Whether deleting `deleted` leaves `dir` empty and so removed. An empty
    // directory is never on the upward walk, so it stays.
    fn emptied(dir: &Path, deleted: &std::collections::HashSet<&Path>, layout: &PlannedLayout) -> bool {
        let children = layout.children(dir);
        !children.is_empty()
            && children.iter().all(|(path, node)| match node {
                Node::Dir => emptied(path, deleted, layout),
                _ => deleted.contains(path.as_path()),
            })
    }
    let mut children = std::collections::HashMap::new();
    // This commit's own spellings: two that differ only in case are one
    // entry on disk and two in `commit --only`.
    let mut spellings: std::collections::HashMap<String, std::collections::HashSet<&str>> =
        std::collections::HashMap::new();
    if layout.fold_case {
        for f in files.iter().filter(|f| f.action != ReplayAction::Skip) {
            for rel in std::iter::once(&f.path).chain(&f.old_path) {
                for p in TrackedSpellings::prefixes(rel) {
                    spellings.entry(p.to_lowercase()).or_default().insert(p);
                }
            }
        }
    }
    let mut out = Vec::new();
    for (i, f) in files.iter().enumerate() {
        let Some(abs) = f.absolute_path.as_deref() else {
            continue;
        };
        let old = f.old_absolute_path.as_deref().filter(|o| layout.is_dir(o));
        let conflict = match f.action {
            ReplayAction::Skip => None,
            _ if old.is_some() => Some(LayoutConflict::RenamedFromIsDirectory),
            ReplayAction::Delete => layout.is_dir(abs).then_some(LayoutConflict::DeleteTargetIsDirectory),
            ReplayAction::Write if layout.is_dir(abs) => {
                (!emptied(abs, &deleted, layout)).then_some(LayoutConflict::DirectoryInTheWay)
            }
            ReplayAction::Write => abs
                .ancestors()
                .skip(1)
                .take_while(|a| *a != root && a.starts_with(root))
                .find(|a| layout.node(a) == Node::File && !deleted.contains(a))
                .map(|_| LayoutConflict::FileInTheWayOfParent),
        };
        let conflict = conflict.or_else(|| {
            let old = f.old_absolute_path.as_deref().zip(f.old_path.as_deref());
            let alias = layout.fold_case
                && f.action != ReplayAction::Skip
                && std::iter::once((abs, f.path.as_str())).chain(old).any(|(abs, rel)| {
                    TrackedSpellings::prefixes(rel)
                        .any(|p| spellings.get(&p.to_lowercase()).is_some_and(|s| s.len() > 1))
                        || case_alias(root, abs, rel, layout, &mut children)
                });
            alias.then_some(LayoutConflict::CaseAlias)
        });
        if let Some(reason) = conflict {
            out.push((i, reason));
        }
    }
    out
}

/// Marks [`layout_conflicts`] as unsafe skips, until skipping one (and so
/// not deleting its paths) uncovers no new conflict.
///
/// `layout` already holds the effects of the batch's earlier commits, so a
/// blocker an earlier commit removes or creates is seen as replay will see it.
fn skip_layout_conflicts(root: &Path, files: &mut [FilePlan], layout: &PlannedLayout) {
    loop {
        let conflicts = layout_conflicts(root, files, layout);
        if conflicts.is_empty() {
            return;
        }
        for (i, conflict) in conflicts {
            files[i].action = ReplayAction::Skip;
            files[i].skip_reason = Some(ReplaySkipReason::UnsafePath);
            files[i].layout_conflict = Some(conflict);
        }
    }
}

/// Preview: what replaying `payload` onto the current disk state would do via
/// [`crate::transfer::CommitReplayPreview::apply`].
pub fn plan_commit_replay(git: &Git, payload: &CommitsPayload) -> CommitReplayPlan {
    plan_commit_replay_with(git, payload, &RunOptions::default())
        .expect("replay planning with default options has no cancel token")
}

/// [`plan_commit_replay`] that polls `opts` before each commit and file.
///
/// Each file still goes through the same `plan_file` rules. Encoding
/// classification streams the target in constant-size chunks
/// ([`crate::fsutil::must_not_overwrite`]); that call cannot be interrupted.
/// The token is checked before the next file.
pub fn plan_commit_replay_with(
    git: &Git,
    payload: &CommitsPayload,
    opts: &RunOptions,
) -> Result<CommitReplayPlan, CommitError> {
    plan_commit_replay_in(git, git.root(), payload, opts)
}

/// [`plan_commit_replay_with`] with the replay's write scope: only
/// `scope`'s targets may be written or deleted. A whole-repository replay
/// passes the repository root. A write or delete (a rename's old path
/// included) outside `scope` is refused before anything is planned as
/// writable.
pub fn plan_commit_replay_in(
    git: &Git,
    scope: &Path,
    payload: &CommitsPayload,
    opts: &RunOptions,
) -> Result<CommitReplayPlan, CommitError> {
    refuse_if_cancelled(opts, "replay-plan")?;
    let root = git.root().to_path_buf();
    let mut commits = Vec::new();
    // Each commit is planned after the earlier ones, as replay writes them.
    let mut layout = PlannedLayout::new(git, opts)?;
    for (commit_index, commit) in payload.commits.iter().enumerate() {
        refuse_if_cancelled(opts, "replay-plan")?;
        let mut files = Vec::new();
        for file in &commit.files {
            refuse_if_cancelled(opts, "replay-plan")?;
            files.push(plan_file(&root, file, &layout));
        }
        skip_layout_conflicts(&root, &mut files, &layout);
        let plan = CommitPlan {
            message: commit.message.clone(),
            author_name: commit.author_name.clone(),
            author_email: commit.author_email.clone(),
            author_date: commit.author_date.clone(),
            files,
        };
        // A refused commit writes nothing, and replay stops there.
        if plan.refused_by().is_none() {
            layout.apply(&root, &plan.files, commit_index);
        }
        commits.push(plan);
    }
    refuse_if_cancelled(opts, "replay-plan")?;
    let plan = CommitReplayPlan { commits, root };
    for commit in &plan.commits {
        for f in &commit.files {
            for abs in f.old_absolute_path.iter().chain(f.absolute_path.iter()) {
                if unsafe_replay_target(scope, abs) {
                    return Err(CommitError::OutsideScope { path: f.path.clone(), scope: scope.to_path_buf() });
                }
            }
        }
    }
    Ok(plan)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayFailure {
    /// Index into the payload's commits.
    pub index: usize,
    pub message: String,
    pub error: String,
    pub layout_conflict: Option<LayoutConflict>,
    pub conflict_path: Option<String>,
    /// `<path>: <reason>` for each file of this commit whose earlier state could not be put back. Empty: the
    /// commit left nothing behind.
    #[serde(default)]
    pub not_restored: Vec<String>,
}

/// A commit the replay did not create because every one of its file changes was refused or skipped: an empty
/// commit would record nothing of what the source commit did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayNotCreated {
    /// Index into the payload's commits.
    pub index: usize,
    pub message: String,
    /// Why its first file change was refused or skipped.
    pub reason: ReplaySkipReason,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayResult {
    /// New commit OIDs, in replay order. Never rolled back.
    pub created: Vec<String>,
    /// Commits that were not created (see [`ReplayNotCreated`]); the replay went on with the next one.
    #[serde(default)]
    pub not_created: Vec<ReplayNotCreated>,
    /// The commit replay stopped at, if any.
    pub failure: Option<ReplayFailure>,
}

pub(crate) struct ReplaySession {
    no_hooks: NoHooks,
    /// The write scope: every target is held to it, as the preview was.
    scope: PathBuf,
    _guards: Vec<crate::workspace::HeavyGuard>,
}

impl ReplaySession {
    /// The worktree's write lock for a replay. `WorktreeBusy` means another
    /// paste holds it; callers refuse that outright rather than as a
    /// failed commit.
    #[cfg(test)]
    pub(crate) fn lock(git: &Git, opts: &RunOptions) -> Result<crate::workspace::HeavyGuard, GitError> {
        RepoIdentity::resolve(git, opts).and_then(|id| lock_heavy(&id))
    }

    /// What the old replay returned when it could not start: failure at
    /// index 0, or none for an empty payload.
    pub(crate) fn refused(payload: &CommitsPayload, error: String) -> ReplayResult {
        ReplayResult {
            created: Vec::new(),
            not_created: Vec::new(),
            failure: payload.commits.first().map(|c| ReplayFailure {
                index: 0,
                message: c.message.clone(),
                error,
                layout_conflict: None,
                conflict_path: None,
                not_restored: Vec::new(),
            }),
        }
    }

    /// Empty hooks dir under the held write lock, taken before any write,
    /// with the replay's write scope ([`plan_commit_replay_in`]). Err is
    /// the ReplayResult the old replay returned for that failure.
    pub(crate) fn begin_in(
        scope: &Path,
        payload: &CommitsPayload,
        _guards: Vec<crate::workspace::HeavyGuard>,
    ) -> Result<Self, Box<ReplayResult>> {
        let no_hooks = match NoHooks::create() {
            Ok(h) => h,
            Err(e) => {
                return Err(Box::new(Self::refused(payload, format!("cannot create an empty hooks directory: {e}"))));
            }
        };
        Ok(Self { no_hooks, scope: scope.to_path_buf(), _guards })
    }

    /// Replays every commit; never polls cancellation. `plan` and `preview` are what the user was shown, checked
    /// by the caller under the lock; `after_commit` sees each new commit before the next one starts.
    pub(crate) fn run(
        &self,
        git: &Git,
        payload: &CommitsPayload,
        plan: &CommitReplayPlan,
        preview: &DestinationFreshnessSnapshot,
        after_commit: &mut dyn FnMut(&str),
    ) -> ReplayResult {
        let mut result = ReplayResult::default();
        let failure = |index: usize, err: ReplayCommitError| ReplayFailure {
            index,
            message: payload.commits[index].message.clone(),
            error: err.error,
            layout_conflict: err.layout_conflict,
            conflict_path: err.conflict_path,
            not_restored: err.not_restored,
        };
        if payload.commits.is_empty() {
            return result;
        }
        let mut expected = match Expected::new(git, preview) {
            Ok(expected) => expected,
            Err(e) => return Self::refused(payload, e.to_string()),
        };
        if let Some((index, error)) = cannot_commit(git, plan, expected.git_dirs.as_ref()) {
            result.failure = Some(failure(index, error.into()));
            return result;
        }
        let mut written = HashSet::new();
        for (index, commit) in payload.commits.iter().enumerate() {
            let shown = &plan.commits[index];
            match replay_commit(git, &self.scope, commit, shown, &self.no_hooks.config, &mut written, &mut expected) {
                Ok(ReplayOutcome::Created(sha)) => {
                    after_commit(&sha);
                    result.created.push(sha);
                }
                Ok(ReplayOutcome::NotCreated(reason)) => {
                    result.not_created.push(ReplayNotCreated { index, message: commit.message.clone(), reason });
                }
                Err(err) => {
                    result.failure = Some(failure(index, err));
                    break;
                }
            }
        }
        result
    }
}

/// What every commit of the batch would fail on, found before anything is written: the first commit
/// concerned and why.
fn cannot_commit(git: &Git, plan: &CommitReplayPlan, git_dirs: Option<&(PathBuf, PathBuf)>) -> Option<(usize, String)> {
    match git.run(&["var", "GIT_COMMITTER_IDENT"]) {
        Ok(_) => {}
        Err(GitError::Failed { .. }) => return Some((0, "Git has no user name and email to commit with".into())),
        Err(e) => return Some((0, e.to_string())),
    }
    // Git adds no change to a skip-worktree path, and leaves out its removal without a word.
    let listed = match git.run(&["ls-files", "-t", "-z"]) {
        Ok(listed) => listed,
        Err(e) => return Some((0, e.to_string())),
    };
    let left_out: HashSet<&[u8]> = listed.split(|&b| b == 0).filter_map(|r| r.strip_prefix(b"S ")).collect();
    let rows = || {
        let files = plan.commits.iter().enumerate().flat_map(|(i, c)| c.files.iter().map(move |f| (i, f)));
        files.filter(|(_, f)| f.action != ReplayAction::Skip)
    };
    // New paths are in no index. Git before 2.41 has no check-rules: there `git add` refuses the path and the
    // commit is undone.
    let sparse =
        || git.run(&["config", "--type=bool", "--get", "core.sparseCheckout"]).is_ok_and(|v| v.starts_with(b"true"));
    let mut inside = None;
    if git_dirs.is_none_or(|(own, _)| own.join("info/sparse-checkout").exists()) && sparse() {
        let mut paths = Vec::new();
        for (_, f) in rows().filter(|(_, f)| f.action == ReplayAction::Write) {
            paths.extend_from_slice(f.path.as_bytes());
            paths.push(0);
        }
        let mut cmd = git.command();
        cmd.args(["sparse-checkout", "check-rules", "-z"]);
        inside = git.exec(cmd, "sparse-checkout check-rules", Some(&paths), &RunOptions::default()).ok();
    }
    let inside: Option<HashSet<&[u8]>> = inside.as_ref().map(|out| out.stdout.split(|&b| b == 0).collect());
    rows().find_map(|(i, f)| {
        let outside = |p: &&String| left_out.contains(p.as_bytes());
        let new_outside =
            f.action == ReplayAction::Write && inside.as_ref().is_some_and(|s| !s.contains(f.path.as_bytes()));
        let path = if new_outside {
            &f.path
        } else {
            [Some(&f.path), f.old_path.as_ref()].into_iter().flatten().find(outside)?
        };
        Some((i, format!("{path}: Outside the sparse checkout of this repository, or marked skip-worktree")))
    })
}

/// What the paths of the batch hold as long as only this replay writes them: the preview's state, then what
/// each commit left.
struct Expected {
    fold_case: bool,
    /// Content by [`fold_key`]; a path without a file has no entry.
    disk: HashMap<PathBuf, [u8; 32]>,
    /// What the user had staged before the first commit, by path.
    staged: HashMap<String, String>,
    /// Paths committed by this replay: nothing is staged for them.
    committed: HashSet<String>,
    head: Option<String>,
    /// `head`, or the empty tree while there is none.
    tree: String,
    /// The Git directory and the one linked worktrees share; `None` when Git's answer cannot be read.
    git_dirs: Option<(PathBuf, PathBuf)>,
}

impl Expected {
    fn new(git: &Git, preview: &DestinationFreshnessSnapshot) -> Result<Self, GitError> {
        let fold_case = folds_case(git);
        let disk = preview
            .target_files
            .iter()
            .filter_map(|(path, t)| Some((fold_key(fold_case, path), t.file_state.as_ref()?.content_hash)))
            .collect();
        let dirs = git.run(&["rev-parse", "--path-format=absolute", "--git-dir", "--git-common-dir"])?;
        let git_dirs = match String::from_utf8_lossy(&dirs).lines().collect::<Vec<_>>()[..] {
            [own, common] => Some((PathBuf::from(own), PathBuf::from(common))),
            _ => None,
        };
        let head = match head_in(git_dirs.as_ref()) {
            Some(head) => Some(head),
            None => git.head()?,
        };
        let tree = match &head {
            Some(head) => head.clone(),
            None => git.empty_tree_with(&RunOptions::default())?,
        };
        let staged = staged_changes(git, &tree, &[])?;
        // Checking the preview of a large batch takes seconds: this read must still be the previewed index.
        for state in preview.roots.values() {
            revalidate_destination_repo_freshness(git.root(), state, &RunOptions::default())
                .map_err(|e| GitError::Malformed(e.to_string()))?;
        }
        Ok(Self { fold_case, disk, staged, committed: HashSet::new(), head, tree, git_dirs })
    }

    /// Refuses when another program changed the index entry of one of `touched`; `now` is what is staged.
    fn check_index(&self, touched: &[&str], now: &HashMap<String, String>) -> Result<(), String> {
        for path in touched {
            let want = if self.committed.contains(*path) { None } else { self.staged.get(*path) };
            if now.get(*path) != want {
                return Err(format!("{path}: {CHANGED_SINCE_PREVIEW}"));
            }
        }
        Ok(())
    }

    /// Takes the commit just made and returns its id.
    fn commit_made(&mut self, git: &Git, no_hooks: &str, paths: Vec<String>) -> Result<String, GitError> {
        let head = match head_in(self.git_dirs.as_ref()) {
            Some(head) => head,
            None => String::from_utf8_lossy(&git.run(&["-c", no_hooks, "rev-parse", "HEAD"])?).trim().to_string(),
        };
        self.committed.extend(paths);
        self.tree.clone_from(&head);
        self.head = Some(head.clone());
        Ok(head)
    }
}

/// HEAD's commit read from its files, which spares each replayed commit a Git process. `None` when only Git
/// can tell: an unborn branch, a packed ref, another ref format.
fn head_in(git_dirs: Option<&(PathBuf, PathBuf)>) -> Option<String> {
    let (own, common) = git_dirs?;
    let head = fs::read_to_string(own.join("HEAD")).ok()?;
    let id = match head.trim_end().strip_prefix("ref: ") {
        Some(branch) if branch.starts_with("refs/heads/") => fs::read_to_string(common.join(branch)).ok()?,
        Some(_) => return None,
        None => head,
    };
    let id = id.trim_end();
    (matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())).then(|| id.to_string())
}

/// How the index differs from `tree` at `paths` (none: everywhere), by path.
fn staged_changes(git: &Git, tree: &str, paths: &[&str]) -> Result<HashMap<String, String>, GitError> {
    let mut args = vec!["--literal-pathspecs", "diff-index", "--cached", "--raw", "--no-renames", "-z", tree, "--"];
    args.extend(paths);
    let out = git.run(&args)?;
    let out = String::from_utf8_lossy(&out);
    let mut fields = out.split('\0');
    let mut changes = HashMap::new();
    while let (Some(change), Some(path)) = (fields.next(), fields.next()) {
        changes.insert(path.to_string(), change.to_string());
    }
    Ok(changes)
}

/// Why a file of a failed commit is not back as it was. The UI translates both texts.
const NOT_RESTORED: &str = "Could not be put back after the failed commit";
const INDEX_NOT_RESTORED: &str = "Its staged state could not be put back after the failed commit";

/// The files one commit moved away and wrote, so that a failure can put them back.
struct Undo<'a> {
    root: &'a Path,
    scope: &'a Path,
    /// Holds the earlier files until the commit exists. In the worktree, so that moving there is a rename; its
    /// name and theirs are ones ide-vfs's watcher skips.
    aside: Vec<tempfile::TempDir>,
    moved: Vec<(PathBuf, String, PathBuf)>,
    wrote: Vec<(PathBuf, String, [u8; 32])>,
    /// The index entries of the commit's paths, when they are not HEAD's.
    staged: Option<Vec<u8>>,
    /// The index is about to change.
    index_changes: bool,
}

impl Undo<'_> {
    /// Moves the file at `abs` away; already absent is fine. Refuses one that is not what `expected` says,
    /// which is judged after the move, when nobody else can write to that name's file any more.
    fn take_aside(&mut self, expected: &mut Expected, abs: &Path, rel: &str) -> Result<(), String> {
        let key = fold_key(expected.fold_case, abs);
        let was = expected.disk.remove(&key);
        if is_symlink(abs) {
            // The preview saw the files of the linked folder below this path.
            expected.disk.retain(|path, _| !path.starts_with(&key));
        }
        let changed = || Err(format!("{rel}: {CHANGED_SINCE_PREVIEW}"));
        match fs::symlink_metadata(abs) {
            Ok(m) if !m.is_dir() => {}
            Ok(_) => return changed(),
            // A file where a parent directory should be: the path is absent.
            Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
                return if was.is_none() { Ok(()) } else { changed() };
            }
            Err(e) => return Err(format!("{rel}: {e}")),
        }
        let kept = self.move_aside(abs).map_err(|e| format!("{rel}: {e}"))?;
        self.moved.push((abs.to_path_buf(), rel.to_string(), kept.clone()));
        if content_hash(&kept)? == was { Ok(()) } else { changed() }
    }

    fn move_aside(&mut self, abs: &Path) -> io::Result<PathBuf> {
        let folder = |at: &Path| tempfile::Builder::new().prefix(".snip-write.openidea-tmp-").tempdir_in(at);
        let name = format!(".{}.openidea-tmp-old", self.moved.len());
        if self.aside.is_empty() {
            self.aside.push(folder(self.root)?);
        }
        for dir in &self.aside {
            let kept = dir.path().join(&name);
            match fs::rename(abs, &kept) {
                Ok(()) => return Ok(kept),
                Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {}
                Err(e) => return Err(e),
            }
        }
        // A folder of the worktree is another volume (a mounted `assets`, say): keep the file on it. Copying
        // to the first one could miss what another program saves meanwhile.
        let dir = folder(abs.parent().unwrap_or(self.root))?;
        let kept = dir.path().join(&name);
        self.aside.push(dir);
        fs::rename(abs, &kept).map(|()| kept)
    }

    fn write(&mut self, expected: &mut Expected, abs: &Path, rel: &str, bytes: &[u8]) -> Result<(), String> {
        let mut refused = None;
        let landed = write_landing(abs, bytes, &mut |_| {}, |tmp| {
            // The write replaces the entry: a symlink or a hard link here is
            // itself moved away, never written through.
            refused = self.take_aside(expected, abs, rel).err();
            if refused.is_some() { Ok(false) } else { land_new(tmp, abs) }
        })
        .map_err(|e| format!("{rel}: {e}"));
        if !matches!(landed, Ok(true)) {
            // The folders made for it may be in the way of the file they replace.
            if let Some((replaced, ..)) = self.moved.iter().find(|(old, ..)| old != abs && abs.starts_with(old)) {
                for dir in abs.ancestors().skip(1).take_while(|dir| dir.starts_with(replaced)) {
                    let _ = fs::remove_dir(dir);
                }
            }
        }
        if !landed? {
            return Err(refused.unwrap_or_else(|| format!("{rel}: {CHANGED_SINCE_PREVIEW}")));
        }
        let hash: [u8; 32] = Sha256::digest(bytes).into();
        expected.disk.insert(fold_key(expected.fold_case, abs), hash);
        self.wrote.push((abs.to_path_buf(), rel.to_string(), hash));
        Ok(())
    }

    /// Puts everything back and returns a line for each file it could not. A file another program wrote
    /// meanwhile stays, and the earlier version it is in the way of is kept.
    fn undo(self, git: &Git, no_hooks: &str, tree: &str, touched: &[&str]) -> Vec<String> {
        let mut lost = Vec::new();
        // First, as another program can stage again from now on.
        if self.index_changes && restore_index(git, no_hooks, tree, touched, self.staged).is_err() {
            lost.extend(touched.iter().map(|rel| format!("{rel}: {INDEX_NOT_RESTORED}")));
        }
        for (abs, rel, hash) in self.wrote.iter().rev() {
            let gone = match content_hash(abs) {
                Ok(None) => true,
                Ok(Some(now)) => now == *hash && delete(self.scope, abs, rel).is_ok(),
                Err(_) => false,
            };
            if !gone && !self.moved.iter().any(|(moved, ..)| moved == abs) {
                lost.push(format!("{rel}: {NOT_RESTORED}"));
            }
        }
        let mut keep = false;
        for (abs, rel, kept) in self.moved.iter().rev() {
            let _ = abs.parent().map(fs::create_dir_all);
            if fs::symlink_metadata(abs).is_ok() || fs::rename(kept, abs).is_err() {
                lost.push(format!("{rel} ({}): {NOT_RESTORED}", kept.display()));
                keep = true;
            }
        }
        for mut dir in self.aside {
            dir.disable_cleanup(keep);
        }
        lost
    }
}

/// The index entries at `paths`, in the form `update-index --index-info` reads.
fn staged_entries(git: &Git, no_hooks: &str, paths: &[&str]) -> Result<Vec<u8>, GitError> {
    let mut args = vec!["-c", no_hooks, "--literal-pathspecs", "ls-files", "-s", "-z", "--"];
    args.extend(paths);
    git.run(&args)
}

/// Gives `paths` the index entries `saved`, or the ones of `tree`.
fn restore_index(
    git: &Git,
    no_hooks: &str,
    tree: &str,
    paths: &[&str],
    saved: Option<Vec<u8>>,
) -> Result<(), GitError> {
    if paths.is_empty() {
        return Ok(()); // An empty commit. Without a pathspec Git would list the whole index.
    }
    let now = staged_entries(git, no_hooks, paths)?;
    let saved = match saved {
        // Git never got to change it: another program holds the lock, say.
        Some(saved) if saved == now => return Ok(()),
        None if staged_changes(git, tree, paths)?.is_empty() => return Ok(()),
        Some(saved) => saved,
        None => {
            let mut args = vec!["-c", no_hooks, "--literal-pathspecs", "ls-tree", "-r", "-z", tree, "--"];
            args.extend(paths);
            git.run(&args)?
        }
    };
    // Mode 0 removes the path; the saved entries follow.
    let mut input = Vec::new();
    for record in now.split(|&b| b == 0) {
        let Some(tab) = record.iter().position(|&b| b == b'\t') else { continue };
        let oid = record.split(|&b| b == b' ').nth(1).map_or(0, <[u8]>::len);
        input.extend_from_slice(format!("0 {}", "0".repeat(oid)).as_bytes());
        input.extend_from_slice(&record[tab..]);
        input.push(0);
    }
    input.extend_from_slice(&saved);
    let mut cmd = git.command();
    cmd.args(["-c", no_hooks, "update-index", "-z", "--index-info"]);
    git.exec(cmd, "update-index --index-info", Some(&input), &RunOptions::default())?;
    Ok(())
}

fn content_hash(path: &Path) -> Result<Option<[u8; 32]>, String> {
    capture_replay_file_freshness(path, &RunOptions::default())
        .map(|state| state.map(|s| s.content_hash))
        .map_err(|e| e.to_string())
}

#[cfg(test)]
fn preview_state(git: &Git, payload: &CommitsPayload) -> (CommitReplayPlan, DestinationFreshnessSnapshot) {
    let plan = plan_commit_replay(git, payload);
    let state = crate::transfer::capture_replay_freshness(git.root(), &plan, &RunOptions::default()).unwrap();
    (plan, state)
}

#[cfg(test)]
pub(crate) fn replay(git: &Git, payload: &CommitsPayload) -> ReplayResult {
    let guard = match ReplaySession::lock(git, &RunOptions::default()) {
        Ok(g) => g,
        Err(e) => return ReplaySession::refused(payload, e.to_string()),
    };
    match ReplaySession::begin_in(git.root(), payload, vec![guard]) {
        Ok(session) => {
            let (plan, state) = preview_state(git, payload);
            session.run(git, payload, &plan, &state, &mut |_| {})
        }
        Err(refused) => *refused,
    }
}

/// A fresh empty directory for `core.hooksPath`, so replay runs none of the
/// destination's hooks: `--no-verify` alone still runs prepare-commit-msg,
/// post-commit and post-index-change. `/dev/null` does not exist on Windows.
struct NoHooks {
    dir: PathBuf,
    /// `core.hooksPath=<dir>`, for `git -c`.
    config: String,
}

impl NoHooks {
    fn create() -> io::Result<Self> {
        // A clock reading alone can repeat for two threads of one process
        // (coarse clocks), and `create_dir` then fails: a counter makes the
        // name unique within the process.
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("snip-no-hooks-{}-{nanos}-{seq}", std::process::id()));
        // `create_dir`, not `create_dir_all`: an existing directory could
        // already hold hooks.
        fs::create_dir(&dir)?;
        let Some(config) = dir.to_str().map(|d| format!("core.hooksPath={d}")) else {
            let _ = fs::remove_dir(&dir);
            return Err(io::Error::other("temp directory is not UTF-8"));
        };
        Ok(Self { dir, config })
    }
}

impl Drop for NoHooks {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.dir);
    }
}

struct ReplayCommitError {
    error: String,
    layout_conflict: Option<LayoutConflict>,
    conflict_path: Option<String>,
    not_restored: Vec<String>,
}

impl From<String> for ReplayCommitError {
    fn from(error: String) -> Self {
        Self { error, layout_conflict: None, conflict_path: None, not_restored: Vec::new() }
    }
}

enum ReplayOutcome {
    Created(String),
    NotCreated(ReplaySkipReason),
}

/// A commit planned against the disk as it is, with the verified bytes of its non-text rows.
type PreparedCommit = (CommitPlan, Vec<Option<Vec<u8>>>);

/// The read-only part of [`replay_commit`]. The inner error: why nothing of the commit applies.
fn prepare_commit(
    git: &Git,
    scope: &Path,
    commit: &CommitRecord,
    shown: &CommitPlan,
    written: &HashSet<PathBuf>,
) -> Result<Result<PreparedCommit, ReplaySkipReason>, ReplayCommitError> {
    let root = git.root();
    // Replay plans against the disk and index as the earlier commits left
    // them.
    let mut layout = PlannedLayout::new(git, &RunOptions::default()).map_err(|e| e.to_string())?;
    // A path an earlier commit of this run wrote is no longer what the
    // destination had, so the preview's verdict for it (a rewrite of a
    // non-text file as UTF-8 text is a Write) holds here too.
    layout.written = written.iter().map(|p| layout.key(p)).collect();
    let plan = plan_commit(root, commit, &layout);
    // The preview skips these; replay refuses the commit before touching
    // anything rather than stop halfway with a half-staged worktree.
    if let Some(&(i, conflict)) = layout_conflicts(root, &plan.files, &layout).first() {
        return Err(ReplayCommitError {
            error: format!("{}: {}", plan.files[i].path, conflict.describe()),
            layout_conflict: Some(conflict),
            conflict_path: Some(plan.files[i].path.clone()),
            not_restored: Vec::new(),
        });
    }
    // A row the user was shown as replayed must not drop out: the commit would miss it without a word.
    let dropped =
        |(now, shown): &(&FilePlan, &FilePlan)| now.action == ReplayAction::Skip && shown.action != ReplayAction::Skip;
    if let Some((now, _)) = plan.files.iter().zip(&shown.files).find(dropped) {
        return Err(format!("{}: {CHANGED_SINCE_PREVIEW}", now.path).into());
    }
    // Every file change refused or skipped (the non-UTF-8 overwrite guard, an unsafe path, a corrupt or
    // uncopied file): nothing of the commit applies, so no empty commit is made. A commit that had no file
    // changes to begin with stays what it was.
    if let Some(reason) = plan.files.first().and_then(|f| f.skip_reason) {
        if plan.files.iter().all(|f| f.skip_reason.is_some()) {
            return Ok(Err(reason));
        }
    }
    // Recheck every write target before anything destructive happens, so a
    // target that changed since planning stops the replay instead of
    // leaving a commit that only records the rename's deletion.
    // A non-text row's bytes, verified again (`plan_file` checked them too).
    let mut bytes: Vec<Option<Vec<u8>>> = Vec::with_capacity(plan.files.len());
    for (f, src) in plan.files.iter().zip(&commit.files) {
        // A skipped row moves and writes nothing: its bytes are never read, so a refused rename cannot abort
        // the replay. `bytes` stays index-aligned with the files.
        if f.action == ReplayAction::Skip {
            bytes.push(None);
            continue;
        }
        let non_text = match (&f.non_text_size, &src.non_text) {
            (Some(_), Some(nt)) => Some(nt.decode().map_err(|e| format!("{}: {e}", f.path))?),
            // A bytes-less rename: read the file before the deletions below remove it.
            (Some(_), None) => {
                let old = f.old_absolute_path.as_deref().ok_or_else(|| format!("{}: nothing to move", f.path))?;
                Some(fs::read(old).map_err(|e| format!("{}: {e}", f.old_path.as_deref().unwrap_or(&f.path)))?)
            }
            _ => None,
        };
        let writes = src.content.is_some() || non_text.is_some();
        let is_text = non_text.is_none();
        bytes.push(non_text);
        let (ReplayAction::Write, Some(abs), true) = (f.action, &f.absolute_path, writes) else {
            continue;
        };
        if unsafe_replay_target(scope, abs) {
            return Err(format!("{}: unsafe path", f.path).into());
        }
        if is_text && !layout.replaced(abs) && !is_symlink(abs) && must_not_overwrite(abs) {
            return Err(format!("{}: target is not UTF-8 or cannot be verified", f.path).into());
        }
    }
    Ok(Ok((plan, bytes)))
}

fn replay_commit(
    git: &Git,
    scope: &Path,
    commit: &CommitRecord,
    shown: &CommitPlan,
    no_hooks: &str,
    written: &mut HashSet<PathBuf>,
    expected: &mut Expected,
) -> Result<ReplayOutcome, ReplayCommitError> {
    let (plan, bytes) = match prepare_commit(git, scope, commit, shown, written)? {
        Ok(prepared) => prepared,
        Err(reason) => return Ok(ReplayOutcome::NotCreated(reason)),
    };
    let live = plan.files.iter().filter(|f| f.action != ReplayAction::Skip);
    let mut touched: Vec<&str> = live.flat_map(|f| [Some(f.path.as_str()), f.old_path.as_deref()]).flatten().collect();
    touched.sort_unstable();
    touched.dedup();
    let err = |e: GitError| e.to_string();
    let mut staged = None;
    if !touched.is_empty() {
        let now = staged_changes(git, &expected.tree, &touched).map_err(err)?;
        expected.check_index(&touched, &now)?;
        if !now.is_empty() {
            staged = Some(staged_entries(git, no_hooks, &touched).map_err(err)?);
        }
    }

    let mut undo = Undo {
        root: git.root(),
        scope,
        aside: Vec::new(),
        moved: Vec::new(),
        wrote: Vec::new(),
        staged,
        index_changes: false,
    };
    let done = write_and_commit(git, commit, &plan, &bytes, no_hooks, expected, &mut undo);
    written.extend(undo.wrote.iter().map(|(abs, ..)| abs.clone()));
    match done {
        Ok(committed) => Ok(ReplayOutcome::Created(expected.commit_made(git, no_hooks, committed).map_err(err)?)),
        Err(error) => {
            let not_restored = undo.undo(git, no_hooks, &expected.tree, &touched);
            Err(ReplayCommitError { not_restored, ..error.into() })
        }
    }
}

/// The part of [`replay_commit`] that changes the worktree, the index and HEAD. After an error HEAD is where
/// it was and `undo` puts the rest back. Returns the paths whose index entries now match HEAD.
fn write_and_commit(
    git: &Git,
    commit: &CommitRecord,
    plan: &CommitPlan,
    bytes: &[Option<Vec<u8>>],
    no_hooks: &str,
    expected: &mut Expected,
    undo: &mut Undo,
) -> Result<Vec<String>, String> {
    let root = git.root();
    let scope = undo.scope;
    let err = |e: GitError| e.to_string();

    // Deleted paths: staged only if HEAD tracks them. A path that is only in
    // the index (a staged new file) has nothing to commit, and `commit
    // --only` would reject it once `add` dropped it from the index.
    let mut deleted: Vec<&str> = Vec::new();
    // Deletions first: a rename swap or a rename onto a re-added path must
    // not delete what this commit just wrote.
    for f in &plan.files {
        let old = f.old_absolute_path.as_deref().zip(f.old_path.as_deref());
        let del = (f.action == ReplayAction::Delete)
            .then(|| f.absolute_path.as_deref().map(|a| (a, f.path.as_str())))
            .flatten();
        for (abs, rel) in old.into_iter().chain(del) {
            if unsafe_replay_target(scope, abs) {
                return Err(format!("{rel}: unsafe path"));
            }
            undo.take_aside(expected, abs, rel)?;
            prune_empty_parents(scope, abs);
            deleted.push(rel);
        }
    }

    let mut paths: Vec<&str> = Vec::new();
    // Flushes the plain fsyncs of the writes below on every exit, their error returns included.
    struct Flush<'a>(&'a Path);
    impl Drop for Flush<'_> {
        fn drop(&mut self) {
            flush_to_disk(self.0);
        }
    }
    let _flush = Flush(root);
    for ((f, src), non_text) in plan.files.iter().zip(&commit.files).zip(bytes) {
        let (ReplayAction::Write, Some(abs)) = (f.action, &f.absolute_path) else {
            continue;
        };
        let Some(content) = non_text.as_deref().or(src.content.as_deref().map(str::as_bytes)) else {
            continue;
        };
        if unsafe_replay_target(root, abs) {
            return Err(format!("{}: unsafe path", f.path));
        }
        undo.write(expected, abs, &f.path, content)?;
        paths.push(&f.path);
    }
    undo.index_changes = true;

    // Tracked deletions are staged with `rm --cached`, never `add -A`: a
    // destination that already staged `git rm x` / `git mv x y` has the
    // path neither in the worktree nor the index, and `add -A -- x`
    // refuses the unmatched pathspec outright.
    let mut deleted_committed: Vec<&str> = Vec::new();
    if !deleted.is_empty() {
        let mut args = vec!["-c", no_hooks, "--literal-pathspecs", "ls-tree", "-z", "--name-only", "HEAD", "--"];
        args.extend(&deleted);
        // An unborn HEAD tracks nothing.
        let out = if expected.head.is_some() { git.run(&args).map_err(err)? } else { Vec::new() };
        let tracked: Vec<&[u8]> = out.split(|&b| b == 0).filter(|p| !p.is_empty()).collect();
        deleted_committed.extend(deleted.iter().filter(|p| tracked.contains(&p.as_bytes())));
    }
    // Removals go before the add: a rename swap deletes and rewrites the
    // same paths, and the add after must win.
    if !deleted_committed.is_empty() {
        let mut args = vec![
            "-c",
            no_hooks,
            "--literal-pathspecs",
            "rm",
            "--cached",
            "--force",
            "--quiet",
            "--ignore-unmatch",
            "--",
        ];
        args.extend(&deleted_committed);
        git.run(&args).map_err(err)?;
    }
    if !paths.is_empty() {
        // `-f`: the source tracked it, even if it is ignored here.
        let mut args = vec!["-c", no_hooks, "--literal-pathspecs", "add", "-A", "-f", "--"];
        args.extend(&paths);
        git.run(&args).map_err(err)?;
    }
    let committed = paths.iter().chain(&deleted_committed).map(|p| p.to_string()).collect();
    // A file whose name is a folder now goes with the paths below it: as a pathspec, `commit` takes the folder
    // for a nested repository and fails.
    let folders: HashSet<&str> = paths.iter().flat_map(|p| p.match_indices('/').map(|(i, _)| &p[..i])).collect();
    deleted_committed.retain(|p| !folders.contains(p));
    paths.extend(deleted_committed);
    paths.sort_unstable();
    paths.dedup();
    // `--only` with no paths still commits HEAD's tree, never the index.
    let mut args = vec![
        "-c",
        no_hooks,
        "--literal-pathspecs",
        // Its message goes in as UTF-8.
        "-c",
        "i18n.commitEncoding=UTF-8",
        "commit",
        "--quiet",
        "--only",
        "--no-verify",
        "--allow-empty",
        "--allow-empty-message",
        "--cleanup=verbatim",
        "-F",
        "-",
        "--",
    ];
    args.extend(&paths);
    match run_commit(git, &args, commit) {
        // Git can fail after it made the commit: the index write at the end, or our deadline.
        Err(e) if !commit_exists(git, expected.head.as_deref(), commit) => Err(err(e)),
        _ => Ok(committed),
    }
}

/// Whether HEAD moved from `before` to a commit with this message.
fn commit_exists(git: &Git, before: Option<&str>, commit: &CommitRecord) -> bool {
    let head = git
        .run(&["log", "-1", "--no-show-signature", "--encoding=UTF-8", "--format=%P%x00%B", "HEAD"])
        .unwrap_or_default();
    let head = String::from_utf8_lossy(&head);
    head.split_once('\0').is_some_and(|(parent, message)| {
        parent == before.unwrap_or("") && message.trim_end() == commit.message.trim_end()
    })
}

/// Removes `abs`; already absent is fine. Parent directories left empty go
/// too (as git checkout does), so a later write may put a file there. The
/// safety check is held to the replay's write `scope`; the upward walk is
/// bounded by the RESOLVED `scope` — the folder the user opened — and never
/// removes the scope folder itself, however the scope was spelled (a
/// symlinked spelling resolves to the same bound).
fn delete(scope: &Path, abs: &Path, rel: &str) -> Result<(), String> {
    if unsafe_replay_target(scope, abs) {
        return Err(format!("{rel}: unsafe path"));
    }
    match fs::remove_file(abs) {
        Ok(()) => {}
        // A file where a parent directory should be: the path is absent.
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => return Ok(()),
        Err(e) => return Err(format!("{rel}: {e}")),
    }
    prune_empty_parents(scope, abs);
    Ok(())
}

/// The upward walk of [`delete`].
fn prune_empty_parents(scope: &Path, abs: &Path) {
    let bound = dunce::canonicalize(scope).unwrap_or_else(|_| scope.to_path_buf());
    let mut dir = abs.parent();
    // `remove_dir` fails on a non-empty directory, which ends the walk.
    while let Some(d) = dir.filter(|d| *d != bound && d.starts_with(&bound)) {
        if fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
}

fn is_symlink(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
}

fn run_commit(git: &Git, args: &[&str], commit: &CommitRecord) -> Result<(), GitError> {
    // Author through the environment: `--author` would treat a value
    // without `<email>` as a search pattern. The committer stays local.
    let mut cmd = git.command();
    cmd.args(args)
        .env("GIT_AUTHOR_NAME", &commit.author_name)
        .env("GIT_AUTHOR_EMAIL", &commit.author_email)
        .env("GIT_AUTHOR_DATE", &commit.author_date);
    git.exec(cmd, &args.join(" "), Some(commit.message.as_bytes()), &RunOptions::default())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gitsrc::SHA256_EMPTY_TREE;
    use std::process::Command;
    use std::time::Duration;

    thread_local! {
        pub(super) static FORCE_FOLD_CASE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        pub(super) static CASE_ALIAS_COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[test]
    fn what_was_staged_while_the_preview_was_checked_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let run = |args: &[&str]| {
            assert!(std::process::Command::new("git").args(args).current_dir(&root).status().unwrap().success());
        };
        run(&["init", "-q"]);
        run(&["config", "user.name", "Local"]);
        run(&["config", "user.email", "local@example.com"]);
        fs::write(root.join("b"), "0").unwrap();
        run(&["add", "b"]);
        run(&["commit", "-q", "-m", "base"]);
        let git = Git::open(&root).unwrap();
        let file = CommitFile {
            path: "b".into(),
            old_path: None,
            change: FileChange::Modified,
            content: Some("1".into()),
            not_copied: None,
            non_text: None,
        };
        let payload = CommitsPayload {
            commits: vec![CommitRecord {
                message: "x\n".into(),
                author_name: "A".into(),
                author_email: "a@example.com".into(),
                author_date: "2026-01-02T03:04:05+00:00".into(),
                files: vec![file],
            }],
        };
        let (plan, preview) = preview_state(&git, &payload);
        // Only the index changes: the worktree still holds what the preview showed.
        fs::write(root.join("b"), "staged by another program").unwrap();
        run(&["add", "b"]);
        fs::write(root.join("b"), "0").unwrap();
        let guard = ReplaySession::lock(&git, &RunOptions::default()).unwrap();
        let session = ReplaySession::begin_in(&root, &payload, vec![guard]).unwrap_or_else(|_| panic!("refused"));
        let result = session.run(&git, &payload, &plan, &preview, &mut |_| {});
        assert!(result.created.is_empty() && result.failure.is_some(), "{result:?}");
    }

    #[test]
    fn case_children_index_preserves_exact_spelling_and_virtual_changes() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("MiXeD"), b"x").unwrap();
        fs::write(dir.path().join("removed"), b"x").unwrap();
        let mut layout = PlannedLayout { fold_case: true, ..Default::default() };
        layout.set(&dir.path().join("removed"), Node::Absent);
        layout.set(&dir.path().join("Added"), Node::File);
        let entries = layout.children(dir.path());
        let indexed = CaseChildren::read(&layout, dir.path());
        for (name, expected) in [
            ("MiXeD", false),
            ("mixed", true),
            ("Added", false),
            ("added", true),
            ("REMOVED", false),
            ("missing", false),
        ] {
            let path = dir.path().join(name);
            let key = layout.key(&path);
            let linear = !entries.iter().any(|(p, _)| p == &path) && entries.iter().any(|(p, _)| layout.key(p) == key);
            assert_eq!(linear, expected, "{name}");
            assert_eq!(indexed.aliases(&path, key), linear, "{name}");
        }
    }

    struct Repo {
        dir: tempfile::TempDir,
        cfg: PathBuf,
    }

    impl Repo {
        fn new(branch: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let cfg = dir.path().join("empty.gitconfig");
            fs::write(&cfg, "").unwrap();
            fs::create_dir(dir.path().join("r")).unwrap();
            let repo = Self { dir, cfg };
            repo.git(&["init", "-q", "-b", branch]);
            repo.git(&["config", "user.name", "Local"]);
            repo.git(&["config", "user.email", "local@example.com"]);
            repo.git(&["config", "core.autocrlf", "false"]);
            repo.git(&["config", "commit.gpgsign", "false"]);
            repo
        }

        /// A SHA-256 repository, or `None` when this git is too old to
        /// know the format (2.29 introduced it).
        fn new_sha256(branch: &str) -> Option<Self> {
            let dir = tempfile::tempdir().unwrap();
            let cfg = dir.path().join("empty.gitconfig");
            fs::write(&cfg, "").unwrap();
            fs::create_dir(dir.path().join("r")).unwrap();
            let repo = Self { dir, cfg };
            let out = repo.cmd(&["init", "-q", "-b", branch, "--object-format=sha256"]).output().unwrap();
            if !out.status.success() {
                return None;
            }
            repo.git(&["config", "user.name", "Local"]);
            repo.git(&["config", "user.email", "local@example.com"]);
            repo.git(&["config", "core.autocrlf", "false"]);
            repo.git(&["config", "commit.gpgsign", "false"]);
            Some(repo)
        }

        fn path(&self) -> PathBuf {
            self.dir.path().join("r")
        }

        fn cmd(&self, args: &[&str]) -> Command {
            let mut c = Command::new("git");
            c.args(args).current_dir(self.path()).env("GIT_CONFIG_GLOBAL", &self.cfg).env("GIT_CONFIG_NOSYSTEM", "1");
            c
        }

        fn git(&self, args: &[&str]) -> String {
            let out = self.cmd(args).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        }

        fn write(&self, name: &str, content: &[u8]) {
            let p = self.path().join(name);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, content).unwrap();
        }

        /// Commits everything as `Alice` at `date`.
        fn commit(&self, msg: &str, date: &str) -> String {
            self.git(&["add", "-A"]);
            let out = self
                .cmd(&["commit", "-q", "--allow-empty", "--cleanup=verbatim", "-m", msg])
                .env("GIT_AUTHOR_NAME", "Alice")
                .env("GIT_AUTHOR_EMAIL", "alice@example.com")
                .env("GIT_AUTHOR_DATE", date)
                .output()
                .unwrap();
            assert!(out.status.success());
            self.git(&["rev-parse", "HEAD"])
        }

        fn open(&self) -> Git {
            Git::open(&self.path()).unwrap()
        }

        /// `%an|%ae|%aI` of `rev`, plus its raw message.
        fn meta(&self, rev: &str) -> (String, String) {
            let who = self.git(&["log", "-1", "--format=%an|%ae|%aI", rev]);
            let raw = self.git(&["cat-file", "commit", rev]);
            let msg = raw.split_once("\n\n").unwrap().1.to_string();
            (who, msg)
        }
    }

    /// Source history: base, then a merge, a rename + binary, a delete.
    fn source() -> (Repo, String, Vec<String>) {
        let r = Repo::new("main");
        r.write("keep.txt", b"keep\n");
        r.write("old.txt", b"rename me\nline 2\nline 3\n");
        r.write("gone.txt", b"to be deleted\n");
        let base = r.commit("base", "2020-01-01T00:00:00+00:00");
        r.git(&["checkout", "-q", "-b", "side"]);
        r.write("side.txt", b"from side\n");
        r.commit("side work", "2020-01-01T12:00:00+00:00");
        r.git(&["checkout", "-q", "main"]);
        r.write("keep.txt", b"keep v2\n");
        r.commit("main work", "2020-01-01T13:00:00+00:00");
        // First parent main, second parent side: only side.txt differs
        // from the first parent.
        let out = r
            .cmd(&["merge", "-q", "--no-ff", "--no-edit", "side"])
            .env("GIT_AUTHOR_NAME", "Alice")
            .env("GIT_AUTHOR_EMAIL", "alice@example.com")
            .env("GIT_AUTHOR_DATE", "2020-01-02T03:04:05+09:00")
            .output()
            .unwrap();
        assert!(out.status.success());
        let merge = r.git(&["rev-parse", "HEAD"]);
        fs::create_dir(r.path().join("dir")).unwrap();
        r.git(&["mv", "old.txt", "dir/new.txt"]);
        r.write("img.bin", &[0x89, b'P', b'N', b'G', 0, 1, 2]);
        r.write("big5.txt", &[0xa4, 0xe9, 0xa5, 0xbb]);
        let second = r.commit(
            "rename and binary\n\n\nbody with two blank lines  \n# not a comment\n",
            "2021-06-07T08:09:10-05:30",
        );
        r.git(&["rm", "-q", "gone.txt"]);
        let third = r.commit("delete", "2022-02-03T04:05:06+01:00");
        let _ = base;
        (r, merge.clone(), vec![merge, second, third])
    }

    #[test]
    fn commits_select_copy_and_replay_round_trip() {
        let (src, _, expected) = source();
        let g = src.open();
        let shas = select_last(&g, 3, &RunOptions::default()).unwrap();
        assert_eq!(shas, expected);
        let range = select_range(&g, &format!("{}^", expected[0]), "HEAD", &RunOptions::default()).unwrap();
        assert_eq!(range, expected);

        let payload = copy_commits(&g, &shas).unwrap();
        let text = to_clipboard_text(&payload);
        assert!(text.starts_with("// snip-sync commits v1\n{"));
        assert!(is_commit_payload(&text));
        assert!(!is_commit_payload("// clipcode-root: x\n"));
        let parsed = parse_commit_payload(&text).unwrap();
        assert_eq!(parsed, payload);

        // Merge: only the diff against the first parent.
        let merge = &payload.commits[0];
        assert_eq!(merge.files.len(), 1);
        assert_eq!(merge.files[0].path, "side.txt");
        assert_eq!(merge.files[0].change, FileChange::Added);
        let second = &payload.commits[1];
        let find = |p: &str| second.files.iter().find(|f| f.path == p).unwrap();
        assert_eq!(find("dir/new.txt").change, FileChange::Renamed);
        assert_eq!(find("dir/new.txt").old_path.as_deref(), Some("old.txt"));
        assert_eq!(find("img.bin").not_copied, Some(NotCopiedReason::Binary));
        assert_eq!(find("img.bin").content, None);
        assert_eq!(find("big5.txt").not_copied, Some(NotCopiedReason::NonUtf8));
        let third = &payload.commits[2];
        assert_eq!(third.files[0].change, FileChange::Deleted);
        assert_eq!(third.files[0].content, None);
        let summary = copy_summary(&payload, &text);
        assert_eq!((summary.commit_count, summary.file_count, summary.not_copied_count), (3, 5, 2));
        assert_eq!(summary.chars, text.encode_utf16().count());

        // Target: unrelated history on another branch, with a foreign
        // staged file that must stay out of every replayed commit.
        let dst = Repo::new("feature");
        dst.write("old.txt", b"rename me\nline 2\nline 3\n");
        dst.write("gone.txt", b"to be deleted\n");
        dst.write("keep.txt", b"target keep\n");
        dst.commit("target root", "2019-01-01T00:00:00+00:00");
        dst.write("foreign.txt", b"staged by the user\n");
        dst.git(&["add", "foreign.txt"]);
        let tg = dst.open();

        let plan = plan_commit_replay(&tg, &parsed);
        assert_eq!(plan.commits.len(), 3);
        let p2 = &plan.commits[1].files;
        let pf = |p: &str| p2.iter().find(|f| f.path == p).unwrap();
        assert_eq!(pf("dir/new.txt").action, ReplayAction::Write);
        assert!(pf("dir/new.txt").old_absolute_path.is_some());
        assert_eq!(pf("img.bin").action, ReplayAction::Skip);
        assert_eq!(pf("img.bin").skip_reason, Some(ReplaySkipReason::NotCopied));
        assert_eq!(plan.commits[2].files[0].action, ReplayAction::Delete);
        assert!(plan.commits[2].files[0].existed);

        let result = replay(&tg, &parsed);
        assert_eq!(result.failure, None);
        assert_eq!(result.created.len(), 3);
        assert_eq!(dst.git(&["rev-parse", "HEAD"]), result.created[2]);

        for (i, created) in result.created.iter().enumerate() {
            assert_eq!(dst.meta(created), src.meta(&expected[i]), "commit {i}");
            let committer = dst.git(&["log", "-1", "--format=%cn", created]);
            assert_eq!(committer, "Local");
            let tree = dst.git(&["ls-tree", "-r", "--name-only", created]);
            assert!(!tree.contains("foreign.txt"), "commit {i}: {tree}");
        }
        assert_eq!(dst.git(&["diff", "--cached", "--name-only"]), "foreign.txt");
        let show = |r: &Repo, spec: &str| r.git(&["show", spec]);
        assert_eq!(show(&dst, "HEAD:side.txt"), show(&src, "HEAD:side.txt"));
        assert_eq!(show(&dst, "HEAD:dir/new.txt"), show(&src, "HEAD:dir/new.txt"));
        assert_eq!(show(&dst, "HEAD:keep.txt"), "target keep");
        let tree = dst.git(&["ls-tree", "-r", "--name-only", "HEAD"]);
        assert_eq!(tree, "dir/new.txt\nkeep.txt\nside.txt");
        // The second commit contains exactly the rename.
        let changed = dst.git(&["diff-tree", "-r", "--name-status", "--no-commit-id", "-M", &result.created[1]]);
        assert_eq!(changed, "R100\told.txt\tdir/new.txt");
        assert!(!dst.path().join("img.bin").exists());
    }

    #[test]
    fn commits_non_contiguous_selection_is_refused() {
        let (src, merge, _) = source();
        let g = src.open();
        // `side work` is merged in through the second parent only.
        let side = src.git(&["rev-parse", "side"]);
        let err = select_range(&g, &side, "HEAD", &RunOptions::default()).unwrap_err();
        match &err {
            CommitError::Discontinuous { at, first_parent, .. } => {
                let main_work = src.git(&["rev-parse", &format!("{merge}^1")]);
                assert_eq!(at, &main_work);
                let base = src.git(&["rev-parse", &format!("{merge}^1^")]);
                assert_eq!(first_parent.as_deref(), Some(base.as_str()));
            }
            e => panic!("{e}"),
        }
        assert!(err.to_string().contains("not contiguous"));
        assert!(matches!(select_range(&g, "HEAD", "HEAD", &RunOptions::default()), Err(CommitError::Empty)));
        assert!(matches!(
            select_last(&g, 99, &RunOptions::default()),
            Err(CommitError::NotEnoughCommits { available: 5, .. })
        ));
    }

    #[test]
    fn commits_payload_detection_and_errors() {
        assert!(is_commit_payload("// snip-sync commits v1\r\n{}"));
        assert!(!is_commit_payload("// snip-sync commits v2\n{}"));
        assert!(matches!(parse_commit_payload("// snip-sync commits v1\n{bad"), Err(CommitError::InvalidPayload(_))));
        assert!(matches!(parse_commit_payload("x"), Err(CommitError::NotCommitPayload)));
    }

    #[test]
    fn commits_unsafe_paths_are_skipped_and_replay_stops_on_failure() {
        let dst = Repo::new("main");
        dst.write("a.txt", b"a\n");
        dst.commit("root", "2019-01-01T00:00:00+00:00");
        let file = |path: &str| CommitFile {
            path: path.into(),
            old_path: None,
            change: FileChange::Added,
            content: Some("x\n".into()),
            not_copied: None,
            non_text: None,
        };
        let record = |msg: &str, files| CommitRecord {
            message: msg.into(),
            author_name: "Bob".into(),
            author_email: "bob@example.com".into(),
            author_date: "2020-01-01T00:00:00+00:00".into(),
            files,
        };
        let payload = CommitsPayload {
            commits: vec![
                record("ok\n", vec![file("../escape.txt"), file("/abs.txt"), file("b.txt")]),
                record("bad date\n", vec![file("c.txt")]),
                record("never\n", vec![file("d.txt")]),
            ],
        };
        let mut payload = payload;
        payload.commits[1].author_date = "not a date".into();
        let g = dst.open();
        let plan = plan_commit_replay(&g, &payload);
        let skips: Vec<_> = plan.commits[0].files.iter().map(|f| f.skip_reason).collect();
        assert_eq!(skips, vec![Some(ReplaySkipReason::UnsafePath), Some(ReplaySkipReason::UnsafePath), None]);
        let result = replay(&g, &payload);
        assert_eq!(result.created.len(), 1);
        let failure = result.failure.unwrap();
        assert_eq!(failure.index, 1);
        assert!(failure.error.contains("commit"), "{}", failure.error);
        assert_eq!(failure.layout_conflict, None);
        assert_eq!(failure.conflict_path, None);
        assert_eq!(plan.commits[0].refused_by(), None);
        assert_eq!(plan.commits[0].files[0].layout_conflict, None);
        assert_eq!(plan.commits[0].files[1].layout_conflict, None);
        assert!(!dst.dir.path().join("escape.txt").exists());
        let tree = dst.git(&["ls-tree", "-r", "--name-only", &result.created[0]]);
        assert_eq!(tree, "a.txt\nb.txt");
    }

    #[test]
    fn commits_git_path_and_old_path_are_skipped_as_unsafe_path() {
        let dst = Repo::new("main");
        dst.write("a.txt", b"a\n");
        dst.commit("root", "2019-01-01T00:00:00+00:00");
        let git_config = dst.path().join(".git").join("config");
        assert!(git_config.exists());
        let original_config = fs::read(&git_config).unwrap();

        let file = |path: &str, old_path: Option<&str>, change: FileChange| CommitFile {
            path: path.into(),
            old_path: old_path.map(str::to_string),
            change,
            content: Some("data\n".into()),
            not_copied: None,
            non_text: None,
        };
        let record = |msg: &str, files| CommitRecord {
            message: msg.into(),
            author_name: "Bob".into(),
            author_email: "bob@example.com".into(),
            author_date: "2020-01-01T00:00:00+00:00".into(),
            files,
        };
        let payload = CommitsPayload {
            commits: vec![record(
                "git paths\n",
                vec![
                    file(".git/evil.txt", None, FileChange::Added),
                    file("dest.txt", Some(".git/config"), FileChange::Renamed),
                    file("safe.txt", None, FileChange::Added),
                ],
            )],
        };

        let g = dst.open();
        let plan = plan_commit_replay(&g, &payload);
        let skips: Vec<_> = plan.commits[0].files.iter().map(|f| f.skip_reason).collect();
        assert_eq!(skips, vec![Some(ReplaySkipReason::UnsafePath), Some(ReplaySkipReason::UnsafePath), None,]);

        let result = replay(&g, &payload);
        assert_eq!(result.created.len(), 1);
        assert_eq!(result.failure, None);

        // Nothing is written or removed under .git
        assert!(!dst.path().join(".git").join("evil.txt").exists());
        assert!(git_config.exists());
        assert_eq!(fs::read(&git_config).unwrap(), original_config);

        // Safe file is committed
        let tree = dst.git(&["ls-tree", "-r", "--name-only", &result.created[0]]);
        assert_eq!(tree, "a.txt\nsafe.txt");
    }

    #[test]
    fn commit_plan_detects_layout_conflicts_and_distinguishes_path_unsafe() {
        let dst = Repo::new("main");
        dst.write("blocker_file", b"regular file\n");
        fs::create_dir_all(dst.path().join("existing_dir")).unwrap();
        dst.write("existing_dir/keep.txt", b"keep\n");
        dst.commit("base", "2019-01-01T00:00:00+00:00");

        let file = |path: &str| CommitFile {
            path: path.into(),
            old_path: None,
            change: FileChange::Added,
            content: Some("x\n".into()),
            not_copied: None,
            non_text: None,
        };
        let payload = CommitsPayload {
            commits: vec![
                CommitRecord {
                    message: "layout conflicts\n".into(),
                    author_name: "Author".into(),
                    author_email: "author@example.com".into(),
                    author_date: "2020-01-01T00:00:00+00:00".into(),
                    files: vec![file("blocker_file/child.txt"), file("existing_dir"), file("normal.txt")],
                },
                CommitRecord {
                    message: "path rule unsafe\n".into(),
                    author_name: "Author".into(),
                    author_email: "author@example.com".into(),
                    author_date: "2020-01-01T00:00:00+00:00".into(),
                    files: vec![file("../escape.txt"), file("fine.txt")],
                },
            ],
        };
        let g = dst.open();
        let plan = plan_commit_replay(&g, &payload);

        // Layout conflict commit
        let c0 = &plan.commits[0];
        assert_eq!(c0.files[0].layout_conflict, Some(LayoutConflict::FileInTheWayOfParent));
        assert_eq!(c0.files[0].skip_reason, Some(ReplaySkipReason::UnsafePath));
        assert_eq!(c0.files[1].layout_conflict, Some(LayoutConflict::DirectoryInTheWay));
        assert_eq!(c0.files[1].skip_reason, Some(ReplaySkipReason::UnsafePath));
        assert_eq!(c0.files[2].layout_conflict, None);
        assert_eq!(c0.files[2].skip_reason, None);
        assert_eq!(c0.refused_by(), Some(LayoutConflict::FileInTheWayOfParent));

        // Path-rule unsafe commit
        let c1 = &plan.commits[1];
        assert_eq!(c1.files[0].skip_reason, Some(ReplaySkipReason::UnsafePath));
        assert_eq!(c1.files[0].layout_conflict, None);
        assert_eq!(c1.files[1].skip_reason, None);
        assert_eq!(c1.files[1].layout_conflict, None);
        assert_eq!(c1.refused_by(), None);
    }

    #[test]
    fn commit_replay_layout_conflict_refuses_with_structured_kind() {
        let dst = Repo::new("main");
        dst.write("blocker_file", b"regular file\n");
        dst.commit("base", "2019-01-01T00:00:00+00:00");

        let file = |path: &str| CommitFile {
            path: path.into(),
            old_path: None,
            change: FileChange::Added,
            content: Some("x\n".into()),
            not_copied: None,
            non_text: None,
        };
        let payload = CommitsPayload {
            commits: vec![CommitRecord {
                message: "incoming\n".into(),
                author_name: "Author".into(),
                author_email: "author@example.com".into(),
                author_date: "2020-01-01T00:00:00+00:00".into(),
                files: vec![file("blocker_file/x.txt"), file("fresh.txt")],
            }],
        };
        let g = dst.open();
        let result = replay(&g, &payload);

        assert!(result.created.is_empty());
        let failure = result.failure.expect("replay must fail on layout conflict");
        assert_eq!(failure.index, 0);
        assert_eq!(failure.layout_conflict, Some(LayoutConflict::FileInTheWayOfParent));
        assert_eq!(failure.conflict_path.as_deref(), Some("blocker_file/x.txt"));
        assert_eq!(failure.error, "blocker_file/x.txt: a file is in the way of its parent directory");
        assert_eq!(fs::read_to_string(dst.path().join("blocker_file")).unwrap(), "regular file\n");
        assert!(!dst.path().join("fresh.txt").exists());
    }

    fn batch_file(path: &str, change: FileChange) -> CommitFile {
        CommitFile {
            path: path.into(),
            old_path: None,
            change,
            content: (change != FileChange::Deleted).then(|| "x\n".into()),
            not_copied: None,
            non_text: None,
        }
    }

    fn batch_commit(message: &str, files: Vec<CommitFile>) -> CommitRecord {
        CommitRecord {
            message: format!("{message}\n"),
            author_name: "Author".into(),
            author_email: "author@example.com".into(),
            author_date: "2020-01-01T00:00:00+00:00".into(),
            files,
        }
    }

    #[test]
    fn batch_plan_sees_blocker_removed_by_an_earlier_commit() {
        let dst = Repo::new("main");
        dst.write("newdir", b"regular file\n");
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        let payload = CommitsPayload {
            commits: vec![
                batch_commit("remove blocker", vec![batch_file("newdir", FileChange::Deleted)]),
                batch_commit("write under it", vec![batch_file("newdir/x.txt", FileChange::Added)]),
            ],
        };
        let g = dst.open();
        let plan = plan_commit_replay(&g, &payload);
        assert_eq!(plan.commits[1].refused_by(), None);
        assert_eq!(plan.commits[1].files[0].action, ReplayAction::Write);
        let result = replay(&g, &payload);
        assert_eq!(result.created.len(), 2);
        assert_eq!(result.failure, None);
    }

    #[test]
    fn batch_plan_refuses_commit_whose_parent_an_earlier_commit_makes_a_file() {
        let dst = Repo::new("main");
        dst.write("keep.txt", b"keep\n");
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        let payload = CommitsPayload {
            commits: vec![
                batch_commit("create blocker", vec![batch_file("newdir", FileChange::Added)]),
                batch_commit("write under it", vec![batch_file("newdir/x.txt", FileChange::Added)]),
            ],
        };
        let g = dst.open();
        let plan = plan_commit_replay(&g, &payload);
        assert_eq!(plan.commits[0].refused_by(), None);
        assert_eq!(plan.commits[1].refused_by(), Some(LayoutConflict::FileInTheWayOfParent));
        let result = replay(&g, &payload);
        assert_eq!(result.created.len(), 1);
        let failure = result.failure.expect("commit 2 must be refused");
        assert_eq!(failure.index, 1);
        assert_eq!(failure.layout_conflict, Some(LayoutConflict::FileInTheWayOfParent));
    }

    #[test]
    fn batch_plan_deletes_a_file_an_earlier_commit_adds() {
        let dst = Repo::new("main");
        dst.write("keep.txt", b"keep\n");
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        let payload = CommitsPayload {
            commits: vec![
                batch_commit("add", vec![batch_file("a.txt", FileChange::Added)]),
                batch_commit("delete", vec![batch_file("a.txt", FileChange::Deleted)]),
            ],
        };
        let g = dst.open();
        let plan = plan_commit_replay(&g, &payload);
        let del = &plan.commits[1].files[0];
        assert_eq!(del.action, ReplayAction::Delete);
        assert!(del.existed, "the delete removes what commit 1 writes");
        let result = replay(&g, &payload);
        assert_eq!(result.created.len(), 2);
        assert!(!dst.path().join("a.txt").exists());
    }

    #[test]
    fn replay_deletion_survives_a_destination_staged_removal() {
        // The destination staged `git rm a.txt` before the replay: the path
        // is in neither the worktree nor the index while HEAD still tracks
        // it. The replay's commit must record the deletion instead of dying
        // on an `add -A` pathspec that matches nothing.
        let dst = Repo::new("main");
        dst.write("a.txt", b"tracked\n");
        dst.write("keep.txt", b"keep\n");
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        dst.git(&["rm", "-q", "a.txt"]);
        let payload =
            CommitsPayload { commits: vec![batch_commit("delete", vec![batch_file("a.txt", FileChange::Deleted)])] };
        let preview = crate::transfer::CommitReplayPreview::capture(&dst.path(), &payload)
            .expect("a staged removal does not block the preview");
        let result = preview.apply().expect("the replay runs");
        assert_eq!(result.failure, None);
        assert_eq!(result.created.len(), 1);
        let head = dst.git(&["ls-tree", "--name-only", "HEAD", "--"]);
        assert!(!head.contains("a.txt"), "HEAD no longer tracks a.txt");
        assert!(head.contains("keep.txt"));
        assert!(!dst.path().join("a.txt").exists());
        assert_eq!(dst.git(&["status", "--porcelain"]), "", "the staged removal is consumed by the replay commit");
    }

    #[test]
    fn replay_deletion_survives_a_destination_staged_rename() {
        // Same for a staged `git mv a.txt b.txt`: the replay records the
        // deletion of `a.txt` and leaves the user's staged rename alone.
        let dst = Repo::new("main");
        dst.write("a.txt", b"tracked\n");
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        dst.git(&["mv", "a.txt", "b.txt"]);
        let payload =
            CommitsPayload { commits: vec![batch_commit("delete", vec![batch_file("a.txt", FileChange::Deleted)])] };
        let preview = crate::transfer::CommitReplayPreview::capture(&dst.path(), &payload)
            .expect("a staged rename does not block the preview");
        let result = preview.apply().expect("the replay runs");
        assert_eq!(result.failure, None);
        assert_eq!(result.created.len(), 1);
        let head = dst.git(&["ls-tree", "--name-only", "HEAD", "--"]);
        assert!(!head.contains("a.txt"), "HEAD no longer tracks a.txt");
        assert!(!head.contains("b.txt"), "the rename stays staged, outside the replay commit");
        assert_eq!(
            dst.git(&["status", "--porcelain", "--", "b.txt"]),
            "A  b.txt",
            "the user's staged rename survives the replay"
        );
    }

    /// A SHA-256 repository's root commit diffs against its own format's
    /// empty tree: the SHA-1 constant is a bad object there, so the
    /// export dies halfway.
    #[test]
    fn root_commit_exports_in_a_sha256_repository() {
        let Some(dst) = Repo::new_sha256("main") else {
            assert!(
                std::env::var_os("SNIP_REQUIRE_ALL_TESTS").is_none(),
                "SNIP_REQUIRE_ALL_TESTS is set but git lacks \
				 --object-format=sha256"
            );
            return;
        };
        dst.write("one.txt", b"one\n");
        dst.commit("root", "2020-01-01T00:00:00+00:00");
        let g = dst.open();
        assert_eq!(g.empty_tree_with(&RunOptions::default()).unwrap(), SHA256_EMPTY_TREE);
        let export =
            crate::transfer::plan_commit_export_with(&g, None, Some(1), &RunOptions::default(), usize::MAX).unwrap();
        assert_eq!(export.payload.commits.len(), 1);
        assert_eq!(export.payload.commits[0].files[0].path, "one.txt");
        assert_eq!(export.payload.commits[0].files[0].content.as_deref(), Some("one\n"));
    }

    #[test]
    fn batch_plan_directory_emptied_by_an_earlier_commit_no_longer_blocks() {
        let dst = Repo::new("main");
        fs::create_dir_all(dst.path().join("d")).unwrap();
        dst.write("d/f.txt", b"f\n");
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        let payload = CommitsPayload {
            commits: vec![
                batch_commit("empty the dir", vec![batch_file("d/f.txt", FileChange::Deleted)]),
                batch_commit("file at its path", vec![batch_file("d", FileChange::Added)]),
            ],
        };
        let g = dst.open();
        let plan = plan_commit_replay(&g, &payload);
        assert_eq!(plan.commits[1].refused_by(), None);
        assert_eq!(plan.commits[1].files[0].layout_conflict, None);
        // The real path captures a freshness snapshot first, which meets the
        // directory still standing at `d`.
        let preview = crate::transfer::CommitReplayPreview::capture(&dst.path(), &payload)
            .expect("a directory at a replay target is not a special file");
        let result = preview.apply().expect("preview stays fresh");
        assert_eq!(result.failure, None);
        assert_eq!(result.created.len(), 2);
        assert!(dst.path().join("d").is_file());
    }

    #[test]
    fn batch_plan_keeps_overwrite_consent_on_the_real_disk() {
        let dst = Repo::new("main");
        dst.write("a.txt", b"old\n");
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        let payload = CommitsPayload {
            commits: vec![
                batch_commit("delete", vec![batch_file("a.txt", FileChange::Deleted)]),
                batch_commit("re-add", vec![batch_file("a.txt", FileChange::Added)]),
            ],
        };
        let plan = plan_commit_replay(&dst.open(), &payload);
        assert!(plan.commits[0].files[0].existed);
        assert!(plan.commits[1].files[0].existed, "a file on disk before the replay still needs overwrite consent");
    }

    #[test]
    fn batch_plan_rename_of_a_file_an_earlier_commit_adds_removes_it() {
        let dst = Repo::new("main");
        dst.write("keep.txt", b"keep\n");
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        let mut rename = batch_file("b.txt", FileChange::Renamed);
        rename.old_path = Some("a.txt".into());
        let payload = CommitsPayload {
            commits: vec![
                batch_commit("add", vec![batch_file("a.txt", FileChange::Added)]),
                batch_commit("rename", vec![rename]),
            ],
        };
        let g = dst.open();
        let plan = plan_commit_replay(&g, &payload);
        assert!(plan.commits[1].files[0].old_existed, "the rename deletes what commit 1 writes");
        assert!(!plan.commits[0].files[0].old_existed);
        let result = replay(&g, &payload);
        assert_eq!(result.created.len(), 2);
        assert!(!dst.path().join("a.txt").exists());
        assert!(dst.path().join("b.txt").is_file());
    }

    #[test]
    fn batch_plan_sees_blocker_renamed_away_by_an_earlier_commit() {
        let dst = Repo::new("main");
        dst.write("newdir", b"regular file\n");
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        let mut rename = batch_file("moved.txt", FileChange::Renamed);
        rename.old_path = Some("newdir".into());
        let payload = CommitsPayload {
            commits: vec![
                batch_commit("move it away", vec![rename]),
                batch_commit("write under it", vec![batch_file("newdir/x.txt", FileChange::Added)]),
            ],
        };
        let g = dst.open();
        let plan = plan_commit_replay(&g, &payload);
        assert_eq!(plan.commits[1].refused_by(), None);
        let result = replay(&g, &payload);
        assert_eq!(result.failure, None);
        assert_eq!(result.created.len(), 2);
        assert!(dst.path().join("newdir/x.txt").is_file());
    }

    #[test]
    fn batch_plan_rewrites_a_non_utf8_file_an_earlier_commit_deleted() {
        let dst = Repo::new("main");
        dst.write("bad.txt", &[0xff, 0xfe, 0xfd]);
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        let payload = CommitsPayload {
            commits: vec![
                batch_commit("delete", vec![batch_file("bad.txt", FileChange::Deleted)]),
                batch_commit("re-add", vec![batch_file("bad.txt", FileChange::Added)]),
            ],
        };
        let g = dst.open();
        let plan = plan_commit_replay(&g, &payload);
        assert_eq!(plan.commits[1].files[0].skip_reason, None);
        assert_eq!(plan.commits[1].files[0].action, ReplayAction::Write);
        let result = replay(&g, &payload);
        assert_eq!(result.created.len(), 2);
        assert_eq!(fs::read(dst.path().join("bad.txt")).unwrap(), b"x\n");
    }

    #[cfg(unix)]
    #[test]
    fn batch_plan_writes_under_a_symlink_an_earlier_commit_deleted() {
        let dst = Repo::new("main");
        fs::create_dir(dst.path().join("other")).unwrap();
        dst.write("other/keep.txt", b"keep\n");
        std::os::unix::fs::symlink("other", dst.path().join("link")).unwrap();
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        let payload = CommitsPayload {
            commits: vec![
                batch_commit("delete the link", vec![batch_file("link", FileChange::Deleted)]),
                batch_commit("write under it", vec![batch_file("link/x.txt", FileChange::Added)]),
            ],
        };
        let g = dst.open();
        let plan = plan_commit_replay(&g, &payload);
        assert_eq!(plan.commits[1].files[0].skip_reason, None);
        assert_eq!(plan.commits[1].files[0].action, ReplayAction::Write);
        let result = replay(&g, &payload);
        assert_eq!(result.failure, None);
        assert_eq!(result.created.len(), 2);
        assert!(dst.path().join("link/x.txt").is_file());
        assert!(!dst.path().join("other/x.txt").exists());
    }

    fn two_commits(first: CommitFile, second: CommitFile) -> CommitsPayload {
        CommitsPayload { commits: vec![batch_commit("first", vec![first]), batch_commit("second", vec![second])] }
    }

    /// `link -> other`, committed, with `make` building `other`'s contents.
    #[cfg(unix)]
    fn repo_with_link(make: impl FnOnce(&Repo)) -> Repo {
        let dst = Repo::new("main");
        make(&dst);
        std::os::unix::fs::symlink("other", dst.path().join("link")).unwrap();
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        dst
    }

    // Issue #76: a deleted symlink ancestor is not looked through.
    #[cfg(unix)]
    #[test]
    fn batch_plan_ignores_a_directory_behind_a_deleted_symlink_ancestor() {
        let dst = repo_with_link(|r| r.write("other/x.txt/inner.txt", b"in\n"));
        let payload = two_commits(batch_file("link", FileChange::Deleted), batch_file("link/x.txt", FileChange::Added));
        let g = dst.open();
        let plan = plan_commit_replay(&g, &payload);
        let f = &plan.commits[1].files[0];
        assert_eq!(f.layout_conflict, None);
        assert_eq!(f.action, ReplayAction::Write);
        assert!(!f.existed);
        let result = replay(&g, &payload);
        assert_eq!(result.failure, None);
        assert_eq!(result.created.len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn batch_plan_ignores_a_non_utf8_file_behind_a_deleted_symlink_ancestor() {
        let dst = repo_with_link(|r| r.write("other/x.txt", &[0xff, 0xfe]));
        let payload = two_commits(batch_file("link", FileChange::Deleted), batch_file("link/x.txt", FileChange::Added));
        let g = dst.open();
        let plan = plan_commit_replay(&g, &payload);
        let f = &plan.commits[1].files[0];
        assert_eq!(f.skip_reason, None);
        assert_eq!(f.action, ReplayAction::Write);
        assert!(!f.existed);
        let result = replay(&g, &payload);
        assert_eq!(result.failure, None);
        assert_eq!(result.created.len(), 2);
        assert_eq!(fs::read(dst.path().join("other/x.txt")).unwrap(), [0xff, 0xfe]);
    }

    /// A directory a later write puts where the deleted link was is new:
    /// what the old link pointed at is not inside it.
    #[cfg(unix)]
    #[test]
    fn batch_plan_ignores_the_old_link_target_under_a_recreated_directory() {
        let dst = repo_with_link(|r| r.write("other/y.txt", &[0xff, 0xfe]));
        let payload = CommitsPayload {
            commits: vec![
                batch_commit("delete the link", vec![batch_file("link", FileChange::Deleted)]),
                batch_commit("make a directory there", vec![batch_file("link/x.txt", FileChange::Added)]),
                batch_commit("write a second file", vec![batch_file("link/y.txt", FileChange::Added)]),
            ],
        };
        let g = dst.open();
        let plan = plan_commit_replay(&g, &payload);
        let f = &plan.commits[2].files[0];
        assert_eq!(f.skip_reason, None);
        assert_eq!(f.action, ReplayAction::Write);
        assert!(!f.existed);
        let result = replay(&g, &payload);
        assert_eq!(result.failure, None);
        assert_eq!(result.created.len(), 3);
    }

    // Issue #76: on a case-insensitive filesystem, a path spelled with
    // another case is the same entry as the one an earlier commit touched.
    // A case-sensitive one keeps them apart; both must match Apply.
    #[test]
    fn batch_plan_sees_a_file_an_earlier_commit_created_under_another_case() {
        let dst = Repo::new("main");
        dst.write("keep.txt", b"keep\n");
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        let insensitive = crate::transfer::fs_is_case_insensitive(&dst.path());
        let payload =
            two_commits(batch_file("NEWDIR", FileChange::Added), batch_file("newdir/x.txt", FileChange::Added));
        let g = dst.open();
        let plan = plan_commit_replay(&g, &payload);
        let result = replay(&g, &payload);
        let f = &plan.commits[1].files[0];
        if insensitive {
            assert_eq!(f.layout_conflict, Some(LayoutConflict::FileInTheWayOfParent));
            assert_eq!(result.created.len(), 1);
            assert_eq!(result.failure.map(|f| f.layout_conflict), Some(Some(LayoutConflict::FileInTheWayOfParent)));
        } else {
            assert_eq!(f.layout_conflict, None);
            assert_eq!(f.action, ReplayAction::Write);
            assert_eq!(result.failure, None);
            assert_eq!(result.created.len(), 2);
        }
    }

    #[test]
    fn batch_plan_sees_a_file_an_earlier_commit_deleted_under_another_case() {
        let dst = Repo::new("main");
        dst.write("NEWDIR", b"file\n");
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        let insensitive = crate::transfer::fs_is_case_insensitive(&dst.path());
        let payload =
            two_commits(batch_file("NEWDIR", FileChange::Deleted), batch_file("newdir/x.txt", FileChange::Added));
        let g = dst.open();
        let plan = plan_commit_replay(&g, &payload);
        let f = &plan.commits[1].files[0];
        assert_eq!(f.layout_conflict, None, "insensitive: {insensitive}");
        assert_eq!(f.action, ReplayAction::Write);
        let result = replay(&g, &payload);
        assert_eq!(result.failure, None);
        assert_eq!(result.created.len(), 2);
    }

    #[test]
    fn batch_plan_sees_a_directory_an_earlier_commit_emptied_under_another_case() {
        let dst = Repo::new("main");
        dst.write("NEWDIR/a.txt", b"a\n");
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        let insensitive = crate::transfer::fs_is_case_insensitive(&dst.path());
        let payload =
            two_commits(batch_file("NEWDIR/a.txt", FileChange::Deleted), batch_file("newdir", FileChange::Added));
        let g = dst.open();
        let plan = plan_commit_replay(&g, &payload);
        let f = &plan.commits[1].files[0];
        assert_eq!(f.layout_conflict, None, "insensitive: {insensitive}");
        assert_eq!(f.action, ReplayAction::Write);
        let result = replay(&g, &payload);
        assert_eq!(result.failure, None);
        assert_eq!(result.created.len(), 2);
    }

    // Issue #140: on a case-insensitive filesystem, a path that differs only
    // in case from an existing entry is the same entry to the disk, while
    // `commit --only` matches the index case-sensitively. Preview and Apply
    // both refuse the commit, before anything is written or staged. A
    // case-sensitive filesystem writes both spellings, as before.
    fn case_alias_replay(dst: &Repo, payload: &CommitsPayload) -> (CommitReplayPlan, ReplayResult, bool) {
        let insensitive = crate::transfer::fs_is_case_insensitive(&dst.path());
        let g = dst.open();
        let plan = plan_commit_replay(&g, payload);
        let head = dst.git(&["rev-parse", "HEAD"]);
        let status = dst.git(&["status", "--porcelain"]);
        let result = replay(&g, payload);
        if insensitive {
            let refused = plan.commits.last().unwrap();
            assert_eq!(refused.refused_by(), Some(LayoutConflict::CaseAlias), "{plan:?}");
            let failure = result.failure.clone().expect("refused");
            assert_eq!(failure.index, plan.commits.len() - 1);
            assert_eq!(failure.layout_conflict, Some(LayoutConflict::CaseAlias));
            assert_eq!(result.created.len(), plan.commits.len() - 1);
            if result.created.is_empty() {
                assert_eq!(dst.git(&["rev-parse", "HEAD"]), head);
            }
            assert_eq!(dst.git(&["status", "--porcelain"]), status);
        } else {
            assert_eq!(plan.commits.iter().find_map(CommitPlan::refused_by), None);
            assert_eq!(result.failure, None);
            assert_eq!(result.created.len(), plan.commits.len());
        }
        (plan, result, insensitive)
    }

    #[test]
    fn case_alias_new_file_under_an_existing_directory() {
        let dst = Repo::new("main");
        dst.write("NEWDIR/a.txt", b"a\n");
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        let payload = bob("add\n", vec![change("newdir/x.txt", FileChange::Added, Some("x\n"))]);
        let (plan, _, insensitive) = case_alias_replay(&dst, &payload);
        let f = &plan.commits[0].files[0];
        if insensitive {
            assert_eq!(f.action, ReplayAction::Skip);
            assert_eq!(f.skip_reason, Some(ReplaySkipReason::UnsafePath));
            assert!(!dst.path().join("NEWDIR/x.txt").exists());
        } else {
            assert_eq!(f.action, ReplayAction::Write);
            assert_eq!(dst.git(&["ls-files"]), "NEWDIR/a.txt\nnewdir/x.txt");
        }
    }

    #[test]
    fn case_alias_modifies_a_tracked_file() {
        let dst = Repo::new("main");
        dst.write("Foo.txt", b"old\n");
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        let payload = bob("edit\n", vec![change("foo.txt", FileChange::Modified, Some("new\n"))]);
        let (_, _, insensitive) = case_alias_replay(&dst, &payload);
        if insensitive {
            assert_eq!(fs::read_to_string(dst.path().join("Foo.txt")).unwrap(), "old\n");
        } else {
            assert_eq!(dst.git(&["ls-files"]), "Foo.txt\nfoo.txt");
        }
    }

    #[test]
    fn case_alias_in_a_nested_directory() {
        let dst = Repo::new("main");
        dst.write("A/B/c.txt", b"c\n");
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        let payload = bob("add\n", vec![change("A/b/x.txt", FileChange::Added, Some("x\n"))]);
        let (_, _, insensitive) = case_alias_replay(&dst, &payload);
        if insensitive {
            assert!(!dst.path().join("A/B/x.txt").exists());
        } else {
            assert_eq!(dst.git(&["ls-files"]), "A/B/c.txt\nA/b/x.txt");
        }
    }

    #[test]
    fn case_alias_deletes_a_tracked_file() {
        let dst = Repo::new("main");
        dst.write("Foo.txt", b"old\n");
        dst.write("keep.txt", b"keep\n");
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        let payload = bob("delete\n", vec![change("foo.txt", FileChange::Deleted, None)]);
        let (_, _, insensitive) = case_alias_replay(&dst, &payload);
        assert!(dst.path().join("Foo.txt").is_file(), "insensitive: {insensitive}");
    }

    #[test]
    fn case_alias_renames_from_a_tracked_file() {
        let dst = Repo::new("main");
        dst.write("Foo.txt", b"old\n");
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        let mut file = change("bar.txt", FileChange::Renamed, Some("old\n"));
        file.old_path = Some("foo.txt".into());
        let payload = bob("rename\n", vec![file]);
        let (_, _, insensitive) = case_alias_replay(&dst, &payload);
        if insensitive {
            assert!(dst.path().join("Foo.txt").is_file());
            assert!(!dst.path().join("bar.txt").exists());
        }
    }

    #[test]
    fn case_alias_of_a_file_only_the_index_still_tracks() {
        let dst = Repo::new("main");
        dst.write("Foo.txt", b"old\n");
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        fs::remove_file(dst.path().join("Foo.txt")).unwrap();
        let payload = bob("add\n", vec![change("foo.txt", FileChange::Added, Some("x\n"))]);
        let (_, _, insensitive) = case_alias_replay(&dst, &payload);
        if insensitive {
            assert!(!dst.path().join("foo.txt").exists());
        }
    }

    #[test]
    fn case_alias_of_a_directory_an_earlier_commit_created() {
        let dst = Repo::new("main");
        dst.write("keep.txt", b"keep\n");
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        let payload =
            two_commits(batch_file("NEWDIR/a.txt", FileChange::Added), batch_file("newdir/x.txt", FileChange::Added));
        let (_, result, insensitive) = case_alias_replay(&dst, &payload);
        if insensitive {
            assert_eq!(result.created.len(), 1);
            assert!(!dst.path().join("NEWDIR/x.txt").exists());
        }
    }

    #[test]
    fn case_alias_between_two_paths_of_one_commit() {
        let dst = Repo::new("main");
        dst.write("keep.txt", b"keep\n");
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        let payload = bob(
            "add\n",
            vec![
                change("Dir/a.txt", FileChange::Added, Some("a\n")),
                change("dir/b.txt", FileChange::Added, Some("b\n")),
            ],
        );
        let (_, _, insensitive) = case_alias_replay(&dst, &payload);
        let expect = if insensitive { "keep.txt" } else { "Dir/a.txt\ndir/b.txt\nkeep.txt" };
        assert_eq!(dst.git(&["ls-files"]), expect);
    }

    // Not an alias: an earlier commit removed the old spelling, from the disk
    // and the index, before this one writes the new one.
    #[test]
    fn case_alias_after_an_earlier_commit_deleted_the_old_spelling() {
        let dst = Repo::new("main");
        dst.write("Foo.txt", b"old\n");
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        let payload = two_commits(batch_file("Foo.txt", FileChange::Deleted), batch_file("foo.txt", FileChange::Added));
        let g = dst.open();
        let plan = plan_commit_replay(&g, &payload);
        assert_eq!(plan.commits[1].refused_by(), None);
        let result = replay(&g, &payload);
        assert_eq!(result.failure, None);
        assert_eq!(result.created.len(), 2);
        assert_eq!(dst.git(&["ls-files"]), "foo.txt");
        assert_eq!(dst.git(&["status", "--porcelain"]), "");
    }

    #[test]
    fn case_rename_in_one_commit_is_refused() {
        for (old, new) in [("Foo.txt", "foo.txt"), ("DIR/a.txt", "dir/a.txt")] {
            let dst = Repo::new("main");
            dst.write(old, b"old\n");
            dst.commit("base", "2019-01-01T00:00:00+00:00");
            let mut file = change(new, FileChange::Renamed, Some("old\n"));
            file.old_path = Some(old.into());
            let payload = bob("rename\n", vec![file]);
            let (_, _, insensitive) = case_alias_replay(&dst, &payload);
            let expect = if insensitive { old } else { new };
            assert_eq!(dst.git(&["ls-files"]), expect);
        }
    }

    #[test]
    fn batch_plan_walks_a_large_deletion_in_linear_time() {
        let dst = Repo::new("main");
        let n = 3000;
        fs::create_dir(dst.path().join("big")).unwrap();
        for i in 0..n {
            dst.write(&format!("big/f{i}.txt"), b"x\n");
        }
        dst.commit("base", "2019-01-01T00:00:00+00:00");
        let files = (0..n).map(|i| batch_file(&format!("big/f{i}.txt"), FileChange::Deleted)).collect();
        let payload = CommitsPayload {
            commits: vec![
                batch_commit("delete all", files),
                batch_commit("then add", vec![batch_file("big", FileChange::Added)]),
            ],
        };
        let g = dst.open();
        let insensitive = crate::transfer::fs_is_case_insensitive(g.root());
        let mut original: Option<CommitReplayPlan> = None;
        for force_fold_case in [false, true] {
            if force_fold_case && insensitive {
                continue;
            }
            FORCE_FOLD_CASE.set(force_fold_case);
            CASE_ALIAS_COMPARISONS.set(0);
            crate::gitrun::PROCESS_COUNTS.set(Default::default());
            let started = std::time::Instant::now();
            let plan = plan_commit_replay(&g, &payload);
            let elapsed = started.elapsed();
            FORCE_FOLD_CASE.set(false);
            let comparisons = CASE_ALIAS_COMPARISONS.get();
            let counts = crate::gitrun::PROCESS_COUNTS.get();
            eprintln!(
                "replay planning: {elapsed:?}, force_fold_case={force_fold_case}, {comparisons} comparisons, git_spawns={}, ps_spawns={}, singleton_groups={}",
                counts.spawns, counts.ps_spawns, counts.singleton_groups
            );
            assert_eq!(plan.commits[1].refused_by(), None, "big is emptied");
            assert!(comparisons < n * 20, "quadratic case-alias search: {comparisons} comparisons for {n} files");
            assert!(counts.spawns <= 1, "planning must not spawn Git per file: {counts:?}");
            if insensitive || force_fold_case {
                assert_eq!(counts.spawns, 1, "read the index once for the whole plan");
            }
            if let Some(original) = &original {
                assert!(original.same_operations(&plan));
            } else {
                original = Some(plan);
            }
        }
    }

    #[test]
    fn commits_empty_commit_keeps_index_and_untracked_delete_is_fine() {
        let dst = Repo::new("main");
        dst.write("a.txt", b"a\n");
        dst.commit("root", "2019-01-01T00:00:00+00:00");
        let before = dst.git(&["rev-parse", "HEAD^{tree}"]);
        dst.write("foreign.txt", b"staged\n");
        dst.git(&["add", "foreign.txt"]);
        // Untracked at the target; the source deletes it.
        dst.write("gone.txt", b"untracked\n");
        let record = |msg: &str, files: Vec<CommitFile>| CommitRecord {
            message: msg.into(),
            author_name: "Bob".into(),
            author_email: "bob@example.com".into(),
            author_date: "2020-01-01T00:00:00+00:00".into(),
            files,
        };
        let file = |path: &str, change, not_copied| CommitFile {
            path: path.into(),
            old_path: None,
            change,
            content: None,
            not_copied,
            non_text: None,
        };
        let payload = CommitsPayload {
            commits: vec![
                // No file changes at all: stays the empty commit it was.
                record("nothing changed\n", Vec::new()),
                record("delete untracked\n", vec![file("gone.txt", FileChange::Deleted, None)]),
            ],
        };
        let result = replay(&dst.open(), &payload);
        assert_eq!(result.failure, None);
        assert_eq!(result.created.len(), 2);
        for created in &result.created {
            let tree = dst.git(&["rev-parse", &format!("{created}^{{tree}}")]);
            assert_eq!(tree, before);
        }
        assert!(!dst.path().join("gone.txt").exists());
        assert_eq!(dst.git(&["diff", "--cached", "--name-only"]), "foreign.txt");
    }

    /// Required case 24: a commit whose only change the non-UTF-8 overwrite guard refuses is not created as an
    /// empty commit; the replay names it with the reason and goes on with the next commit.
    #[test]
    fn a_commit_whose_every_change_is_refused_is_not_created() {
        let dst = Repo::new("main");
        dst.write("legacy.txt", &[0xa4, 0xe9, 0xa5, 0xbb, b'\n']);
        dst.commit("root", "2019-01-01T00:00:00+00:00");
        let record = |msg: &str, files: Vec<CommitFile>| CommitRecord {
            message: msg.into(),
            author_name: "Bob".into(),
            author_email: "bob@example.com".into(),
            author_date: "2020-01-01T00:00:00+00:00".into(),
            files,
        };
        let text_file = |path: &str, change, content: &str| CommitFile {
            path: path.into(),
            old_path: None,
            change,
            content: Some(content.into()),
            not_copied: None,
            non_text: None,
        };
        let payload = CommitsPayload {
            commits: vec![
                record("rewrite legacy as UTF-8\n", vec![text_file("legacy.txt", FileChange::Modified, "中文\n")]),
                record("add b\n", vec![text_file("b.txt", FileChange::Added, "b\n")]),
            ],
        };
        let before = dst.git(&["rev-list", "--count", "HEAD"]);
        let git = dst.open();
        let plan = plan_commit_replay(&git, &payload);
        assert_eq!(plan.commits[0].files[0].skip_reason, Some(ReplaySkipReason::NonUtf8Target));

        let result = replay(&git, &payload);
        assert_eq!(result.failure, None);
        assert_eq!(result.created.len(), 1, "{result:?}");
        assert_eq!(
            result.not_created,
            [ReplayNotCreated {
                index: 0,
                message: "rewrite legacy as UTF-8\n".into(),
                reason: ReplaySkipReason::NonUtf8Target
            }]
        );
        let after = dst.git(&["rev-list", "--count", "HEAD"]);
        assert_eq!(after.parse::<usize>().unwrap(), before.parse::<usize>().unwrap() + 1);
        assert_eq!(fs::read(dst.path().join("legacy.txt")).unwrap(), [0xa4, 0xe9, 0xa5, 0xbb, b'\n']);
        assert_eq!(dst.git(&["log", "-1", "--format=%s"]), "add b");
        assert!(dst.path().join("b.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn commits_replay_replaces_symlink_dir_and_keeps_staged_new_file() {
        let dst = Repo::new("main");
        dst.write("real.txt", b"real\n");
        dst.write("a/b", b"nested\n");
        std::os::unix::fs::symlink("real.txt", dst.path().join("l")).unwrap();
        dst.commit("root", "2019-01-01T00:00:00+00:00");
        // A new file only in the index; the replayed commit deletes it.
        dst.write("f", b"staged new\n");
        dst.git(&["add", "f"]);
        let file = |path: &str, change, content: Option<&str>| CommitFile {
            path: path.into(),
            old_path: None,
            change,
            content: content.map(Into::into),
            not_copied: None,
            non_text: None,
        };
        let payload = CommitsPayload {
            commits: vec![CommitRecord {
                message: "mixed\n".into(),
                author_name: "Bob".into(),
                author_email: "bob@example.com".into(),
                author_date: "2020-01-01T00:00:00+00:00".into(),
                files: vec![
                    file("a/b", FileChange::Deleted, None),
                    file("a", FileChange::Added, Some("now a file\n")),
                    file("l", FileChange::Modified, Some("now regular\n")),
                    file("f", FileChange::Deleted, None),
                ],
            }],
        };
        let result = replay(&dst.open(), &payload);
        assert_eq!(result.failure, None);
        assert_eq!(result.created.len(), 1);
        let tree = dst.git(&["ls-tree", "-r", "HEAD"]);
        assert!(tree.contains("100644 blob"), "{tree}");
        assert!(!tree.contains("120000"), "{tree}");
        assert_eq!(dst.git(&["show", "HEAD:a"]), "now a file");
        assert_eq!(dst.git(&["show", "HEAD:l"]), "now regular");
        assert_eq!(fs::read_to_string(dst.path().join("real.txt")).unwrap(), "real\n");
        // `f` never reached HEAD, so it stays staged and out of the commit.
        assert_eq!(dst.git(&["diff", "--cached", "--name-only"]), "f");
        let names = dst.git(&["ls-tree", "-r", "--name-only", "HEAD"]);
        assert_eq!(names, "a\nl\nreal.txt");
    }

    #[cfg(unix)]
    #[test]
    fn commits_replay_refuses_paths_through_a_symlinked_directory() {
        let dst = Repo::new("main");
        dst.write("other/x.txt", b"x\n");
        dst.write("other/y.txt", b"y\n");
        std::os::unix::fs::symlink("other", dst.path().join("d")).unwrap();
        dst.commit("root", "2019-01-01T00:00:00+00:00");
        let file = |path: &str, change, content: Option<&str>| CommitFile {
            path: path.into(),
            old_path: None,
            change,
            content: content.map(Into::into),
            not_copied: None,
            non_text: None,
        };
        let payload = CommitsPayload {
            commits: vec![CommitRecord {
                message: "through link\n".into(),
                author_name: "Bob".into(),
                author_email: "bob@example.com".into(),
                author_date: "2020-01-01T00:00:00+00:00".into(),
                files: vec![
                    file("d/y.txt", FileChange::Deleted, None),
                    file("d/x.txt", FileChange::Modified, Some("NEW\n")),
                ],
            }],
        };
        let plan = plan_commit_replay(&dst.open(), &payload);
        assert!(plan.commits[0].files.iter().all(|f| f.action == ReplayAction::Skip));
        replay(&dst.open(), &payload);
        // The real files behind the link are untouched.
        assert_eq!(fs::read_to_string(dst.path().join("other/x.txt")).unwrap(), "x\n");
        assert!(dst.path().join("other/y.txt").exists());
    }

    #[test]
    fn non_text_delete_is_replayed_as_a_deletion() {
        let src = Repo::new("main");
        src.write("bin.dat", &[0x89, b'P', 0, 1, 2]);
        src.write("big5.txt", &[0xa4, 0xe9, 0xa5, 0xbb]);
        src.write("empty.txt", b"");
        src.write("gone.txt", b"to be deleted\n");
        src.write("big.txt", "x".repeat(100_000).as_bytes());
        src.write("keep.txt", b"keep\n");
        src.commit("base", "2020-01-01T00:00:00+00:00");
        for f in ["bin.dat", "big5.txt", "empty.txt", "gone.txt", "big.txt"] {
            src.git(&["rm", "-q", f]);
        }
        src.write("keep.txt", b"keep v2\n");
        let sha = src.commit("delete", "2020-01-02T00:00:00+00:00");

        let payload = copy_commits(&src.open(), &[sha]).unwrap();
        let files = &payload.commits[0].files;
        let find = |p: &str| files.iter().find(|f| f.path == p).unwrap();
        for path in ["bin.dat", "big5.txt", "empty.txt", "gone.txt", "big.txt"] {
            let f = find(path);
            assert_eq!(f.change, FileChange::Deleted, "{path}");
            assert_eq!(f.not_copied, None, "{path}");
            assert_eq!(f.content, None, "{path}");
        }

        // Through the clipboard text, as paste sees it.
        let text = to_clipboard_text(&payload);
        let parsed = parse_commit_payload(&text).unwrap();
        let dst = Repo::new("feature");
        for f in ["bin.dat", "big5.txt", "empty.txt", "gone.txt", "big.txt"] {
            dst.write(f, b"target \0 copy\n");
        }
        dst.write("keep.txt", b"keep\n");
        dst.commit("target root", "2019-01-01T00:00:00+00:00");
        let tg = dst.open();

        let plan = plan_commit_replay(&tg, &parsed);
        let pf = |p: &str| plan.commits[0].files.iter().find(|f| f.path == p).unwrap();
        for p in ["bin.dat", "big5.txt", "empty.txt", "gone.txt", "big.txt"] {
            assert_eq!(pf(p).action, ReplayAction::Delete, "{p}");
        }

        let result = replay(&tg, &parsed);
        assert_eq!(result.failure, None);
        assert_eq!(result.created.len(), 1);
        for p in ["bin.dat", "big5.txt", "empty.txt", "gone.txt", "big.txt"] {
            assert!(!dst.path().join(p).exists(), "{p}");
        }
        assert_eq!(dst.git(&["ls-tree", "-r", "--name-only", "HEAD"]), "keep.txt");
        assert_eq!(dst.git(&["show", "HEAD:keep.txt"]), "keep v2");
    }

    #[test]
    fn replay_rewrites_non_text_file_as_text_in_a_later_commit() {
        let src = Repo::new("main");
        src.write("keep.txt", b"keep\n");
        src.commit("base", "2020-01-01T00:00:00+00:00");
        src.write("f.txt", &[0xa4, 0xe9, 0xa5, 0xbb]);
        let a = src.commit("add big5", "2020-01-02T00:00:00+00:00");
        src.write("f.txt", b"hello\n");
        let b = src.commit("to utf8", "2020-01-03T00:00:00+00:00");

        let opts = CommitNonTextOptions { mode: NonTextMode::Include, ..CommitNonTextOptions::default() };
        let export =
            copy_commits_with_non_text(&src.open(), &[a, b], &RunOptions::default(), 10_000_000, opts).unwrap();
        let payload = parse_commit_payload(&export.text).unwrap();
        let dst = Repo::new("feature");
        dst.write("keep.txt", b"keep\n");
        dst.commit("target root", "2019-01-01T00:00:00+00:00");
        let tg = dst.open();

        let plan = plan_commit_replay(&tg, &payload);
        assert!(plan.commits.iter().all(|c| c.files.iter().all(|f| f.action == ReplayAction::Write)));
        let result = replay(&tg, &payload);
        assert_eq!(result.failure, None);
        assert_eq!(result.created.len(), 2);
        assert_eq!(fs::read(dst.path().join("f.txt")).unwrap(), b"hello\n");
        assert_eq!(dst.git(&["show", "HEAD:f.txt"]), "hello");
    }

    #[test]
    fn parallel_text_and_counted_lengths_are_what_serde_writes() {
        let every: String = (0..300u32).filter_map(char::from_u32).chain("\"\\中👍".chars()).collect();
        let commits: Vec<CommitRecord> = (0..40)
            .map(|i| CommitRecord {
                message: format!("m \"{i}\"\n"),
                author_name: "名".into(),
                author_email: String::new(),
                author_date: String::new(),
                files: (0..i % 4)
                    .map(|f| CommitFile {
                        path: format!("{f}\\"),
                        old_path: None,
                        change: FileChange::Added,
                        content: (f != 1).then(|| every.repeat(i * f)),
                        not_copied: None,
                        non_text: None,
                    })
                    .collect(),
            })
            .collect();
        for text in [every.repeat(3), "\u{1}".repeat(600), "\"".repeat(600), String::new()] {
            assert_eq!(escaped_len(&text) + 2, serde_json::to_string(&text).unwrap().len());
        }
        for mut file in commits.iter().flat_map(|c| c.files.clone()) {
            assert_eq!(measure_file(&mut file, None).unwrap(), serde_json::to_string(&file).unwrap().len());
        }
        let ends: Vec<usize> = (1..=commits.len()).map(|n| wire_len(&commits[..n])).collect();
        let payload = CommitsPayload { commits };
        assert_eq!(to_clipboard_text_parallel(&payload, &ends, None).unwrap(), to_clipboard_text(&payload));
        let too_long: Vec<usize> = ends.iter().map(|end| end + 1).collect();
        assert!(to_clipboard_text_parallel(&payload, &too_long, None).is_err());
        let cancelled = CancelToken::default();
        cancelled.cancel();
        let res = to_clipboard_text_parallel(&payload, &ends, Some(&cancelled));
        assert!(matches!(res, Err(CommitError::Git(GitError::Cancelled { .. }))));
    }

    #[test]
    fn wire_len_matches_clipboard_text_for_escapes() {
        let file = |path: &str, content: Option<&str>, reason| CommitFile {
            path: path.into(),
            old_path: Some("old \"name\".txt".into()),
            change: FileChange::Renamed,
            content: content.map(str::to_string),
            not_copied: reason,
            non_text: None,
        };
        let payload = CommitsPayload {
            commits: vec![
                CommitRecord {
                    message: "say \"hi\"\nline\\two\n".into(),
                    author_name: "Alice \"A\"".into(),
                    author_email: "a@ex.com".into(),
                    author_date: "2024-03-04T05:06:07+08:00".into(),
                    files: vec![
                        file("你好.txt", Some("\"q\"\n\\p\n\u{1}😀"), None),
                        file("bin", None, Some(NotCopiedReason::Binary)),
                    ],
                },
                CommitRecord {
                    message: String::new(),
                    author_name: String::new(),
                    author_email: String::new(),
                    author_date: String::new(),
                    files: Vec::new(),
                },
            ],
        };
        let text = to_clipboard_text(&payload);
        assert_eq!(wire_len(&payload.commits), text.len());
        assert_eq!(parse_commit_payload(&text).unwrap(), payload);
        assert!(text.contains("\\u0001"));
        assert!(text.starts_with("// snip-sync commits v1\n{"));
    }

    #[test]
    fn min_commit_document_len_matches_empty_commits() {
        let empty = CommitRecord {
            message: String::new(),
            author_name: String::new(),
            author_email: String::new(),
            author_date: String::new(),
            files: Vec::new(),
        };
        for n in 0..4 {
            let payload = CommitsPayload { commits: vec![empty.clone(); n] };
            assert_eq!(min_commit_document_len(n), to_clipboard_text(&payload).len(), "n={n}");
        }
    }

    #[test]
    fn bounded_writer_matches_to_clipboard_text() {
        let payload = CommitsPayload {
            commits: vec![CommitRecord {
                message: "test message\n".into(),
                author_name: "Alice \"Special\"".into(),
                author_email: "alice@example.com".into(),
                author_date: "2024-01-01T00:00:00Z".into(),
                files: vec![CommitFile {
                    path: "test.txt".into(),
                    old_path: None,
                    change: FileChange::Added,
                    content: Some("hello \"world\"\n\\escaped\n".into()),
                    not_copied: None,
                    non_text: None,
                }],
            }],
        };
        let text = to_clipboard_text(&payload);
        let bounded = to_clipboard_text_bounded(&payload, text.len(), text.len(), None).unwrap();
        assert_eq!(bounded, text);

        let err = to_clipboard_text_bounded(&payload, text.len(), text.len() - 1, None).unwrap_err();
        match err {
            CommitError::PayloadLimit { limit, actual } => {
                assert_eq!(limit, text.len() - 1);
                assert_eq!(actual, text.len());
            }
            other => panic!("expected PayloadLimit, got {other}"),
        }
    }

    #[test]
    fn mid_count_cancellation_aborts_immediately_without_looping() {
        let token = CancelToken::new();
        let mut file = CommitFile {
            path: "foo.txt".to_string(),
            old_path: None,
            change: FileChange::Added,
            content: Some("a".repeat(1000)),
            not_copied: None,
            non_text: None,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let token_clone = token.clone();
        let handle = std::thread::spawn(move || {
            let _guard = set_test_hook(TestHookState {
                token: Some(token_clone.clone()),
                writes_before_cancel: 2,
                ..TestHookState::default()
            });
            assert!(!token_clone.is_cancelled(), "token must be uncancelled at entry guard");
            let res = measure_file(&mut file, Some(&token_clone));
            let state = get_test_hook_state();
            let _ = tx.send((res, state));
        });
        let (result, hook_state) = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("timed out: old Write::write_all retried Interrupted forever");
        let _ = handle.join();

        assert!(hook_state.writer_hook_triggered, "target writer hook must have triggered");
        assert!(hook_state.writes_completed >= 2, "must have completed at least 2 writes before cancel");
        assert!(hook_state.bytes_before_cancel > 0, "must have accepted bytes before cancel");
        match result {
            Err(CommitError::Git(GitError::Cancelled { args })) => {
                assert!(args.contains("file serialize"), "unexpected args: {args}");
            }
            other => panic!("expected Cancelled, got {other:?}"),
        }
    }

    #[test]
    fn mid_final_serialization_cancellation_aborts_immediately_without_looping() {
        let token = CancelToken::new();
        let payload = CommitsPayload {
            commits: vec![CommitRecord {
                message: "test message\n".to_string(),
                author_name: "Ada".to_string(),
                author_email: "ada@example.com".to_string(),
                author_date: "2024-01-01T00:00:00Z".to_string(),
                files: vec![CommitFile {
                    path: "foo.txt".to_string(),
                    old_path: None,
                    change: FileChange::Added,
                    content: Some("hello world".to_string()),
                    not_copied: None,
                    non_text: None,
                }],
            }],
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let token_clone = token.clone();
        let handle = std::thread::spawn(move || {
            let _guard = set_test_hook(TestHookState {
                token: Some(token_clone.clone()),
                writes_before_cancel: 2,
                ..TestHookState::default()
            });
            assert!(!token_clone.is_cancelled(), "token must be uncancelled at entry guard");
            let res = to_clipboard_text_bounded(&payload, 500, 1000, Some(&token_clone));
            let state = get_test_hook_state();
            let _ = tx.send((res, state));
        });
        let (result, hook_state) = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("timed out: old Write::write_all retried Interrupted forever");
        let _ = handle.join();

        assert!(hook_state.writer_hook_triggered, "target writer hook must have triggered");
        assert!(hook_state.writes_completed >= 2, "must have completed at least 2 writes before cancel");
        assert!(hook_state.bytes_before_cancel > 0, "must have accepted bytes before cancel");
        match result {
            Err(CommitError::Git(GitError::Cancelled { args })) => {
                assert!(args.contains("serialize"), "unexpected args: {args}");
            }
            other => panic!("expected Cancelled, got {other:?}"),
        }
    }

    #[test]
    fn no_blob_last_commit_post_diff_cancellation_returns_cancelled() {
        let repo = Repo::new("main");
        repo.write("a.txt", b"hello world\n");
        let _sha1 = repo.commit("add a.txt", "2024-01-01T00:00:00Z");
        repo.cmd(&["rm", "a.txt"]).output().unwrap();
        let sha2 = repo.commit("delete a.txt", "2024-01-02T00:00:00Z");
        let git = repo.open();

        let token = CancelToken::new();
        let (tx, rx) = std::sync::mpsc::channel();
        let token_clone = token.clone();
        let handle = std::thread::spawn(move || {
            let _guard = set_test_hook(TestHookState {
                token: Some(token_clone.clone()),
                cancel_post_diff: true,
                ..TestHookState::default()
            });
            assert!(!token_clone.is_cancelled(), "token must be uncancelled at start");
            let opts = RunOptions { cancel: Some(token_clone), ..RunOptions::default() };
            let res = copy_commits_with(&git, &[sha2], &opts, usize::MAX);
            let state = get_test_hook_state();
            let _ = tx.send((res, state));
        });
        let (res, hook_state) = rx.recv_timeout(Duration::from_secs(5)).expect("worker timed out");
        let _ = handle.join();

        assert!(hook_state.post_diff_hook_reached, "post-diff hook must have been reached");
        match res {
            Err(CommitError::Git(GitError::Cancelled { .. })) => {}
            Ok(_) => panic!("expected cancellation error, but export succeeded on cancelled deletion commit"),
            Err(other) => panic!("expected Cancelled error, got: {other}"),
        }
    }

    #[test]
    fn many_files_scaling_proves_linear_serde_counting_not_quadratic() {
        // Test with 40 files
        let repo1 = Repo::new("main");
        for i in 0..40 {
            repo1.write(&format!("file_{i:03}.txt"), format!("content for file {i}\n").as_bytes());
        }
        let sha1 = repo1.commit("40 files", "2024-01-01T00:00:00Z");
        let git1 = repo1.open();
        reset_serde_bytes_counted();
        let export1 = copy_commits_with(&git1, &[sha1], &RunOptions::default(), usize::MAX).unwrap();
        let counted1 = get_serde_bytes_counted();
        let len1 = export1.text.len();

        // Test with 80 files
        let repo2 = Repo::new("main");
        for i in 0..80 {
            repo2.write(&format!("file_{i:03}.txt"), format!("content for file {i}\n").as_bytes());
        }
        let sha2 = repo2.commit("80 files", "2024-01-01T00:00:00Z");
        let git2 = repo2.open();
        reset_serde_bytes_counted();
        let export2 = copy_commits_with(&git2, &[sha2], &RunOptions::default(), usize::MAX).unwrap();
        let counted2 = get_serde_bytes_counted();
        let len2 = export2.text.len();

        assert!(counted1 < len1 * 3, "counted1 {counted1} exceeded 3x text length {len1}");
        assert!(counted2 < len2 * 3, "counted2 {counted2} exceeded 3x text length {len2}");
        let scaling_ratio = (counted2 as f64) / (counted1 as f64);
        let size_ratio = (len2 as f64) / (len1 as f64);
        eprintln!(
            "Scaling metrics: 40 files -> len={len1}, counted={counted1}; 80 files -> len={len2}, counted={counted2}; size_ratio={size_ratio:.2}, scaling_ratio={scaling_ratio:.2}"
        );
        assert!(
            scaling_ratio < size_ratio * 1.5,
            "scaling ratio {scaling_ratio:.2} indicates super-linear/quadratic growth (size ratio {size_ratio:.2})"
        );
    }

    fn bob(message: &str, files: Vec<CommitFile>) -> CommitsPayload {
        CommitsPayload {
            commits: vec![CommitRecord {
                message: message.into(),
                author_name: "Bob".into(),
                author_email: "bob@example.com".into(),
                author_date: "2020-01-01T00:00:00+00:00".into(),
                files,
            }],
        }
    }

    fn change(path: &str, change: FileChange, content: Option<&str>) -> CommitFile {
        CommitFile {
            path: path.into(),
            old_path: None,
            change,
            content: content.map(Into::into),
            not_copied: None,
            non_text: None,
        }
    }

    #[cfg(unix)]
    #[test]
    fn commits_replay_runs_no_hooks() {
        use std::os::unix::fs::PermissionsExt;
        let dst = Repo::new("main");
        dst.write("a.txt", b"a\n");
        dst.commit("root", "2019-01-01T00:00:00+00:00");
        let hooks = dst.path().join(".git/hooks");
        let marker = dst.dir.path().join("hook-ran");
        for (name, body) in [
            ("prepare-commit-msg", "echo rewritten > \"$1\"\n".to_string()),
            ("post-commit", format!("touch '{}'\n", marker.display())),
            ("post-index-change", format!("touch '{}'\n", marker.display())),
        ] {
            let p = hooks.join(name);
            fs::write(&p, format!("#!/bin/sh\n{body}")).unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let payload = bob("original\n", vec![change("b.txt", FileChange::Added, Some("b\n"))]);
        let result = replay(&dst.open(), &payload);
        assert_eq!(result.failure, None);
        assert_eq!(dst.meta("HEAD").1, "original");
        assert!(!marker.exists(), "a hook ran");
    }

    #[test]
    fn commits_export_ignores_signature_and_encoding_config() {
        let src = Repo::new("main");
        src.write("a.txt", b"a\n");
        let sha = src.commit("caf\u{e9}\n", "2019-01-01T00:00:00+00:00");
        src.git(&["config", "i18n.logOutputEncoding", "ISO-8859-1"]);
        src.git(&["config", "log.showSignature", "true"]);
        let payload = copy_commits(&src.open(), &[sha]).unwrap();
        assert_eq!(payload.commits[0].message, "caf\u{e9}\n");
    }

    #[test]
    fn commits_export_of_a_signed_commit_ignores_show_signature() {
        let src = Repo::new("main");
        let key = src.dir.path().join("key");
        let keygen =
            Command::new("ssh-keygen").args(["-q", "-t", "ed25519", "-N", "", "-C", "t", "-f"]).arg(&key).output();
        if !keygen.is_ok_and(|o| o.status.success()) {
            assert!(std::env::var_os("SNIP_REQUIRE_ALL_TESTS").is_none(), "ssh-keygen is required");
            eprintln!("skipping: no ssh-keygen");
            return;
        }
        let public = fs::read_to_string(key.with_extension("pub")).unwrap();
        let allowed = src.dir.path().join("allowed");
        fs::write(&allowed, format!("alice@example.com {public}")).unwrap();
        src.git(&["config", "gpg.format", "ssh"]);
        src.git(&["config", "user.signingkey", key.to_str().unwrap()]);
        src.git(&["config", "gpg.ssh.allowedSignersFile", allowed.to_str().unwrap()]);
        src.git(&["config", "commit.gpgsign", "true"]);
        src.write("a.txt", b"a\n");
        let sha = src.commit("signed\n", "2019-01-01T00:00:00+00:00");
        src.git(&["config", "log.showSignature", "true"]);
        let payload = copy_commits(&src.open(), &[sha]).unwrap();
        let c = &payload.commits[0];
        assert_eq!(c.author_name, "Alice");
        assert_eq!(c.message, "signed\n");
    }

    #[test]
    fn commits_replay_refuses_a_directory_at_a_write_target_up_front() {
        let dst = Repo::new("main");
        dst.write("a.txt", b"a\n");
        dst.write("d/keep.txt", b"keep\n");
        dst.commit("root", "2019-01-01T00:00:00+00:00");
        let payload = bob(
            "write onto dir\n",
            vec![
                change("a.txt", FileChange::Deleted, None),
                change("b.txt", FileChange::Added, Some("b\n")),
                change("d", FileChange::Added, Some("file\n")),
            ],
        );
        let g = dst.open();
        let plan = plan_commit_replay(&g, &payload);
        assert_eq!(plan.commits[0].files[2].skip_reason, Some(ReplaySkipReason::UnsafePath));
        let head = dst.git(&["rev-parse", "HEAD"]);
        let result = replay(&g, &payload);
        let failure = result.failure.expect("refused");
        assert!(failure.error.contains("directory"), "{}", failure.error);
        assert_eq!(dst.git(&["rev-parse", "HEAD"]), head);
        assert!(dst.path().join("a.txt").exists());
        assert!(!dst.path().join("b.txt").exists());
        assert_eq!(dst.git(&["status", "--porcelain"]), "");
    }

    #[test]
    fn commits_replay_refuses_a_directory_at_a_delete_target_up_front() {
        let dst = Repo::new("main");
        dst.write("a.txt", b"a\n");
        dst.write("gone/inner.txt", b"x\n");
        dst.commit("root", "2019-01-01T00:00:00+00:00");
        let payload = bob(
            "delete dir\n",
            vec![change("a.txt", FileChange::Modified, Some("changed\n")), change("gone", FileChange::Deleted, None)],
        );
        let g = dst.open();
        let plan = plan_commit_replay(&g, &payload);
        assert_eq!(plan.commits[0].files[1].skip_reason, Some(ReplaySkipReason::UnsafePath));
        let result = replay(&g, &payload);
        assert!(result.failure.is_some());
        assert!(result.created.is_empty());
        assert_eq!(fs::read_to_string(dst.path().join("a.txt")).unwrap(), "a\n");
        assert!(dst.path().join("gone/inner.txt").exists());
    }

    #[test]
    fn commits_replay_refuses_a_file_where_a_write_needs_a_directory() {
        let dst = Repo::new("main");
        dst.write("f", b"a file\n");
        dst.commit("root", "2019-01-01T00:00:00+00:00");
        let payload = bob(
            "under a file\n",
            vec![change("b.txt", FileChange::Added, Some("b\n")), change("f/x.txt", FileChange::Added, Some("x\n"))],
        );
        let g = dst.open();
        let plan = plan_commit_replay(&g, &payload);
        assert_eq!(plan.commits[0].files[1].skip_reason, Some(ReplaySkipReason::UnsafePath));
        let result = replay(&g, &payload);
        assert!(result.failure.is_some());
        assert!(!dst.path().join("b.txt").exists());
    }

    #[test]
    fn commits_replay_deleting_under_a_file_is_already_absent() {
        let dst = Repo::new("main");
        dst.write("f", b"a file\n");
        dst.commit("root", "2019-01-01T00:00:00+00:00");
        let payload = bob(
            "delete under a file\n",
            vec![change("b.txt", FileChange::Added, Some("b\n")), change("f/x.txt", FileChange::Deleted, None)],
        );
        let result = replay(&dst.open(), &payload);
        assert_eq!(result.failure, None);
        assert_eq!(dst.git(&["show", "HEAD:b.txt"]), "b");
    }

    #[test]
    fn commits_replay_keeps_an_empty_message() {
        let dst = Repo::new("main");
        dst.write("a.txt", b"a\n");
        dst.commit("root", "2019-01-01T00:00:00+00:00");
        let payload = bob("", vec![change("b.txt", FileChange::Added, Some("b\n"))]);
        let result = replay(&dst.open(), &payload);
        assert_eq!(result.failure, None);
        assert_eq!(dst.git(&["log", "-1", "--format=%B"]), "");
        assert_eq!(dst.git(&["show", "HEAD:b.txt"]), "b");
    }

    /// A write target that is a hard link alias of a Git directory's file:
    /// the replay's write REPLACES the directory entry, so `.git/config`
    /// keeps its bytes and the alias path ends up a regular file with the
    /// payload's content. Same on every OS — nothing reads a link count.
    #[cfg(unix)]
    #[test]
    fn a_replay_replaces_a_hard_link_alias_of_a_git_file() {
        let repo = Repo::new("main");
        repo.write("old.txt", b"base\n");
        repo.commit("init", "2020-01-01T00:00:00+00:00");
        let config = fs::read_to_string(repo.path().join(".git/config")).unwrap();
        fs::hard_link(repo.path().join(".git/config"), repo.path().join("alias.txt")).unwrap();
        let payload = CommitsPayload {
            commits: vec![CommitRecord {
                message: "alias\n".into(),
                author_name: "Author".into(),
                author_email: "author@example.invalid".into(),
                author_date: "2020-01-01T00:00:00+00:00".into(),
                files: vec![CommitFile {
                    path: "alias.txt".into(),
                    old_path: None,
                    change: FileChange::Added,
                    content: Some("owned\n".into()),
                    not_copied: None,
                    non_text: None,
                }],
            }],
        };
        let plan = plan_commit_replay(&repo.open(), &payload);
        assert_eq!(plan.commits[0].files[0].action, ReplayAction::Write);
        let result = replay(&repo.open(), &payload);
        assert_eq!(result.failure, None);
        assert_eq!(
            fs::read_to_string(repo.path().join(".git/config")).unwrap(),
            config,
            "the alias's other name is never written through"
        );
        assert_eq!(fs::read_to_string(repo.path().join("alias.txt")).unwrap(), "owned\n");

        // An alias that appears after the preview is replaced the same way.
        fs::remove_file(repo.path().join("alias.txt")).unwrap();
        fs::hard_link(repo.path().join(".git/config"), repo.path().join("alias.txt")).unwrap();
        let _ = replay(&repo.open(), &payload);
        assert_eq!(fs::read_to_string(repo.path().join(".git/config")).unwrap(), config);
        assert_eq!(fs::read_to_string(repo.path().join("alias.txt")).unwrap(), "owned\n");
    }

    /// The replay's write scope is the folder the user pasted into, not the
    /// whole repository: opening a subfolder refuses targets outside it,
    /// and only the repository root replays the whole repo.
    #[test]
    fn a_replay_scoped_to_a_subfolder_refuses_targets_outside_it() {
        let repo = Repo::new("main");
        repo.write("keep.txt", b"keep\n");
        repo.commit("init", "2020-01-01T00:00:00+00:00");
        fs::create_dir_all(repo.path().join("sub")).unwrap();
        let payload = CommitsPayload {
            commits: vec![CommitRecord {
                message: "both\n".into(),
                author_name: "Author".into(),
                author_email: "author@example.invalid".into(),
                author_date: "2020-01-01T00:00:00+00:00".into(),
                files: vec![
                    CommitFile {
                        path: "outside.txt".into(),
                        old_path: None,
                        change: FileChange::Added,
                        content: Some("out\n".into()),
                        not_copied: None,
                        non_text: None,
                    },
                    CommitFile {
                        path: "sub/inside.txt".into(),
                        old_path: None,
                        change: FileChange::Added,
                        content: Some("in\n".into()),
                        not_copied: None,
                        non_text: None,
                    },
                ],
            }],
        };
        // Scoped to the subfolder: the root-level target is refused before
        // anything is written.
        let err = plan_commit_replay_in(&repo.open(), &repo.path().join("sub"), &payload, &RunOptions::default())
            .unwrap_err();
        assert!(matches!(
            err,
            CommitError::OutsideScope { ref path, .. } if path == "outside.txt"
        ));
        assert!(!repo.path().join("outside.txt").exists());

        // Scoped to the repository root: the whole repo may be replayed.
        let plan = plan_commit_replay_in(&repo.open(), &repo.path(), &payload, &RunOptions::default()).unwrap();
        assert_eq!(plan.commits[0].files.len(), 2);
    }

    /// A scoped replay that deletes the opened folder's last file leaves the
    /// folder and its parents in place: the empty-directory cleanup is
    /// bounded by the opened scope (resolved, so a symlinked spelling of it
    /// — as macOS `/var` → `/private/var` — holds too) and never removes
    /// the scope folder itself. A whole-repository replay still prunes the
    /// folders it empties, up to the repository root.
    #[cfg(unix)]
    #[test]
    fn a_scoped_replay_deleting_the_last_file_keeps_the_opened_folder() {
        let deleting = |path: &str| CommitsPayload {
            commits: vec![CommitRecord {
                message: "remove\n".into(),
                author_name: "Author".into(),
                author_email: "author@example.invalid".into(),
                author_date: "2020-01-01T00:00:00+00:00".into(),
                files: vec![CommitFile {
                    path: path.into(),
                    old_path: None,
                    change: FileChange::Deleted,
                    content: None,
                    not_copied: None,
                    non_text: None,
                }],
            }],
        };

        // Scoped: parent/sub is opened, spelled through a symlink.
        let repo = Repo::new("main");
        repo.write("parent/sub/last.txt", b"last\n");
        repo.commit("init", "2020-01-01T00:00:00+00:00");
        let spelled = repo.dir.path().join("sub-link");
        std::os::unix::fs::symlink(repo.path().join("parent/sub"), &spelled).unwrap();
        let payload = deleting("parent/sub/last.txt");
        let git = repo.open();
        let guard = ReplaySession::lock(&git, &RunOptions::default()).unwrap();
        let session = ReplaySession::begin_in(&spelled, &payload, vec![guard])
            .map_err(|refused| refused.failure.as_ref().map(|f| f.error.clone()).unwrap_or_default())
            .unwrap();
        let (plan, state) = preview_state(&git, &payload);
        let result = session.run(&git, &payload, &plan, &state, &mut |_| {});
        assert_eq!(result.failure, None);
        assert!(!repo.path().join("parent/sub/last.txt").exists());
        assert!(repo.path().join("parent/sub").is_dir(), "the opened folder survives its last file");
        assert!(repo.path().join("parent").is_dir(), "folders above the scope are untouched");

        // Whole repository: the emptied folders below the root are pruned.
        let repo = Repo::new("main");
        repo.write("deep/nested/last.txt", b"last\n");
        repo.write("keep.txt", b"keep\n");
        repo.commit("init", "2020-01-01T00:00:00+00:00");
        let payload = deleting("deep/nested/last.txt");
        let result = replay(&repo.open(), &payload);
        assert_eq!(result.failure, None);
        assert!(!repo.path().join("deep").exists());
        assert!(repo.path().join("keep.txt").exists());
    }

    /// A bare repository kept inside the worktree is a Git directory: a
    /// replayed file landing in it is an unsafe-path skip, never written.
    #[test]
    fn replay_never_writes_into_a_git_directory_inside_the_worktree() {
        let repo = Repo::new("main");
        repo.write("vendor/lib.git/HEAD", b"ref: refs/heads/main\n");
        fs::create_dir_all(repo.path().join("vendor/lib.git/objects")).unwrap();
        fs::create_dir_all(repo.path().join("vendor/lib.git/refs")).unwrap();
        repo.write("vendor/lib.git/hooks/.keep", b"");
        repo.commit("init", "2020-01-01T00:00:00+00:00");
        let file = |path: &str| CommitFile {
            path: path.into(),
            old_path: None,
            change: FileChange::Added,
            content: Some("x\n".into()),
            not_copied: None,
            non_text: None,
        };
        let payload = CommitsPayload {
            commits: vec![CommitRecord {
                message: "hooks\n".into(),
                author_name: "Author".into(),
                author_email: "author@example.invalid".into(),
                author_date: "2020-01-01T00:00:00+00:00".into(),
                files: vec![file("vendor/lib.git/hooks/pre-commit"), file("ok.txt")],
            }],
        };
        let plan = plan_commit_replay(&repo.open(), &payload);
        let files = &plan.commits[0].files;
        assert_eq!(files[0].skip_reason, Some(ReplaySkipReason::UnsafePath));
        assert_eq!(files[1].action, ReplayAction::Write);
        let result = replay(&repo.open(), &payload);
        assert_eq!(result.failure, None);
        assert!(!repo.path().join("vendor/lib.git/hooks/pre-commit").exists());
        assert_eq!(fs::read(repo.path().join("ok.txt")).unwrap(), b"x\n");
    }

    #[test]
    fn freshness_targets_follow_the_planner_rules() {
        let repo = Repo::new("main");
        repo.write("old.txt", b"old content\n");
        repo.write("bad_utf8.txt", &[0xff, 0xfe, 0xfd]);
        repo.commit("init", "2020-01-01T00:00:00+00:00");

        #[cfg(unix)]
        {
            repo.write("other/x.txt", b"x\n");
            std::os::unix::fs::symlink("other", repo.path().join("symdir")).unwrap();
        }

        #[allow(unused_mut)]
        let mut files = vec![
            // NotCopied
            CommitFile {
                path: "bin.dat".into(),
                old_path: None,
                change: FileChange::Added,
                content: None,
                not_copied: Some(NotCopiedReason::Binary),
                non_text: None,
            },
            // 一般 Write
            CommitFile {
                path: "write.txt".into(),
                old_path: None,
                change: FileChange::Added,
                content: Some("write\n".into()),
                not_copied: None,
                non_text: None,
            },
            // rename
            CommitFile {
                path: "renamed.txt".into(),
                old_path: Some("old.txt".into()),
                change: FileChange::Renamed,
                content: Some("renamed\n".into()),
                not_copied: None,
                non_text: None,
            },
            // 非 UTF-8 目標 (NonUtf8Target)
            CommitFile {
                path: "bad_utf8.txt".into(),
                old_path: None,
                change: FileChange::Modified,
                content: Some("utf8 payload\n".into()),
                not_copied: None,
                non_text: None,
            },
        ];

        #[cfg(unix)]
        files.push(CommitFile {
            path: "symdir/x.txt".into(),
            old_path: None,
            change: FileChange::Added,
            content: Some("sub\n".into()),
            not_copied: None,
            non_text: None,
        });

        let payload = CommitsPayload {
            commits: vec![CommitRecord {
                message: "test targets\n".into(),
                author_name: "Author".into(),
                author_email: "author@example.invalid".into(),
                author_date: "2020-01-01T00:00:00+00:00".into(),
                files,
            }],
        };

        let plan = plan_commit_replay(&repo.open(), &payload);
        let planned_files = &plan.commits[0].files;

        // 1. NotCopied 產出 0 個
        assert_eq!(planned_files[0].skip_reason, Some(ReplaySkipReason::NotCopied));
        assert_eq!(planned_files[0].freshness_targets().count(), 0);

        // 2. 一般 Write 產出 (abs, path)
        assert_eq!(planned_files[1].action, ReplayAction::Write);
        let write_targets = planned_files[1].freshness_targets().collect::<Vec<_>>();
        assert_eq!(write_targets.len(), 1);
        assert_eq!(write_targets[0], (planned_files[1].absolute_path.as_ref().unwrap(), "write.txt"));

        // 3. rename 另外產出 (old_abs, old_path)
        assert_eq!(planned_files[2].action, ReplayAction::Write);
        let rename_targets = planned_files[2].freshness_targets().collect::<Vec<_>>();
        assert_eq!(rename_targets.len(), 2);
        assert_eq!(rename_targets[0], (planned_files[2].absolute_path.as_ref().unwrap(), "renamed.txt"));
        assert_eq!(rename_targets[1], (planned_files[2].old_absolute_path.as_ref().unwrap(), "old.txt"));

        // 4. 非 UTF-8 目標（NonUtf8Target）只產出目標
        assert_eq!(planned_files[3].skip_reason, Some(ReplaySkipReason::NonUtf8Target));
        let non_utf8_targets = planned_files[3].freshness_targets().collect::<Vec<_>>();
        assert_eq!(non_utf8_targets.len(), 1);
        assert_eq!(non_utf8_targets[0], (planned_files[3].absolute_path.as_ref().unwrap(), "bad_utf8.txt"));

        // 5. 經過 symlink 父目錄的 UnsafePath 產出 0 個（unix）
        #[cfg(unix)]
        {
            assert_eq!(planned_files[4].skip_reason, Some(ReplaySkipReason::UnsafePath));
            assert_eq!(planned_files[4].freshness_targets().count(), 0);
        }
    }

    fn file_plan(path: &str, action: ReplayAction, existed: bool, conflict: Option<LayoutConflict>) -> FilePlan {
        FilePlan {
            path: path.into(),
            old_path: None,
            change: FileChange::Modified,
            action,
            existed,
            old_existed: false,
            not_copied: None,
            skip_reason: None,
            layout_conflict: conflict,
            absolute_path: None,
            old_absolute_path: None,
            before: ReplayContentSource::default(),
            old_before: ReplayContentSource::default(),
            non_text_size: None,
        }
    }

    #[test]
    fn overwrites_existing_is_a_write_onto_an_existing_target_without_a_conflict() {
        assert!(file_plan("a.txt", ReplayAction::Write, true, None).overwrites_existing());
        assert!(!file_plan("a.txt", ReplayAction::Write, false, None).overwrites_existing());
        assert!(!file_plan("a.txt", ReplayAction::Delete, true, None).overwrites_existing());
        assert!(!file_plan("a.txt", ReplayAction::Skip, true, None).overwrites_existing());
        assert!(!file_plan("a.txt", ReplayAction::Write, true, Some(LayoutConflict::CaseAlias)).overwrites_existing());
    }

    #[test]
    fn existing_writes_counts_a_path_once_across_commits() {
        let commit = |files: Vec<FilePlan>| CommitPlan {
            message: String::new(),
            author_name: String::new(),
            author_email: String::new(),
            author_date: String::new(),
            files,
        };
        let plan = CommitReplayPlan {
            root: PathBuf::new(),
            commits: vec![
                commit(vec![
                    file_plan("a.txt", ReplayAction::Write, true, None),
                    file_plan("b.txt", ReplayAction::Write, false, None),
                ]),
                commit(vec![file_plan("a.txt", ReplayAction::Write, true, None)]),
            ],
        };
        assert_eq!(plan.existing_writes(), std::collections::BTreeSet::from(["a.txt"]));
    }

    fn bytes_less_rename(old: &str, new: &str) -> CommitFile {
        CommitFile {
            path: new.into(),
            old_path: Some(old.into()),
            change: FileChange::Renamed,
            content: None,
            not_copied: Some(NotCopiedReason::Binary),
            non_text: None,
        }
    }

    fn record(message: &str, files: Vec<CommitFile>) -> CommitRecord {
        CommitRecord {
            message: message.into(),
            author_name: "Author".into(),
            author_email: "author@example.invalid".into(),
            author_date: "2020-01-01T00:00:00+00:00".into(),
            files,
        }
    }

    /// A -> B then B -> C without bytes: B exists only in the simulated layout, so the preview must still see
    /// that step 2 replaces the destination's own C and ask for overwrite consent.
    #[test]
    fn consecutive_bytes_less_renames_ask_before_overwriting() {
        let repo = Repo::new("main");
        repo.write("A.bin", &[0, 1, 2, 255]);
        repo.write("C.bin", &[9, 9, 0, 9]);
        repo.commit("init", "2020-01-01T00:00:00+00:00");
        let payload = CommitsPayload {
            commits: vec![
                record("one\n", vec![bytes_less_rename("A.bin", "B.bin")]),
                record("two\n", vec![bytes_less_rename("B.bin", "C.bin")]),
            ],
        };
        let plan = plan_commit_replay(&repo.open(), &payload);
        let second = &plan.commits[1].files[0];
        assert_eq!(second.action, ReplayAction::Write, "{second:?}");
        assert_eq!(second.non_text_size, Some(4));
        assert_eq!(plan.existing_writes(), std::collections::BTreeSet::from(["C.bin"]));
    }

    /// A skipped bytes-less rename moves nothing and must not abort the commit's other changes or later commits.
    #[cfg(unix)]
    #[test]
    fn skipped_bytes_less_rename_does_not_abort_the_replay() {
        let repo = Repo::new("main");
        repo.write("A.bin", &[0, 1, 2, 255]);
        repo.write("other/keep.txt", b"keep\n");
        std::os::unix::fs::symlink("other", repo.path().join("linked")).unwrap();
        repo.commit("init", "2020-01-01T00:00:00+00:00");
        let text = |path: &str| CommitFile {
            path: path.into(),
            old_path: None,
            change: FileChange::Added,
            content: Some("x\n".into()),
            not_copied: None,
            non_text: None,
        };
        let payload = CommitsPayload {
            commits: vec![
                record("one\n", vec![bytes_less_rename("A.bin", "linked/B.bin"), text("ok.txt")]),
                record("two\n", vec![text("later.txt")]),
            ],
        };
        let result = replay(&repo.open(), &payload);
        assert_eq!(result.failure, None);
        assert_eq!(result.created.len(), 2);
        assert!(repo.path().join("ok.txt").exists());
        assert!(repo.path().join("later.txt").exists());
        assert!(repo.path().join("A.bin").exists());
    }
}
