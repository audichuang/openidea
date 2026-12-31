//! Clipboard copy / paste in the snip-sync / ClipCode format (`ide-clip`): the
//! file payload ClipCode (IntelliJ, VS Code) restores, and the commit payload
//! that replays commits in another repository. The frontend decides what
//! reaches the system clipboard; these commands build the text (a large one stays here, see
//! [`ClipText`]) and plan / apply a paste of it.

use crate::Host;
use crate::project::Project;
use ide_clip::commits::CommitNonTextOptions;
use ide_clip::commits::{self, CommitsPayload, FilePlan, ReplaySkipReason};
use ide_clip::gitrun::RunOptions;
use ide_clip::gitsrc::{Git, GitSource};
use ide_clip::measure::{CopiedFile, MeasuredFile, measure};
use ide_clip::nontext::NonTextSummary;
use ide_clip::restore::{
    FsProbe, NOT_KEPT, RestoreBase, RestoreSelection, SkipReason, suggest_folder_match, suggest_restore_base,
};
use ide_clip::settings::{NonTextMode, Settings};
use ide_clip::transfer::{
    self, CLIPBOARD_PAYLOAD_MAX, CanonicalRootId, ChangedItems, CommitReplayPreview, ExportItem, ExportSelection,
    ImportMapping, SKIPPED_PATHS_SHOWN, TransferError, TransferImportPlan, WalkRefusals, changed_items,
    changed_items_of_commits, copy_selection_detailed, selection_from_paths_or_refused,
};
use ide_command::command;
use ide_core::{IdeError, IdeResult};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use super::blocking;

/// Version Control › ClipCode as the payload engine reads it (the plugins' keys).
pub fn clip_settings(s: &ide_core::settings::ClipCodeSettings) -> Settings {
    ide_clip::settings::normalize(&serde_json::to_value(s).unwrap_or_default())
}

fn err(e: impl std::fmt::Display) -> IdeError {
    IdeError::invalid(e.to_string())
}

/// Which uncommitted side a Commit tool window copy reads.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ClipChangeSide {
    /// Working tree and index together, as the change list shows them.
    Working,
    Staged,
    Unstaged,
}

/// What a copy takes. Paths are absolute; `paths` of a git source narrow it to
/// those files (empty: all of them).
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ClipCopySource {
    /// Files and folders as they are on disk (Project tool window).
    Files { paths: Vec<PathBuf> },
    /// Uncommitted changes, labelled `[NEW]` / `[MODIFIED]` / `[DELETED]` / `[MOVED]`.
    Changes { paths: Vec<PathBuf>, side: ClipChangeSide },
    /// The files a commit changed, at that commit.
    CommitFiles { repo: PathBuf, rev: String, paths: Vec<PathBuf> },
    /// The files changed between two revisions (`base`..`tip` endpoints), at `tip`.
    Range {
        repo: PathBuf,
        base: String,
        tip: String,
        paths: Vec<PathBuf>,
        /// In PR views, spell files relative to a selected linked worktree.
        #[serde(default, rename = "repoRelative")]
        #[specta(optional)]
        repo_relative: bool,
    },
    /// [`Self::Range`] in each of several repositories as one copy, spelled like `Changes` across them.
    Ranges { ranges: Vec<ClipRange> },
    /// The files changed between a root commit's empty base and `tip`, at `tip`
    /// (a range whose oldest commit has no parent).
    RootRange { repo: PathBuf, tip: String, paths: Vec<PathBuf> },
    /// The union of the files each of `revs` (newest first) changed, each read as of
    /// the newest listed commit that touches it (`[DELETED]` when deleted there).
    CommitList { repo: PathBuf, revs: Vec<String>, paths: Vec<PathBuf> },
    /// Commits for replay: `selected` must be one first-parent chain ending at `tip`.
    /// `paths` narrows them to those files; a commit that keeps none is left out.
    Commits {
        repo: PathBuf,
        tip: String,
        selected: Vec<String>,
        #[serde(default)]
        #[specta(optional)]
        paths: Vec<PathBuf>,
    },
    /// The first-parent commits of `base`..`tip`, for replay (a pull request's commits).
    CommitRange { repo: PathBuf, base: String, tip: String },
}

/// One repository of [`ClipCopySource::Ranges`].
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ClipRange {
    pub repo: PathBuf,
    pub base: String,
    pub tip: String,
}

/// Whether a copy carries non-text files as Base64 (`docs/clipcode/non-text-files.md`).
/// A copy that finds some reports them in [`ClipCopyResult::non_text`]; the UI asks, then
/// copies again with `Include`. Never stored.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ClipNonTextMode {
    /// Today's payload: non-text files are left out.
    #[default]
    Exclude,
    Include,
}

impl From<ClipNonTextMode> for NonTextMode {
    fn from(m: ClipNonTextMode) -> Self {
        match m {
            ClipNonTextMode::Exclude => NonTextMode::Exclude,
            ClipNonTextMode::Include => NonTextMode::Include,
        }
    }
}

/// How many non-text files (and unreadable paths) a copy result lists by name.
const LISTED_FILES: usize = 10;

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ClipNonTextFile {
    /// The path as the payload spells it.
    pub path: String,
    /// Raw bytes.
    pub size: f64,
}

/// What the copy dialog shows. Under `Exclude` it is what `Include` would add.
#[derive(Clone, Debug, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ClipNonTextSummary {
    /// Non-text files within the non-text limit.
    pub count: u32,
    /// Σ raw size of those files.
    pub total_bytes: f64,
    /// The payload size with them included.
    pub estimated_include_bytes: f64,
    /// The first 10, in payload order.
    pub files: Vec<ClipNonTextFile>,
    /// Non-text files over the non-text limit: not copied either way.
    pub over_limit_count: u32,
    /// Files over both per-file limits: never read, copied as size placeholders.
    pub unread_over_limit_count: u32,
    /// The larger per-file limit in bytes, which those files exceed.
    pub unread_limit_bytes: f64,
    /// The estimate is over the whole-payload limit: `Include` would fail.
    pub exceeds_payload_cap: bool,
    /// The `headerFormat` cannot be escaped: `Include` would write Base64 lines that read as file headers.
    pub header_cannot_be_escaped: bool,
}

fn non_text_summary(s: &NonTextSummary) -> ClipNonTextSummary {
    ClipNonTextSummary {
        count: n(s.count()),
        total_bytes: s.total_bytes as f64,
        estimated_include_bytes: s.estimated_include_payload_bytes as f64,
        files: s
            .files
            .iter()
            .take(LISTED_FILES)
            .map(|f| ClipNonTextFile { path: f.path.clone(), size: f.size as f64 })
            .collect(),
        over_limit_count: n(s.over_limit_count),
        unread_over_limit_count: n(s.unread_over_limit_count),
        unread_limit_bytes: s.unread_limit_bytes as f64,
        exceeds_payload_cap: s.estimated_include_payload_bytes > CLIPBOARD_PAYLOAD_MAX,
        header_cannot_be_escaped: s.header_cannot_be_escaped,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ClipCopyResult {
    /// The clipboard text; empty when `held`.
    pub text: String,
    /// See [`ClipText::held`].
    pub held: Option<u32>,
    /// `files` or `commits`.
    pub mode: String,
    pub files: u32,
    pub commits: u32,
    /// UTF-16 code units, as ClipCode counts them.
    pub chars: u32,
    pub lines: u32,
    pub words: u32,
    pub tokens: u32,
    /// Raw size in bytes of the largest file whose content the payload carries
    /// (text content bytes; a non-text file carried as Base64 counts its raw bytes).
    pub largest_file_bytes: f64,
    /// Files left out: unreadable, not UTF-8, over the size limit, or (commit
    /// mode) binary / symlink files whose change the replay cannot carry.
    pub skipped: u32,
    /// Of `skipped`: over the size limit (copied as a placeholder).
    pub skipped_size: u32,
    /// Of `skipped`: binary, not UTF-8 or unreadable.
    pub skipped_unreadable: u32,
    /// Settings › ClipCode › "Show notification after copying".
    pub notify: bool,
    /// Non-text files found (see [`ClipNonTextSummary`]).
    pub non_text: ClipNonTextSummary,
    /// Of `files`: non-text files carried as Base64 (`Include` only).
    pub non_text_copied: u32,
    /// The first 10 files counted in `skippedUnreadable` that were unreadable, by payload path
    /// (files mode; commits mode names none).
    pub skipped_unreadable_paths: Vec<String>,
    /// Of `skipped`: files whose name the payload cannot carry portably (a backslash, a double quote, a tab
    /// or another refused character), not unreadable ones.
    pub skipped_unportable: u32,
    /// The first 10 of them by their real names (files mode).
    pub skipped_unportable_paths: Vec<String>,
    /// Of `skipped`: symlinks to a folder inside a copied folder, which are not followed.
    pub skipped_symlink_dirs: u32,
    /// The first 10 of them (files mode).
    pub skipped_symlink_dir_paths: Vec<String>,
    /// Files the ClipCode filter rules left out (files mode), not counted in `skipped`.
    pub filtered: u32,
}

impl ClipCopyResult {
    /// A files result that copied nothing, for a selection that was refused whole.
    fn empty() -> Self {
        Self {
            text: String::new(),
            held: None,
            mode: "files".into(),
            files: 0,
            commits: 0,
            chars: 0,
            lines: 0,
            words: 0,
            tokens: 0,
            largest_file_bytes: 0.0,
            skipped: 0,
            skipped_size: 0,
            skipped_unreadable: 0,
            notify: true,
            non_text: ClipNonTextSummary::default(),
            non_text_copied: 0,
            skipped_unreadable_paths: Vec::new(),
            skipped_unportable: 0,
            skipped_unportable_paths: Vec::new(),
            skipped_symlink_dirs: 0,
            skipped_symlink_dir_paths: Vec::new(),
            filtered: 0,
        }
    }
}

fn n(v: usize) -> u32 {
    u32::try_from(v).unwrap_or(u32::MAX)
}

fn repo_root(path: &Path, opts: &RunOptions) -> IdeResult<PathBuf> {
    let dir = if path.is_dir() { path } else { path.parent().unwrap_or(path) };
    let git = Git::open_with(dir, opts).map_err(err)?;
    Ok(git.root().to_path_buf())
}

/// Relative paths (to `root`, `/`-separated) of `paths` under it.
fn rel_set(root: &Path, paths: &[PathBuf]) -> BTreeSet<String> {
    let canon = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    paths
        .iter()
        .filter_map(|p| {
            let rel = p.strip_prefix(root).or_else(|_| p.strip_prefix(&canon)).ok().or_else(|| {
                // Spelled through a symlink to the repository (upstream PR 10373): what lies inside it keeps
                // the name Git records, never a symlink's target.
                let entry = p.ancestors().find(|a| std::fs::canonicalize(a).is_ok_and(|c| c == canon))?;
                p.strip_prefix(entry).ok()
            })?;
            Some(rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"))
        })
        .collect()
}

/// The changes a Git copy found: every listed item (portable or not) and the paths dropped because their name
/// is not UTF-8, spelled lossily and relative to the repository root.
struct GitItems {
    items: Vec<ExportItem>,
    /// (repository root, lossy path relative to it).
    non_utf8: Vec<(PathBuf, String)>,
}

/// The labelled changes of `source` in each repository of `paths` (or `repo`), narrowed to `paths`.
fn git_items(
    repos: &[(PathBuf, Vec<PathBuf>)],
    source: impl Fn() -> GitSource,
    opts: &RunOptions,
) -> IdeResult<GitItems> {
    let mut found = GitItems { items: Vec::new(), non_utf8: Vec::new() };
    for (root, paths) in repos {
        let git = Git::open_with(root, opts).map_err(err)?;
        let id = CanonicalRootId::new(git.root()).map_err(err)?;
        let changed = changed_items(&id, &git, &source(), opts).map_err(err)?;
        let narrowed = narrow(&id, changed, &rel_set(git.root(), paths), paths.is_empty());
        found.items.extend(narrowed.items);
        found.non_utf8.extend(narrowed.non_utf8);
    }
    Ok(found)
}

/// The part of `changed` inside the `wanted` paths (repo-relative), or all of it.
fn narrow(id: &CanonicalRootId, changed: ChangedItems, wanted: &BTreeSet<String>, all: bool) -> GitItems {
    let selected = |rel: &str| all || ide_clip::paths::is_under(wanted, rel);
    let non_utf8 = changed.non_utf8_paths.into_iter().filter(|p| selected(p));
    GitItems {
        non_utf8: non_utf8.map(|p| (id.path().to_path_buf(), p)).collect(),
        items: changed.items.into_iter().filter(|i| selected(&i.relative_path)).collect(),
    }
}

/// A Git copy (changes, a commit, a range, a commit list) of `found`. A changed path whose name a header cannot
/// carry (`is_exportable_relative_path`, not UTF-8 included) is skipped and named under "Name not portable"; the
/// rest is copied. When nothing is left the result is empty and names them (the UI says "Nothing to copy").
fn git_copy(
    project: &Path,
    content_roots: &[PathBuf],
    found: GitItems,
    settings: &Settings,
    mode: ClipNonTextMode,
    opts: &RunOptions,
) -> IdeResult<ClipCopyResult> {
    git_copy_spelled(project, content_roots, found, settings, mode, false, opts)
}

/// [`git_copy`]; `worktree_relative` spells each file by its path in its repository (see [`worktree_selection`]).
fn git_copy_spelled(
    project: &Path,
    content_roots: &[PathBuf],
    found: GitItems,
    settings: &Settings,
    mode: ClipNonTextMode,
    worktree_relative: bool,
    opts: &RunOptions,
) -> IdeResult<ClipCopyResult> {
    // Named as the payload would spell them: relative to the project when the repository is inside it.
    let project_canon = dunce::canonicalize(project).unwrap_or_else(|_| project.to_path_buf());
    let shown = |root: &Path, rel: String| shown_in(&project_canon, root, rel);
    let mut refusals = WalkRefusals::default();
    for (root, name) in found.non_utf8 {
        refusals.unportable(shown(&root, name));
    }
    let portable = |i: &ExportItem| portable(&project_canon, i, worktree_relative);
    let (items, unportable): (Vec<_>, Vec<_>) = found.items.into_iter().partition(portable);
    for item in unportable {
        refusals.unportable(shown(item.root.path(), item.relative_path));
    }
    let skipped = refusals.unportable;
    if items.is_empty() && skipped > 0 {
        return Ok(refused_result(skipped, Vec::new(), refusals, settings));
    }
    let sel = if worktree_relative {
        worktree_selection(project, content_roots, items)?
    } else {
        git_selection(project, content_roots, items)?
    };
    file_copy(sel, skipped, Vec::new(), refusals, settings, mode, opts)
}

/// `rel` of the repository `root` as the payload spells it: relative to the project when `root` is inside it.
fn shown_in(project_canon: &Path, root: &Path, rel: String) -> String {
    match root.strip_prefix(project_canon) {
        Ok(sub) if !sub.as_os_str().is_empty() => format!("{}/{rel}", sub.to_string_lossy().replace('\\', "/")),
        _ => rel,
    }
}

/// Whether a copy can carry `item`'s name. The header carries the repository's folder too: inside the project its
/// project-relative path follows the same rule; outside, the absolute path is spelled, which must hold no control
/// character (a newline would start a forged header).
fn portable(project_canon: &Path, item: &ExportItem, worktree_relative: bool) -> bool {
    let (root, rel) = (item.root.path(), &item.relative_path);
    ide_clip::paths::is_exportable_relative_path(rel)
        && (worktree_relative
            || match root.strip_prefix(project_canon) {
                Ok(sub) if !sub.as_os_str().is_empty() => {
                    ide_clip::paths::is_exportable_relative_path(&shown_in(project_canon, root, rel.clone()))
                }
                Ok(_) => true,
                Err(_) => !root.to_string_lossy().chars().any(char::is_control),
            })
}

/// A files result that copied nothing because every selected path was skipped: it names what was skipped, which
/// the UI reports as "Nothing to copy" (an error would reach the user as a raw `IpcError`).
fn refused_result(
    skipped: usize,
    skipped_paths: Vec<String>,
    refusals: WalkRefusals,
    settings: &Settings,
) -> ClipCopyResult {
    let unreadable = skipped.saturating_sub(refusals.unportable + refusals.symlink_dirs);
    ClipCopyResult {
        mode: "files".into(),
        skipped: n(skipped),
        skipped_unreadable: n(unreadable),
        skipped_unreadable_paths: skipped_paths.into_iter().take(SKIPPED_PATHS_SHOWN).collect(),
        skipped_unportable: n(refusals.unportable),
        skipped_unportable_paths: refusals.unportable_paths,
        skipped_symlink_dirs: n(refusals.symlink_dirs),
        skipped_symlink_dir_paths: refusals.symlink_dir_paths,
        notify: settings.show_copy_notification,
        ..ClipCopyResult::empty()
    }
}

/// `paths` grouped by repository, in first-seen order.
fn by_repo(paths: &[PathBuf], opts: &RunOptions) -> IdeResult<Vec<(PathBuf, Vec<PathBuf>)>> {
    let mut out: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
    for p in paths {
        let root = repo_root(p, opts)?;
        match out.iter_mut().find(|(r, _)| *r == root) {
            Some((_, list)) => list.push(p.clone()),
            None => out.push((root, vec![p.clone()])),
        }
    }
    Ok(out)
}

/// The root a selected path outside every project root is read under: its repository, else its folder (a
/// file's parent). A folder that cannot be listed is not a root: it is read from its parent, where the copy
/// skips and names it instead of failing.
/// `p` with `.` and `..` resolved lexically, as the copy reads it.
fn lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

/// A component of `p` names Git metadata (`.git` in any spelling Windows reads as one).
fn names_git(p: &Path) -> bool {
    p.components().any(|c| ide_clip::paths::has_git_segment(&c.as_os_str().to_string_lossy()))
}

/// `p` below the project or one of its content roots, else the whole path: where Git metadata is looked for.
/// The roots' own ancestors may be named `.git` (a linked worktree kept under `.git/`).
fn below_roots(project: &Path, content_roots: &[PathBuf], p: &Path) -> PathBuf {
    let p = lexical(p);
    std::iter::once(project)
        .chain(content_roots.iter().map(PathBuf::as_path))
        .find_map(|r| p.strip_prefix(r).ok().map(Path::to_path_buf))
        .unwrap_or(p)
}

fn outside_root(p: &Path, opts: &RunOptions) -> PathBuf {
    let at = if p.is_dir() && std::fs::read_dir(p).is_err() { p.parent().unwrap_or(p) } else { p };
    repo_root(at, opts)
        .unwrap_or_else(|_| if at.is_dir() { at.to_path_buf() } else { at.parent().unwrap_or(at).to_path_buf() })
}

fn file_copy(
    sel: ExportSelection,
    primary_skipped: usize,
    primary_skipped_paths: Vec<String>,
    primary_refusals: WalkRefusals,
    settings: &Settings,
    mode: ClipNonTextMode,
    opts: &RunOptions,
) -> IdeResult<ClipCopyResult> {
    let sel = sel.with_non_text(mode.into());
    let report = copy_selection_detailed(sel, settings, opts, |_| {}).map_err(|e| match e {
        TransferError::EmptySelection => IdeError::invalid("Nothing to copy: every selected file was skipped"),
        e => err(e),
    })?;
    let o = report.outcome;
    let mut refusals = report.skip_detail;
    let primary_refusals_count = primary_refusals.unportable + primary_refusals.symlink_dirs;
    refusals.merge(primary_refusals);
    // A result that copied no file (every file skipped, only size placeholders, or only non-text
    // files that Exclude left out) is still a result: it names what was skipped and carries the
    // non-text summary, so the UI can ask first or say "Nothing to copy" without touching the
    // clipboard.
    Ok(ClipCopyResult {
        mode: "files".into(),
        files: n(o.copied),
        commits: 0,
        chars: n(o.chars),
        lines: n(o.lines),
        words: n(o.words),
        tokens: n(o.tokens),
        largest_file_bytes: o.largest_file_bytes as f64,
        skipped: n(o.skipped + primary_skipped),
        skipped_size: n(report.skipped_file_size),
        // `primary_skipped` counts the selection's refusals, unportable names included.
        skipped_unreadable: n((report.skipped_unreadable + primary_skipped).saturating_sub(primary_refusals_count)),
        notify: settings.show_copy_notification,
        non_text: non_text_summary(&o.non_text),
        non_text_copied: n(o.non_text_files),
        skipped_unreadable_paths: report
            .skipped_unreadable_paths
            .into_iter()
            .chain(primary_skipped_paths)
            .take(SKIPPED_PATHS_SHOWN)
            .collect(),
        skipped_unportable: n(refusals.unportable),
        skipped_unportable_paths: refusals.unportable_paths,
        skipped_symlink_dirs: n(refusals.symlink_dirs),
        skipped_symlink_dir_paths: refusals.symlink_dir_paths,
        filtered: n(report.filtered),
        text: o.payload,
        held: None,
    })
}

/// A selection of git items (rooted at their repositories, which the export
/// reads) whose headers and `clipcode-root` line are anchored on `project` and
/// its `content_roots`, as ClipCode's `ClipboardPathResolver.fromProject`
/// spells every copy.
fn git_selection(project: &Path, content_roots: &[PathBuf], items: Vec<ExportItem>) -> IdeResult<ExportSelection> {
    if items.is_empty() {
        return Err(IdeError::invalid("Nothing to copy"));
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    for item in &items {
        let root = item.root.path().to_path_buf();
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    ExportSelection::anchored(roots, None, project, content_roots, &[], items).map_err(err)
}

/// A PR copy of a linked worktree of the project's own repository: headers are the paths Git gives
/// relative to the worktree, while the filters and the `clipcode-root` line stay those of the
/// project-anchored copy, so rules and paste routing see what the Git Log copy of the commit does.
fn worktree_selection(project: &Path, content_roots: &[PathBuf], items: Vec<ExportItem>) -> IdeResult<ExportSelection> {
    let Some(root) = items.first().map(|i| i.root.path().to_path_buf()) else {
        return Err(IdeError::invalid("Nothing to copy"));
    };
    let project = dunce::canonicalize(project).unwrap_or_else(|_| project.to_path_buf());
    // As the anchored copy: the project's name unless another content root exists (an empty name writes no line).
    let alone = content_roots.iter().filter_map(|r| dunce::canonicalize(r).ok()).all(|r| r == project);
    let name = if alone { ide_clip::paths::source_root_name(&[&project]) } else { Some(String::new()) };
    Ok(ExportSelection::new(vec![root.clone()], Some(root), items)
        .map_err(err)?
        .with_filter_root(Some(project))
        .with_source_root(name))
}

/// Whether `root` is a linked worktree of the repository holding `project` (not of a nested one).
fn is_project_worktree(project: &Path, root: &Path) -> IdeResult<bool> {
    let canon = |p: PathBuf| dunce::canonicalize(&p).unwrap_or(p);
    let Some(worktree) = ide_vcs::Repo::discover(root)? else { return Ok(false) };
    let [git_dir, common_dir] = worktree.metadata_dirs()?.map(canon);
    if git_dir == common_dir {
        return Ok(false);
    }
    let Some(main) = ide_vcs::Repo::discover(project)? else { return Ok(false) };
    let [_, project_common] = main.metadata_dirs()?.map(canon);
    Ok(common_dir == project_common)
}

fn commit_result(export: commits::CommitExport, settings: &Settings) -> ClipCopyResult {
    let files = || export.payload.commits.iter().flat_map(|c| &c.files);
    // Carried non-text files keep their `notCopied` reason on the wire: not skipped.
    let carried = files().filter(|f| f.non_text.is_some()).count();
    let largest_file_bytes = files()
        .map(|f| {
            if let Some(nt) = &f.non_text {
                nt.size
            } else if let Some(text) = &f.content {
                text.len() as u64
            } else {
                0
            }
        })
        .max()
        .unwrap_or(0);
    let not_copied = files().filter(|f| f.not_copied.is_some()).count().saturating_sub(carried);
    let stats = ide_clip::stats::payload_stats(&export.text);
    ClipCopyResult {
        mode: "commits".into(),
        files: n(files().count()),
        commits: n(export.payload.commits.len()),
        chars: n(stats.chars),
        lines: n(stats.lines),
        words: n(stats.words),
        tokens: n(stats.tokens),
        largest_file_bytes: largest_file_bytes as f64,
        skipped: n(not_copied),
        skipped_size: 0,
        skipped_unreadable: n(not_copied),
        notify: settings.show_copy_notification,
        non_text: non_text_summary(&export.non_text),
        non_text_copied: n(carried),
        skipped_unreadable_paths: Vec::new(),
        skipped_unportable: 0,
        skipped_unportable_paths: Vec::new(),
        skipped_symlink_dirs: 0,
        skipped_symlink_dir_paths: Vec::new(),
        filtered: 0,
        text: export.text,
        held: None,
    }
}

/// Builds the clipboard text for `source`. Every file copy is anchored on
/// `project` by default: headers are relative to it and its name is the
/// `clipcode-root` line. A PR view spells a linked worktree of the project's repository relative to it.
pub fn copy(project: &Path, source: ClipCopySource, settings: &Settings) -> IdeResult<ClipCopyResult> {
    copy_in(project, &[], source, settings)
}

/// [`copy`] with the non-text choice.
pub fn copy_with(
    project: &Path,
    source: ClipCopySource,
    settings: &Settings,
    non_text: ClipNonTextMode,
) -> IdeResult<ClipCopyResult> {
    copy_in_with(project, &[], source, settings, non_text)
}

/// [`copy`] for a project whose roots also include `content_roots` (workspace
/// members or Project Structure content roots).
pub fn copy_in(
    project: &Path,
    content_roots: &[PathBuf],
    source: ClipCopySource,
    settings: &Settings,
) -> IdeResult<ClipCopyResult> {
    let result = copy_in_with(project, content_roots, source, settings, ClipNonTextMode::Exclude)?;
    // Today's contract: no copied file is nothing to copy, even when a size placeholder or the
    // non-text files found make the payload text non-empty (`copy_in_with` reports them instead).
    if result.files == 0 && (result.mode == "files" || result.text.is_empty()) {
        return Err(IdeError::invalid("Nothing to copy"));
    }
    Ok(result)
}

/// The files a copy of commits' full source takes, narrowed to its `paths`. An error when the commits
/// change nothing.
fn commit_items(source: &ClipCopySource, opts: &RunOptions) -> IdeResult<GitItems> {
    let all = Vec::new();
    let (paths, found) = match source {
        ClipCopySource::Ranges { ranges } => {
            let mut found = GitItems { items: Vec::new(), non_utf8: Vec::new() };
            for r in ranges {
                let source = || GitSource::Range(r.base.clone(), r.tip.clone());
                let part = git_items(&[(repo_root(&r.repo, opts)?, Vec::new())], source, opts)?;
                found.items.extend(part.items);
                found.non_utf8.extend(part.non_utf8);
            }
            (&all, found)
        }
        ClipCopySource::CommitFiles { repo, rev, paths } => {
            (paths, git_items(&[(repo_root(repo, opts)?, paths.clone())], || GitSource::Commit(rev.clone()), opts)?)
        }
        ClipCopySource::Range { repo, base, tip, paths, .. } => (
            paths,
            git_items(
                &[(repo_root(repo, opts)?, paths.clone())],
                || GitSource::Range(base.clone(), tip.clone()),
                opts,
            )?,
        ),
        ClipCopySource::RootRange { repo, tip, paths } => {
            let root = repo_root(repo, opts)?;
            let empty = Git::open_with(&root, opts).map_err(err)?.empty_tree_with(opts).map_err(err)?;
            (paths, git_items(&[(root, paths.clone())], || GitSource::Range(empty.clone(), tip.clone()), opts)?)
        }
        ClipCopySource::CommitList { repo, revs, paths } => (paths, commit_list_items(repo, revs, paths, opts)?),
        _ => return Err(IdeError::invalid("Not a copy of commits")),
    };
    if found.items.is_empty() && found.non_utf8.is_empty() && paths.is_empty() {
        return Err(IdeError::no_net_changes());
    }
    Ok(found)
}

/// The union of what `revs` (newest first) changed: a path keeps the item of the newest commit touching it.
fn commit_list_items(repo: &Path, revs: &[String], paths: &[PathBuf], opts: &RunOptions) -> IdeResult<GitItems> {
    let git = Git::open_with(&repo_root(repo, opts)?, opts).map_err(err)?;
    let id = CanonicalRootId::new(git.root()).map_err(err)?;
    let wanted = rel_set(git.root(), paths);
    let mut picked = GitItems { items: Vec::new(), non_utf8: Vec::new() };
    // Paths a newer selected commit renamed away: they no longer exist there.
    let mut renamed_away: HashSet<String> = HashSet::new();
    let mut taken: HashSet<String> = HashSet::new();
    for mut changed in changed_items_of_commits(&id, &git, revs, opts).map_err(err)? {
        let renamed_from = std::mem::take(&mut changed.renamed_from);
        let found = narrow(&id, changed, &wanted, paths.is_empty());
        for name in found.non_utf8 {
            if !picked.non_utf8.contains(&name) {
                picked.non_utf8.push(name);
            }
        }
        for item in found.items {
            if !renamed_away.contains(&item.relative_path) && taken.insert(item.relative_path.clone()) {
                picked.items.push(item);
            }
        }
        renamed_away.extend(renamed_from);
    }
    Ok(picked)
}

/// [`copy_in`] with the non-text choice: `Include` carries non-text files within
/// `maxNonTextFileSizeKB` as Base64; `Exclude` is today's payload plus the summary. When only
/// non-text files are found and `Exclude` leaves them out, this returns an empty `text` with the
/// summary (the dialog still has to ask) instead of failing with "Nothing to copy".
pub fn copy_in_with(
    project: &Path,
    content_roots: &[PathBuf],
    source: ClipCopySource,
    settings: &Settings,
    non_text: ClipNonTextMode,
) -> IdeResult<ClipCopyResult> {
    copy_in_cancellable(project, content_roots, source, settings, non_text, &RunOptions::default())
}

/// [`copy_in_with`] that stops when `opts` is cancelled.
pub fn copy_in_cancellable(
    project: &Path,
    content_roots: &[PathBuf],
    source: ClipCopySource,
    settings: &Settings,
    non_text: ClipNonTextMode,
    opts: &RunOptions,
) -> IdeResult<ClipCopyResult> {
    match source {
        ClipCopySource::Files { paths } => {
            let mut skipped = 0;
            let mut skipped_paths: Vec<String> = Vec::new();
            let mut refusals = WalkRefusals::default();
            // Files of one root plan together; several roots join one selection,
            // anchored on the project like the git sources.
            let mut groups: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
            // Roots of selected paths that no project root covers, grouped by their repository
            // (else their folder) only to be read together. Each file's header is still resolved
            // on its own: absolute under none of the project's roots, as ClipCode spells it, but
            // labelled when a selected folder holds a content root.
            let mut absolute: Vec<PathBuf> = Vec::new();
            for p in &paths {
                let root = if p.starts_with(project) {
                    project.to_path_buf()
                } else if let Some(r) = content_roots.iter().find(|r| p.starts_with(r)) {
                    r.clone()
                } else {
                    // Outside the project the path is its own root, so the copy would not see its `.git`.
                    if names_git(&lexical(p)) {
                        skipped += 1;
                        skipped_paths.push(p.to_string_lossy().replace('\\', "/"));
                        continue;
                    }
                    let dir = outside_root(p, opts);
                    if !absolute.contains(&dir) {
                        absolute.push(dir.clone());
                    }
                    dir
                };
                match groups.iter_mut().find(|(r, _)| *r == root) {
                    Some((_, list)) => list.push(p.clone()),
                    None => groups.push((root, vec![p.clone()])),
                }
            }
            // Plan every group first, then validate the merged selection once: the primary,
            // the roots and the absolute spelling must all be known before validation. A group
            // refused whole leaves no part, so parts keep their group's root and every lookup
            // below goes by root, never by the group's index.
            let mut parts = Vec::with_capacity(groups.len());
            for (root, list) in &groups {
                match selection_from_paths_or_refused(root, root, list).map_err(err)? {
                    Ok(part) => {
                        skipped += part.skipped;
                        skipped_paths.extend(part.skipped_paths);
                        refusals.merge(part.detail);
                        parts.push((root.clone(), part.sel));
                    }
                    Err(refused) => {
                        skipped += refused.skipped;
                        skipped_paths.extend(refused.skipped_paths);
                        refusals.merge(refused.detail);
                    }
                }
            }
            if parts.is_empty() {
                // Every selected path was refused: an empty result that names what was refused.
                return Ok(refused_result(skipped, skipped_paths, refusals, settings));
            }
            // A refused group's root was never declared to the selection.
            absolute.retain(|r| parts.iter().any(|(root, _)| root == r));
            // The `clipcode-root` name is the project's own spelling, never another root's.
            let source_root = parts.iter().find(|(r, _)| r == project).and_then(|(_, part)| part.source_root.clone());
            // The project is the primary root (relative headers) wherever it sits in the batch;
            // without one, the first content root, else the first root.
            let primary_idx = parts
                .iter()
                .position(|(r, _)| r == project)
                .or_else(|| parts.iter().position(|(r, _)| !absolute.contains(r)))
                .unwrap_or(0);
            let spelled_root = parts[primary_idx].1.spelled_root.clone();
            let primary = parts[primary_idx].1.primary_root.as_ref().map(|r| r.path().to_path_buf());
            let mut roots: Vec<PathBuf> = Vec::new();
            let mut items = Vec::new();
            for (_, part) in parts {
                roots.extend(part.roots.iter().map(|r| r.path().to_path_buf()));
                items.extend(part.items);
            }
            let sel = ExportSelection::anchored(roots, primary, project, content_roots, &absolute, items)
                .map_err(err)?
                .with_source_root(source_root)
                .with_spelled_root(spelled_root);
            file_copy(sel, skipped, skipped_paths, refusals, settings, non_text, opts)
        }
        ClipCopySource::Changes { paths, side } => {
            let repos = by_repo(&paths, opts)?;
            let mut found = match side {
                ClipChangeSide::Staged => git_items(&repos, || GitSource::Staged, opts)?,
                ClipChangeSide::Working | ClipChangeSide::Unstaged => git_items(&repos, || GitSource::Working, opts)?,
            };
            if matches!(side, ClipChangeSide::Unstaged) {
                for item in &mut found.items {
                    item.source = transfer::SourceKind::Unstaged;
                }
            }
            git_copy(project, content_roots, found, settings, non_text, opts)
        }
        ClipCopySource::Range { ref repo, repo_relative, .. } => {
            let found = commit_items(&source, opts)?;
            // Nested repositories, submodules and their worktrees keep the project path.
            let worktree_relative = repo_relative && is_project_worktree(project, &repo_root(repo, opts)?)?;
            git_copy_spelled(project, content_roots, found, settings, non_text, worktree_relative, opts)
        }
        ClipCopySource::CommitFiles { .. }
        | ClipCopySource::Ranges { .. }
        | ClipCopySource::RootRange { .. }
        | ClipCopySource::CommitList { .. } => {
            git_copy(project, content_roots, commit_items(&source, opts)?, settings, non_text, opts)
        }
        ClipCopySource::Commits { repo, tip, selected, paths } => {
            let git = Git::open_with(&repo, opts).map_err(err)?;
            let only = (!paths.is_empty()).then(|| rel_set(git.root(), &paths));
            let options = CommitNonTextOptions::from_settings(settings, non_text.into());
            let export = transfer::plan_commit_export_of_paths(
                &git,
                &tip,
                &selected,
                only.as_ref(),
                opts,
                CLIPBOARD_PAYLOAD_MAX,
                options,
            )
            .map_err(err)?;
            Ok(commit_result(export, settings))
        }
        ClipCopySource::CommitRange { repo, base, tip } => {
            let git = Git::open_with(&repo, opts).map_err(err)?;
            let options = CommitNonTextOptions::from_settings(settings, non_text.into());
            let export = transfer::plan_commit_export_with_non_text(
                &git,
                Some((&base, &tip)),
                None,
                opts,
                CLIPBOARD_PAYLOAD_MAX,
                options,
            )
            .map_err(err)?;
            Ok(commit_result(export, settings))
        }
    }
}

// ---------------------------------------------------------------------------
// Paste

/// One file a file-mode paste would touch.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ClipPasteFile {
    /// Index within its kind (creates / deletes), used to leave it out.
    pub index: u32,
    /// Where it lands, relative to its destination root.
    pub path: String,
    /// The entry path as the payload spells it, which a [`ClipPasteRemap`] names (`None` for a deletion).
    pub source: Option<String>,
    /// Absolute target, when it resolves.
    pub target: Option<String>,
    /// `create`, `overwrite`, `delete` or `skip`.
    pub action: String,
    /// Why it is skipped (`skip` only).
    pub reason: Option<String>,
    /// A non-text file (`create` / `overwrite`): shown as "non-text file · size", never as text.
    pub non_text: Option<ClipPasteNonText>,
}

/// A non-text entry of a paste preview. Its Base64 is never exposed.
#[derive(Clone, Debug, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ClipPasteNonText {
    /// Raw bytes the paste writes.
    pub size: f64,
    /// The target exists and already holds exactly these bytes: left unchanged, no overwrite needed.
    pub identical: bool,
}

fn paste_non_text(op: &ide_clip::restore::CreateOperation) -> Option<ClipPasteNonText> {
    op.non_text_size().map(|size| ClipPasteNonText { size: size as f64, identical: op.is_identical() })
}

/// One file of a replayed commit.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ClipReplayFile {
    pub path: String,
    pub old_path: Option<String>,
    /// `ADDED`, `MODIFIED`, `DELETED` or `RENAMED`.
    pub change: String,
    /// `WRITE`, `DELETE` or `SKIP`.
    pub action: String,
    /// The write replaces a file that exists in the destination.
    pub overwrites: bool,
    pub reason: Option<String>,
    /// Raw size of a non-text file this row writes (shown as "non-text file", never as a diff).
    pub non_text_size: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ClipReplayCommit {
    pub message: String,
    pub author_name: String,
    pub author_email: String,
    pub author_date: String,
    pub files: Vec<ClipReplayFile>,
    /// Why the replay stops at this commit, if it would.
    pub refused: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ClipPastePreview {
    /// Hand back to `clip_paste_apply`.
    pub id: u32,
    /// `files` or `commits`.
    pub mode: String,
    /// Where the paste lands (the repository for commits).
    pub destination: String,
    pub files: Vec<ClipPasteFile>,
    pub commits: Vec<ClipReplayCommit>,
    /// A restore base the files would better land under (`adjustPaths`).
    pub suggestion: Option<String>,
    /// The folder, relative to the destination, the suggestion puts the paste in: Move All To starts from it.
    pub suggestion_folder: Option<String>,
    pub adjusted: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ClipPasteApply {
    pub id: u32,
    /// Creates (by index) whose target exists and may be overwritten.
    pub overwrite: Vec<u32>,
    /// Creates / deletes (by index) left out.
    pub unchecked_creates: Vec<u32>,
    pub unchecked_deletes: Vec<u32>,
    /// Commit mode: replace files that exist in the destination.
    pub overwrite_existing: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ClipPasteResult {
    pub created: u32,
    pub overwritten: u32,
    pub deleted: u32,
    pub skipped: u32,
    /// Commit ids the replay created, oldest first.
    pub commits: Vec<String>,
    pub errors: Vec<String>,
    /// Commits the replay did not create, each with its reason as a code the UI words (never English text).
    pub not_created: Vec<ClipNotCreated>,
    /// Non-text targets that already held the pasted bytes: not written.
    pub unchanged: u32,
    /// Non-text entries skipped because their Base64, size or SHA-256 did not verify (counted in
    /// `skipped`), by payload path.
    pub corrupt_non_text: Vec<String>,
}

/// A replayed commit that was not created because every file change of it was refused or skipped.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ClipNotCreated {
    /// 1-based position among the replayed commits.
    pub number: u32,
    /// The commit message's first line.
    pub subject: String,
    /// A skip reason code, as in the preview rows (`NON_UTF8_TARGET`, ...).
    pub reason: String,
}

enum Pending {
    Files(Box<TransferImportPlan>),
    Commits(Box<CommitReplayPreview>),
}

static NEXT: AtomicU32 = AtomicU32::new(1);
/// The previews by id, each with the window showing it: an Apply writes exactly what was shown.
static PENDING: Mutex<Option<HashMap<u32, (String, Pending)>>> = Mutex::new(None);

fn keep(p: Pending) -> u32 {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut guard = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    guard.get_or_insert_with(HashMap::new).insert(id, (String::new(), p));
    id
}

/// Drops the previews of `window` except `shown`, which becomes its own: a window shows one at a time.
fn show_only(window: &str, shown: Option<u32>) {
    let mut guard = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    let Some(map) = guard.as_mut() else { return };
    map.retain(|id, (owner, _)| owner != window || Some(*id) == shown);
    if let Some((owner, _)) = shown.and_then(|id| map.get_mut(&id)) {
        *owner = window.to_string();
    }
}

/// `window` closed: its preview and held texts go with it.
pub(crate) fn close_window_preview(window: &str) {
    show_only(window, None);
    HELD.lock().unwrap_or_else(|e| e.into_inner()).retain(|_, (owner, _)| owner != window);
}

/// Copied text, or the number it is held under. On its way through the window a text of 100 MB is copied and
/// parsed several times, and macOS keeps the freed memory for minutes.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ClipText {
    /// Empty when `held`.
    pub text: String,
    /// The text stays in this process until `clipboard_write_clip` or `clip_copy_discard` takes it.
    pub held: Option<u32>,
}

/// A copied log. As before it is a plain string unless the window asked to hold it, so that a window and a remote
/// backend of different versions still understand each other.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(untagged)]
pub enum ClipLog {
    Text(String),
    Held { held: u32 },
}

impl ClipLog {
    fn new(host: &Host, window: &str, mut text: String, over: Option<u32>) -> IdeResult<Self> {
        let held = hold(host, window, &mut text, over)?;
        Ok(held.map_or(Self::Text(text), |held| Self::Held { held }))
    }
}

/// Texts waiting for the clipboard by number, each with its window.
static HELD: Mutex<BTreeMap<u32, (String, String)>> = Mutex::new(BTreeMap::new());

/// Holds `text` for `window` when it is longer than `over` UTF-16 units, leaving it empty.
fn hold(host: &Host, window: &str, text: &mut String, over: Option<u32>) -> IdeResult<Option<u32>> {
    // A UTF-16 unit is at most three bytes.
    let long = |over: usize| text.len() / 3 > over || text.encode_utf16().count() > over;
    if !over.is_some_and(|over| long(over as usize)) {
        return Ok(None);
    }
    // The window may have closed during the copy.
    host.project(window)?;
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    // By the project's window: a window beside it can close in the middle of a copy.
    held.insert(id, (host.owner_window(window).to_string(), std::mem::take(text)));
    Ok(Some(id))
}

/// The `parts` as one text. Takes the held ones, which only the window that copied them may.
pub fn take_text(window: &str, parts: Vec<ClipText>) -> IdeResult<String> {
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    let mut texts = Vec::with_capacity(parts.len());
    for part in parts {
        texts.push(match part.held {
            None => part.text,
            Some(id) if held.get(&id).is_some_and(|(owner, _)| owner == window) => held.remove(&id).unwrap().1,
            Some(_) => return Err(IdeError::invalid("The copied text is gone; copy again")),
        });
    }
    drop(held);
    Ok(if texts.len() == 1 { texts.remove(0) } else { texts.concat() })
}

fn same_dir(a: &Path, b: &Path) -> bool {
    a == b || std::fs::canonicalize(a).ok().zip(std::fs::canonicalize(b).ok()).is_some_and(|(a, b)| a == b)
}

fn tag<T: Serialize>(v: &T) -> String {
    serde_json::to_value(v).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

fn replay_file(f: &FilePlan) -> ClipReplayFile {
    let action = tag(&f.action);
    // A deletion whose target is not in the destination writes nothing (snip-sync shows
    // it as skipped, "already absent", never as a deletion).
    let absent = action == "DELETE" && !f.existed && f.layout_conflict.is_none();
    ClipReplayFile {
        path: f.path.clone(),
        old_path: f.old_path.clone(),
        change: tag(&f.change),
        action: if absent { "SKIP".into() } else { action },
        overwrites: f.overwrites_existing(),
        reason: f
            .layout_conflict
            .map(|c| c.describe().to_string())
            .or_else(|| f.not_copied.map(|r| tag(&r)))
            .or_else(|| f.skip_reason.map(|r| tag(&r)))
            .or_else(|| absent.then(|| "ALREADY_ABSENT".into())),
        non_text_size: f.non_text_size.map(|size| size as f64),
    }
}

/// Plans pasting `text` into `dest` (a folder; commits replay into its repository). Nothing is written.
pub fn paste_preview(
    dest: &Path,
    text: &str,
    adjust_paths: bool,
    repos: &[PathBuf],
    settings: &Settings,
) -> IdeResult<ClipPastePreview> {
    paste_preview_into(dest, None, &[], text, adjust_paths, repos, settings)
}

/// Plans pasting `text`: files restore under `dest` (the project root, as
/// ClipCode's Paste and Restore Files always resolves from the project), while
/// commits replay into the repository of `repo` (the selected repository; `dest`'s
/// when `None`). Nothing is written.
///
/// `content_roots` are the project's other roots (when `dest` is the project):
/// as in ClipCode's `ClipboardPathResolver.fromProject`, a `<label>/…` path of a
/// root outside `dest` restores into that root, whatever `clipcode-root` says,
/// and only a project without other roots is offered a restore base. Only
/// these roots resolve labels; repositories are not roots.
///
/// The one exception is snip-sync's legacy multi-repository payload, which
/// names each repository's files `<repo>/…` and has no `clipcode-root` line:
/// in a project without other roots, a prefix that is no root label and no
/// entry of `dest` lands in the repository of `repos` with that folder name.
pub fn paste_preview_into(
    dest: &Path,
    repo: Option<&Path>,
    content_roots: &[PathBuf],
    text: &str,
    adjust_paths: bool,
    repos: &[PathBuf],
    settings: &Settings,
) -> IdeResult<ClipPastePreview> {
    paste_preview_remapped(dest, repo, content_roots, text, adjust_paths, repos, &[], settings)
}

/// A destination the user chose in the paste dialog: the payload entry `from` (its path as the payload
/// spells it, [`ClipPasteFile::source`]) lands at `to`, relative to the destination root, whatever
/// labels or the restore base say. Deletions have no source and stay where they resolve.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ClipPasteRemap {
    pub from: String,
    pub to: String,
}

/// [`paste_preview_into`] with the dialog's destination changes. A remapped path is still sanitised
/// and checked by the import planner: one leaving the destination or naming `.git` is skipped.
#[allow(clippy::too_many_arguments)]
pub fn paste_preview_remapped(
    dest: &Path,
    repo: Option<&Path>,
    content_roots: &[PathBuf],
    text: &str,
    adjust_paths: bool,
    repos: &[PathBuf],
    remaps: &[ClipPasteRemap],
    settings: &Settings,
) -> IdeResult<ClipPastePreview> {
    let opts = RunOptions::default();
    // The copy side caps the LF length; a CRLF pipe adds a byte per line (about 1.3% on wrapped
    // Base64) that must not push a payload that fit over the cap.
    let lf_len = text.len() - text.as_bytes().windows(2).filter(|w| w == b"\r\n").count();
    if lf_len > CLIPBOARD_PAYLOAD_MAX {
        return Err(IdeError::invalid("The clipboard holds more than 256 MiB"));
    }
    if commits::is_commit_payload(text) {
        let payload: CommitsPayload = commits::parse_commit_payload(text).map_err(err)?;
        let root = repo_root(repo.unwrap_or(dest), &opts)?;
        let preview = CommitReplayPreview::capture_in(&root, &root, &payload, &opts).map_err(err)?;
        let plan = preview.plan();
        let commits = plan
            .commits
            .iter()
            .map(|c| ClipReplayCommit {
                message: c.message.clone(),
                author_name: c.author_name.clone(),
                author_email: c.author_email.clone(),
                author_date: c.author_date.clone(),
                files: c.files.iter().map(replay_file).collect(),
                refused: c.refused_by().map(|r| r.describe().to_string()),
            })
            .collect();
        let destination = root.to_string_lossy().into_owned();
        let id = keep(Pending::Commits(Box::new(preview)));
        return Ok(ClipPastePreview {
            id,
            mode: "commits".into(),
            destination,
            files: Vec::new(),
            commits,
            suggestion: None,
            suggestion_folder: None,
            adjusted: false,
        });
    }
    // The configured header format, as the plugins parse; else any `file:` header.
    let configured = settings.header_format.as_str();
    let header = if ide_clip::format::parse_clipboard(text, configured).is_empty() { "" } else { configured };
    let entries = ide_clip::format::parse_clipboard(text, header);
    if entries.is_empty() {
        return Err(IdeError::invalid("The clipboard holds no ClipCode / snip-sync files"));
    }
    let paths: Vec<String> = entries.into_iter().map(|e| e.path).collect();
    let others: Vec<PathBuf> = content_roots.iter().filter(|r| !same_dir(r, dest)).cloned().collect();
    // Missing roots only block their labels: like ClipCode's content roots, the
    // single-root guesses below count only the roots that exist.
    let single_root = !others.iter().any(|r| r.is_dir());
    let primary = CanonicalRootId::new(dest).map_err(err)?;
    // A repository at or under the project root is the project's own folder.
    let project_root = primary.path().to_path_buf();
    // ClipCode detects a restore base for a single-root project only.
    let suggestion = if single_root {
        let root = dest.to_string_lossy();
        suggest_restore_base(&root, &paths, &FsProbe, ide_clip::format::extract_source_root(text).as_deref()).or_else(
            || {
                // Fork-only: deeper than ClipCode's one-level base, a folder named like one the payload shares.
                let inside: Vec<String> = repos
                    .iter()
                    .filter_map(|r| CanonicalRootId::new(r).ok())
                    .filter_map(|id| {
                        id.path().strip_prefix(&project_root).ok().map(|p| p.to_string_lossy().into_owned())
                    })
                    .collect();
                suggest_folder_match(&root, &paths, &FsProbe, &inside)
            },
        )
    } else {
        None
    };
    let in_project = |r: &Path| {
        CanonicalRootId::new(r).map_or_else(|_| r.starts_with(dest), |id| id.path().starts_with(&project_root))
    };
    let mut mapping = match suggestion.as_ref().filter(|_| adjust_paths) {
        Some(s) => ImportMapping::from_restore_base(s, primary.clone()),
        None => ImportMapping::with_primary(primary.clone()),
    };
    let mut roots = vec![dest.to_path_buf()];
    roots.extend(mapping.map_root_labels(dest, &others).map_err(err)?);
    // A missing root's label stays blocked whatever the restore base says, so a base
    // stripping it would only skip those files: don't offer it.
    let suggestion = suggestion
        .filter(|s| !matches!(&s.base, RestoreBase::Strip { segment } if mapping.blocked_prefixes.contains(segment)));
    // Like the restore base, the repository guess is for a single-root project only: with
    // other roots, as in ClipCode, only their labels route a prefix, and the payload's other
    // `<dir>/…` paths are the primary's own (a namesake repository must not take them).
    if single_root && ide_clip::format::extract_source_root(text).is_none() {
        for prefix in transfer::detect_clipboard_prefixes(text, header) {
            // A project root's label is already routed (or ambiguous).
            if mapping.prefix_destinations.contains_key(&prefix) || mapping.blocked_prefixes.contains(&prefix) {
                continue;
            }
            // A folder or file the project holds is the project's own path, whatever repository shares its name.
            if std::fs::symlink_metadata(dest.join(&prefix)).is_ok() {
                continue;
            }
            // Only a repository outside the project: one inside is a folder the path
            // already resolves to from the project root, as ClipCode and VS Code do.
            let mut named: Vec<&PathBuf> = Vec::new();
            for r in repos
                .iter()
                .filter(|r| r.file_name().is_some_and(|n| n.to_string_lossy() == prefix.as_str()))
                .filter(|r| !in_project(r))
            {
                if !named.iter().any(|n| same_dir(n, r)) {
                    named.push(r);
                }
            }
            // Several repositories share the name: ambiguous like a shared root label, restored nowhere.
            if named.len() > 1 {
                mapping.block_prefix(prefix);
                continue;
            }
            let Some(repo) = named.pop() else {
                continue;
            };
            mapping.map_prefix(prefix, CanonicalRootId::new(repo).map_err(err)?);
            roots.push(repo.clone());
        }
    }
    // A repository outside the project that took the leading folder keeps it: the swap would do nothing.
    let suggestion = suggestion.filter(|s| match &s.base {
        RestoreBase::Replace { from, .. } => {
            let first = from.split('/').next().unwrap_or_default();
            !mapping.prefix_destinations.contains_key(first) && !mapping.blocked_prefixes.contains(first)
        }
        _ => true,
    });
    for r in remaps {
        let to = r.to.replace('\\', "/");
        let absolute = to.starts_with('/') || to.as_bytes().get(1) == Some(&b':');
        if absolute || to.split('/').any(|seg| seg == "..") {
            return Err(IdeError::invalid(format!("{} is not a folder inside {}", r.to, dest.display())));
        }
    }
    let entries = ide_clip::format::parse_clipboard(text, header);
    // A deletion keeps its own place: moving one would delete a file the payload never named.
    let deleted: HashSet<&str> = entries
        .iter()
        .filter(|e| e.change_types.contains(&ide_clip::format::ChangeType::Deleted))
        .map(|e| e.path.as_str())
        .collect();
    // The mapping is by path, so a path a deletion also names stays put.
    let movable: HashSet<&str> = entries.iter().map(|e| e.path.as_str()).filter(|p| !deleted.contains(p)).collect();
    for r in remaps {
        if movable.contains(r.from.as_str()) {
            mapping.map_entry(r.from.clone(), primary.clone(), Some(r.to.trim_end_matches('/').to_string()));
        }
    }
    let sources: Vec<String> = entries.iter().map(|e| e.path.clone()).collect();
    let (plan, ordinals) = transfer::plan_import_parsed_with(entries, &roots, &mapping, &opts).map_err(err)?;
    let restore = plan.restore_plan();
    let mut files = Vec::new();
    for (i, op) in restore.create_operations.iter().enumerate() {
        files.push(ClipPasteFile {
            index: n(i),
            path: op.relative_path.clone(),
            source: ordinals.get(i).and_then(|&e| sources.get(e)).cloned(),
            target: Some(op.absolute_path.to_string_lossy().into_owned()),
            action: if op.existed { "overwrite" } else { "create" }.into(),
            reason: None,
            non_text: paste_non_text(op),
        });
    }
    for (i, op) in restore.delete_operations.iter().enumerate() {
        files.push(ClipPasteFile {
            index: n(i),
            path: op.relative_path.clone(),
            source: None,
            target: Some(op.absolute_path.to_string_lossy().into_owned()),
            action: "delete".into(),
            reason: None,
            non_text: None,
        });
    }
    for (i, op) in restore.skipped_operations.iter().enumerate() {
        files.push(ClipPasteFile {
            index: n(i),
            path: op.relative_path.clone().unwrap_or_else(|| op.raw_path.clone()),
            source: Some(op.raw_path.clone()),
            target: None,
            action: "skip".into(),
            reason: Some(op.reason.as_str().to_string()),
            non_text: None,
        });
    }
    let id = keep(Pending::Files(Box::new(plan)));
    Ok(ClipPastePreview {
        id,
        mode: "files".into(),
        destination: dest.to_string_lossy().into_owned(),
        files,
        commits: Vec::new(),
        suggestion_folder: suggestion.as_ref().and_then(|s| match &s.base {
            RestoreBase::Replace { to, .. } => Some(to.clone()),
            _ => None,
        }),
        suggestion: suggestion.map(|s| s.label),
        adjusted: adjust_paths,
    })
}

/// One file of the open paste preview, for the dialog's content pane: what the
/// paste writes and what the destination holds now.
#[derive(Clone, Debug, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ClipPasteFileContent {
    /// The content the paste writes (`create` and `overwrite`).
    pub incoming: Option<String>,
    /// The destination's text now (`overwrite` and `delete`).
    pub current: Option<String>,
    /// Why `current` is missing although the file exists: binary, too large, unreadable.
    pub note: Option<String>,
    /// Set for a non-text entry: the pane shows "non-text file · size" and whether the target is
    /// identical, with no content and no diff (`incoming` and `current` stay empty).
    pub non_text: Option<ClipPasteNonText>,
}

/// Larger destination files are not shown: the pane is a preview, not an editor.
const PREVIEW_FILE_MAX: u64 = 2 * 1024 * 1024;

/// The content pane of the preview `id`'s file `index` of kind `action` (as in
/// [`ClipPasteFile`]). Reads without consuming the preview, which Apply still needs.
pub fn paste_preview_file(id: u32, action: &str, index: u32) -> IdeResult<ClipPasteFileContent> {
    let i = index as usize;
    let (incoming, existing) = {
        let guard = PENDING.lock().unwrap_or_else(|e| e.into_inner());
        let Some((_, Pending::Files(plan))) = guard.as_ref().and_then(|m| m.get(&id)) else {
            return Err(IdeError::invalid("The paste preview is gone; paste again"));
        };
        let restore = plan.restore_plan();
        match action {
            "create" | "overwrite" => {
                let op = restore.create_operations.get(i).ok_or_else(|| IdeError::invalid("No such file"))?;
                if let Some(non_text) = paste_non_text(op) {
                    return Ok(ClipPasteFileContent { non_text: Some(non_text), ..Default::default() });
                }
                (Some(op.content.clone()), op.existed.then(|| op.absolute_path.clone()))
            }
            "delete" => {
                let op = restore.delete_operations.get(i).ok_or_else(|| IdeError::invalid("No such file"))?;
                (None, Some(op.absolute_path.clone()))
            }
            _ => return Ok(ClipPasteFileContent::default()),
        }
    };
    let (current, note) = match existing {
        None => (None, None),
        Some(path) => match std::fs::metadata(&path) {
            Ok(meta) if meta.len() > PREVIEW_FILE_MAX => (None, Some("The file is too large to preview".to_string())),
            Ok(_) => match std::fs::read(&path).map(String::from_utf8) {
                Ok(Ok(text)) => (Some(text), None),
                Ok(Err(_)) => (None, Some("The file is binary".to_string())),
                Err(error) => (None, Some(error.to_string())),
            },
            Err(error) => (None, Some(error.to_string())),
        },
    };
    Ok(ClipPasteFileContent { incoming, current, note, non_text: None })
}

/// Writes the preview `req.id` as confirmed. Refuses when the destination changed since.
pub fn paste_apply(req: ClipPasteApply) -> IdeResult<ClipPasteResult> {
    paste_apply_with_paths(req).map(|(result, _)| result)
}

/// Like [`paste_apply`], also returning the files the restore wrote (created
/// or overwritten), so open documents can be reloaded from disk.
pub fn paste_apply_with_paths(req: ClipPasteApply) -> IdeResult<(ClipPasteResult, Vec<PathBuf>)> {
    apply_with_git_access(req, Ok(()), &|_| true, &|_, _| {})
}

/// `keep` is told each existing file right before it is replaced or deleted, and `false` leaves it alone;
/// `on_write` each restored file and what was written to it (`None`: it was deleted), as it lands.
fn apply_with_git_access(
    req: ClipPasteApply,
    git_access: IdeResult<()>,
    keep: &dyn Fn(&Path) -> bool,
    on_write: &dyn Fn(&Path, Option<&[u8]>),
) -> IdeResult<(ClipPasteResult, Vec<PathBuf>)> {
    let (_, pending) = {
        let mut guard = PENDING.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_mut().and_then(|m| m.remove(&req.id))
    }
    .ok_or_else(|| IdeError::invalid("The paste preview is gone; paste again"))?;
    match pending {
        Pending::Files(plan) => {
            let restore = plan.restore_plan();
            let overwrite: BTreeSet<usize> = req.overwrite.iter().map(|&i| i as usize).collect();
            let mut unchecked: BTreeSet<usize> = req.unchecked_creates.iter().map(|&i| i as usize).collect();
            // An existing target not chosen for overwrite stays as it is.
            for (i, op) in restore.create_operations.iter().enumerate() {
                // An identical non-text target needs no permission: it runs and is reported unchanged.
                if op.existed && !op.is_identical() && !overwrite.contains(&i) {
                    unchecked.insert(i);
                }
            }
            let selection = RestoreSelection {
                overwrite_existing: true,
                skip_existing: false,
                unchecked_creates: unchecked,
                unchecked_deletes: req.unchecked_deletes.iter().map(|&i| i as usize).collect(),
            };
            // Only writes that actually committed are reported: a failed write
            // keeps its open buffer (and the user's unsaved edits).
            let mut written: Vec<PathBuf> = Vec::new();
            let corrupt_non_text: Vec<String> = restore
                .skipped_operations
                .iter()
                .filter(|op| op.reason == SkipReason::CorruptNonText)
                .map(|op| op.relative_path.clone().unwrap_or_else(|| op.raw_path.clone()))
                .collect();
            let r = plan
                .apply_observed(
                    &selection,
                    keep,
                    &mut |op, _| {
                        let bytes = op.non_text.as_ref().map_or(op.content.as_bytes(), |n| &n.bytes);
                        on_write(&op.absolute_path, Some(bytes));
                        written.push(op.absolute_path.clone());
                    },
                    &mut |path| on_write(path, None),
                )
                .map_err(|e| IdeError::invalid(e.paste_message()))?;
            let result = ClipPasteResult {
                created: n(r.created_count),
                overwritten: n(r.overwritten_count),
                deleted: n(r.deleted_count),
                skipped: n(r.total_skipped()),
                commits: Vec::new(),
                errors: r.errors,
                not_created: Vec::new(),
                unchanged: n(r.unchanged_count),
                corrupt_non_text,
            };
            Ok((result, written))
        }
        Pending::Commits(preview) => {
            git_access?;
            preview.revalidate().map_err(|e| IdeError::invalid(e.paste_message()))?;
            if !req.overwrite_existing && !preview.plan().existing_writes().is_empty() {
                return Err(IdeError::invalid("Files of the commits exist in the destination; allow overwriting"));
            }
            let corrupt_non_text: Vec<String> = preview
                .plan()
                .commits
                .iter()
                .flat_map(|c| &c.files)
                .filter(|f| f.skip_reason == Some(ReplaySkipReason::CorruptNonText))
                .map(|f| f.path.clone())
                .collect();
            let existing: BTreeSet<&PathBuf> = preview
                .plan()
                .commits
                .iter()
                .flat_map(|c| &c.files)
                .filter(|f| f.action != commits::ReplayAction::Skip)
                .flat_map(|f| [&f.absolute_path, &f.old_absolute_path])
                .flatten()
                .filter(|path| path.symlink_metadata().is_ok_and(|meta| meta.is_file()))
                .collect();
            if let Some(path) = existing.into_iter().find(|path| !keep(path)) {
                return Err(IdeError::invalid(format!("{}: {NOT_KEPT}", path.display())));
            }
            let r = preview.apply().map_err(|e| IdeError::invalid(e.paste_message()))?;
            let not_created: Vec<ClipNotCreated> = r
                .not_created
                .iter()
                .map(|c| ClipNotCreated {
                    number: n(c.index + 1),
                    subject: c.message.lines().next().unwrap_or("").to_string(),
                    reason: tag(&c.reason),
                })
                .collect();
            let mut errors: Vec<String> = Vec::new();
            if let Some(f) = &r.failure {
                errors.push(format!(
                    "Commit {} ({}) failed: {}",
                    f.index + 1,
                    f.message.lines().next().unwrap_or(""),
                    f.error
                ));
                errors.extend(f.not_restored.iter().cloned());
            }
            Ok((
                ClipPasteResult { commits: r.created, errors, not_created, corrupt_non_text, ..Default::default() },
                Vec::new(),
            ))
        }
    }
}

// ---------------------------------------------------------------------------
// Branch series (ClipCode for VS Code: "Copy Branch Commits" / "Paste Branch Commits")

/// A branch's commits as a `git format-patch` mbox.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ClipBranchSeries {
    /// Empty when `held`.
    pub text: String,
    /// See [`ClipText::held`].
    pub held: Option<u32>,
    pub commits: u32,
    /// The fork point the patches apply onto; `None`: the entire history (self-contained).
    pub base: Option<String>,
    /// Commits whose message other tools cut at a line such as `---`.
    pub cut: Vec<String>,
    /// Commits whose message is not UTF-8 text, so characters were replaced.
    pub lossy: Vec<String>,
    /// The commits had merges among them; restoring gives a straight line that ends in the same files.
    pub flattened: bool,
    /// The commits do not apply without their merges, so each merge became one commit.
    pub squashed: bool,
}

/// Copies `branch`'s commits since its fork point from `base` (default: main / master /
/// develop / dev / trunk), or its entire history (`full`).
pub fn copy_branch_series(repo: &Path, branch: &str, base: Option<&str>, full: bool) -> IdeResult<ClipBranchSeries> {
    let git = Git::open(repo).map_err(err)?;
    let copied = ide_clip::branch_series::copy(&git, branch, base, full).map_err(IdeError::invalid)?;
    let ide_clip::branch_series::Copied { text, commits, base, cut, lossy, flattened, squashed } = copied;
    Ok(ClipBranchSeries { text, held: None, commits, base, cut, lossy, flattened, squashed })
}

/// Copy Log and Diff of a pull request ([`ide_vcs::fork_show::range_log`]).
pub fn copy_range_log(repo: &Path, base: &str, tip: &str, cancel: &ide_core::CancellationToken) -> IdeResult<String> {
    ide_vcs::fork_show::range_log(repo, base, tip, cancel)
}

/// Copy Log and Diff of the commits `revs` ([`ide_vcs::fork_show::commits_log`]).
pub fn copy_commits_log(repo: &Path, revs: &[String], cancel: &ide_core::CancellationToken) -> IdeResult<String> {
    let hex = |r: &String| (4..=64).contains(&r.len()) && r.bytes().all(|b| b.is_ascii_hexdigit());
    if revs.is_empty() || !revs.iter().all(hex) {
        return Err(IdeError::invalid("invalid revision"));
    }
    ide_vcs::fork_show::commits_log(repo, revs, cancel)
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ClipBranchRestore {
    pub branch: String,
    pub commits: u32,
    /// Commits that may be missing: the numbers start above 1.
    pub maybe_missing: u32,
    /// Nothing marks where the last commit ends, so a cut there does not show.
    pub open_end: bool,
    /// The text does not say how many commits there are.
    pub unnumbered: bool,
}

/// Restores a branch series as the new branch `name`: at its base commit (or the current
/// HEAD with `on_head`, or an orphan branch for an entire history). All or nothing: the branch appears
/// and is checked out once every commit applied.
pub fn paste_branch_series(repo: &Path, text: &str, name: &str, on_head: bool) -> IdeResult<ClipBranchRestore> {
    if !ide_clip::branch_series::is_series(text) {
        return Err(IdeError::invalid("The clipboard holds no branch commits (git format-patch)"));
    }
    let git = Git::open(repo).map_err(err)?;
    let (commits, unverified) = ide_clip::branch_series::restore(&git, text, name, on_head).map_err(err)?;
    Ok(ClipBranchRestore {
        branch: name.to_string(),
        commits,
        maybe_missing: unverified.before,
        open_end: unverified.end,
        unnumbered: unverified.count,
    })
}

/// A branch with its commits exactly as they are, for another OpenIDEA.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ClipBranchBundle {
    /// Empty when `held`.
    pub text: String,
    /// See [`ClipText::held`].
    pub held: Option<u32>,
    pub commits: u32,
    /// The commit the other repository must have; `None`: the entire history.
    pub base: Option<String>,
}

pub fn copy_branch_bundle(repo: &Path, branch: &str, full: bool) -> IdeResult<ClipBranchBundle> {
    let git = Git::open(repo).map_err(err)?;
    let copied = ide_clip::branch_bundle::copy(&git, branch, full).map_err(IdeError::invalid)?;
    let ide_clip::branch_bundle::Copied { text, commits, base } = copied;
    Ok(ClipBranchBundle { text, held: None, commits, base })
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ClipBranchBundleRestore {
    pub branch: String,
    pub commits: u32,
    /// The branch is checked out: the repository had no commit yet.
    pub switched: bool,
}

pub fn paste_branch_bundle(repo: &Path, text: &str, name: &str) -> IdeResult<ClipBranchBundleRestore> {
    if !ide_clip::branch_bundle::is_bundle(text) {
        return Err(IdeError::invalid("The clipboard holds no copied branch"));
    }
    let git = Git::open(repo).map_err(err)?;
    let restored = ide_clip::branch_bundle::restore(&git, text, name).map_err(err)?;
    let ide_clip::branch_bundle::Restored { commits, switched } = restored;
    Ok(ClipBranchBundleRestore { branch: name.to_string(), commits, switched })
}

// ---------------------------------------------------------------------------
// Copy picker

/// Folders the copy picker lists unticked and unopened: build output, dependencies and caches.
const CACHE_DIRS: &[&str] = &[
    "node_modules",
    "target",
    "build",
    "dist",
    "out",
    ".gradle",
    ".next",
    ".nuxt",
    "__pycache__",
    ".venv",
    "venv",
    ".pytest_cache",
    ".cache",
    "coverage",
];

/// One row of the copy picker: a file, or a folder with what is below it.
#[derive(Clone, Debug, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ClipScanNode {
    pub path: PathBuf,
    pub name: String,
    pub dir: bool,
    /// Raw bytes (a folder: every file below it).
    pub size: f64,
    /// Files below a folder (1 for a file).
    pub files: u32,
    /// [`ide_clip::stats::estimate_tokens`] of the text content (0 for a non-text, oversized or
    /// collapsed entry): the copy notification's estimator without the headers.
    pub tokens: f64,
    /// `cache` or `ignored`: unticked until the user ticks it.
    pub excluded: Option<String>,
    /// `overLimit` (over the text size limit: copied as a size placeholder) or `nonText`.
    pub flag: Option<String>,
    /// Listed without its children (a cache or ignored folder): scan it on its own to open it.
    pub collapsed: bool,
    pub children: Vec<ClipScanNode>,
}

/// What the picker shows for `paths` (absolute, as the copy takes them). It skips what a folder copy
/// never takes: `.git`, nested repositories, symlinked folders and what the ClipCode filter rules drop.
/// With `honor_ignore`, cache folders and what `.gitignore` ignores come back collapsed with their size and
/// file count only; without it (a folder the user ticked) everything is listed. A selected path itself is
/// never excluded.
pub fn copy_scan(
    project: &Path,
    content_roots: &[PathBuf],
    paths: &[PathBuf],
    honor_ignore: bool,
    settings: &Settings,
    cancel: &ide_core::CancellationToken,
) -> IdeResult<Vec<ClipScanNode>> {
    let scan = Scan { project, content_roots, honor_ignore, settings, cancel };
    SCAN_POOL.install(|| {
        let mut out = Vec::new();
        for p in paths {
            // Git metadata is never copied, so it is not listed either.
            if names_git(&below_roots(project, content_roots, p)) {
                continue;
            }
            let meta = std::fs::metadata(p)?;
            let name =
                p.file_name().map_or_else(|| p.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
            out.push(if meta.is_dir() { scan.dir(p, name)? } else { scan.file(p, name, meta.len(), false) });
        }
        Ok(out)
    })
}

/// The picker scan's own pool: it reads every file below a folder, and on the global pool that would hold up
/// the index queries and folder listings sharing it (as `ide_index`'s `INDEX_POOL` avoids).
static SCAN_POOL: std::sync::LazyLock<rayon::ThreadPool> = std::sync::LazyLock::new(|| {
    rayon::ThreadPoolBuilder::new()
        .thread_name(|i| format!("openidea-clip-scan-{i}"))
        .build()
        .expect("cannot build the copy picker's thread pool")
});

/// The picker's tree of the files a copy of commits takes, under its repository. A replay copy
/// (`Commits`) counts every version of a file it carries; the ClipCode filters apply to the others only.
pub fn copy_scan_commits(
    project: &Path,
    content_roots: &[PathBuf],
    source: &ClipCopySource,
    settings: &Settings,
    opts: &RunOptions,
) -> IdeResult<ClipScanNode> {
    let (git, files, max_text) = if let ClipCopySource::Commits { repo, tip, selected, .. } = source {
        let git = Git::open_with(repo, opts).map_err(err)?;
        let mut versions: BTreeMap<String, Vec<Vec<String>>> = BTreeMap::new();
        for (path, blob) in transfer::commit_blobs_exact(&git, tip, selected, opts).map_err(err)? {
            versions.entry(path).or_default().extend(blob.map(|oid| vec![oid]));
        }
        let files =
            versions.into_iter().map(|(path, contents)| CopiedFile { path, contents, deleted: false }).collect();
        (git, files, CLIPBOARD_PAYLOAD_MAX as u64)
    } else {
        let mut items = commit_items(source, opts)?.items;
        // Without an item, only names a copy cannot carry changed: the copy says which.
        let git = Git::open_with(items.first().map_or(source_repo(source), |i| i.root.path()), opts).map_err(err)?;
        // The files the copy leaves out: a name it cannot carry, and what its filters exclude.
        let project_canon = dunce::canonicalize(project).unwrap_or_else(|_| project.to_path_buf());
        items.retain(|i| portable(&project_canon, i, false));
        if !items.is_empty() {
            items = transfer::filtered_items(project, content_roots, items, settings).map_err(err)?;
        }
        let is_deleted = |i: &ExportItem| i.change_type == Some(ide_clip::format::ChangeType::Deleted);
        let mut deleting: Vec<String> = items
            .iter()
            .filter(|i| is_deleted(i))
            .filter_map(|i| match &i.source {
                transfer::SourceKind::Commit { rev } => Some(rev.clone()),
                _ => None,
            })
            .collect();
        deleting.sort();
        deleting.dedup();
        let parents = transfer::parents_of(&git, &deleting, opts).map_err(err)?;
        let mut files = Vec::with_capacity(items.len());
        for i in items {
            files.push(CopiedFile {
                contents: contents_of(&i, &parents),
                deleted: is_deleted(&i),
                path: i.relative_path,
            });
        }
        (git, files, settings.max_text_file_bytes())
    };
    let mut measured = measure(&git, files, max_text, opts).map_err(err)?;
    let root = git.root();
    let name = root.file_name().map_or_else(|| root.to_string_lossy(), |n| n.to_string_lossy()).into_owned();
    let mut tree = ClipScanNode { path: root.to_path_buf(), name, dir: true, ..Default::default() };
    // In path order the files of a folder follow each other: see `add_file`.
    measured.sort_by(|a, b| a.path.split('/').cmp(b.path.split('/')));
    let both = files_and_folders(&measured);
    for file in &measured {
        add_file(&mut tree, file, 0, &both);
    }
    sort_tree(&mut tree);
    Ok(tree)
}

fn source_repo(source: &ClipCopySource) -> &Path {
    match source {
        ClipCopySource::CommitFiles { repo, .. }
        | ClipCopySource::Range { repo, .. }
        | ClipCopySource::RootRange { repo, .. }
        | ClipCopySource::CommitList { repo, .. }
        | ClipCopySource::Commits { repo, .. }
        | ClipCopySource::CommitRange { repo, .. } => repo,
        ClipCopySource::Files { .. } | ClipCopySource::Changes { .. } | ClipCopySource::Ranges { .. } => Path::new(""),
    }
}

/// Where a full source copy reads `item`: at its commit, or for a deleted file in the first parent that has it.
fn contents_of(item: &ExportItem, parents: &HashMap<String, Vec<String>>) -> Vec<Vec<String>> {
    let path = &item.relative_path;
    let deleted = item.change_type == Some(ide_clip::format::ChangeType::Deleted);
    let revs = match &item.source {
        _ if item.gitlink => return Vec::new(),
        transfer::SourceKind::Commit { rev } if deleted => parents.get(rev).cloned().unwrap_or_default(),
        transfer::SourceKind::Commit { rev } => vec![rev.clone()],
        transfer::SourceKind::Range { base, .. } if deleted => vec![base.clone()],
        transfer::SourceKind::Range { tip, .. } => vec![tip.clone()],
        _ => return Vec::new(),
    };
    vec![revs.iter().map(|rev| format!("{rev}:{path}")).collect()]
}

/// The paths of `files` that are also a folder of others.
fn files_and_folders(files: &[MeasuredFile]) -> HashSet<String> {
    let folders: HashSet<&str> =
        files.iter().flat_map(|f| f.path.match_indices('/').map(|(at, _)| &f.path[..at])).collect();
    files.iter().filter(|f| folders.contains(f.path.as_str())).map(|f| f.path.clone()).collect()
}

/// Adds `file` below `folder`, whose path is the first `from` bytes of the file's. A path of `both` (a file in
/// one commit, a folder in another) is one row: the copy takes a path with everything below it, so the two
/// cannot be ticked apart.
fn add_file(folder: &mut ClipScanNode, file: &MeasuredFile, from: usize, both: &HashSet<String>) {
    folder.size += file.size as f64;
    folder.files += 1;
    folder.tokens += file.tokens as f64;
    let end = file.path[from..].find('/').map_or(file.path.len(), |at| from + at);
    let name = &file.path[from..end];
    let clash = both.contains(&file.path[..end]);
    let leaf = clash || end == file.path.len();
    // The files arrive in path order, so an entry that is there already is the last child.
    let known = folder.children.last().filter(|c| c.name == name).map(|_| folder.children.len() - 1);
    let at = known.unwrap_or_else(|| {
        let path = folder.path.join(name);
        folder.children.push(ClipScanNode { path, name: name.into(), dir: !leaf, ..Default::default() });
        folder.children.len() - 1
    });
    let node = &mut folder.children[at];
    if !leaf {
        return add_file(node, file, end + 1, both);
    }
    node.size += file.size as f64;
    node.files += 1;
    node.tokens += file.tokens as f64;
    if file.over_limit {
        node.flag = Some("overLimit".into());
    } else if file.non_text && node.flag.is_none() {
        node.flag = Some("nonText".into());
    }
}

/// Folders first, then by name, as the Project tree lists them.
fn sort_tree(folder: &mut ClipScanNode) {
    folder.children.sort_by_cached_key(|c| (!c.dir, c.name.to_lowercase(), c.name.clone()));
    folder.children.iter_mut().for_each(sort_tree);
}

struct Scan<'a> {
    project: &'a Path,
    content_roots: &'a [PathBuf],
    honor_ignore: bool,
    settings: &'a Settings,
    cancel: &'a ide_core::CancellationToken,
}

impl Scan<'_> {
    /// The path the filter rules see: project-relative, `<root name>/…` under another content root,
    /// else absolute (the payload's spelling).
    fn wire(&self, p: &Path) -> String {
        let rel = if let Ok(r) = p.strip_prefix(self.project) {
            r.to_path_buf()
        } else if let Some((root, r)) =
            self.content_roots.iter().find_map(|root| Some((root, p.strip_prefix(root).ok()?)))
        {
            root.file_name().map_or_else(|| r.to_path_buf(), |n| Path::new(n).join(r))
        } else {
            p.to_path_buf()
        };
        rel.to_string_lossy().replace('\\', "/")
    }

    fn filtered(&self, p: &Path, dir: bool) -> bool {
        let s = self.settings;
        if !s.use_filters {
            return false;
        }
        let (wire, abs) = (self.wire(p), p.to_string_lossy());
        if dir {
            s.use_exclude_filters && ide_clip::filter::directory_excluded(&wire, &s.filter_rules, Some(&abs))
        } else {
            !ide_clip::filter::file_matches_filters(
                &wire,
                &s.filter_rules,
                s.use_include_filters,
                s.use_exclude_filters,
                Some(&abs),
            )
        }
    }

    fn file(&self, p: &Path, name: String, size: u64, ignored: bool) -> ClipScanNode {
        let (tokens, flag) = if size > self.settings.max_text_file_bytes() {
            (0, Some("overLimit"))
        } else if !std::fs::metadata(p).is_ok_and(|m| m.is_file()) {
            // A FIFO or device would block the read; the copy refuses it too.
            (0, Some("nonText"))
        } else {
            match ide_clip::fsutil::read_text_file(p) {
                Ok(Some(text)) => (ide_clip::stats::estimate_tokens(&text), None),
                _ => (0, Some("nonText")),
            }
        };
        ClipScanNode {
            path: p.to_path_buf(),
            name,
            size: size as f64,
            files: 1,
            tokens: tokens as f64,
            excluded: ignored.then(|| "ignored".into()),
            flag: flag.map(Into::into),
            ..Default::default()
        }
    }

    fn dir(&self, p: &Path, name: String) -> IdeResult<ClipScanNode> {
        if self.cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        use rayon::prelude::*;
        let mut node = ClipScanNode { path: p.to_path_buf(), name, dir: true, ..Default::default() };
        // Children in parallel (order kept): reading every file for its tokens one by one waits on the drive
        // for each, seconds on a folder of tens of thousands of files.
        let children =
            ide_vfs::read_dir(p, &[])?.into_par_iter().map(|e| self.child(e)).collect::<IdeResult<Vec<_>>>()?;
        for child in children.into_iter().flatten() {
            node.size += child.size;
            node.files += child.files;
            node.tokens += child.tokens;
            node.children.push(child);
        }
        Ok(node)
    }

    /// One entry of [`Self::dir`]: `None` for what the picker leaves out.
    fn child(&self, e: ide_vfs::FileEntry) -> IdeResult<Option<ClipScanNode>> {
        if self.cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        // Git metadata, a `.git` folder or the `.git` file of a linked worktree or submodule, is never copied.
        if ide_clip::paths::has_git_segment(&e.name) {
            return Ok(None);
        }
        let path = e.path.to_path_buf();
        let child = match (e.kind, e.target_kind) {
            (ide_vfs::EntryKind::Dir, _) => {
                // A folder copy never enters these (`transfer::select`).
                if path.join(".git").exists() || self.filtered(&path, true) {
                    return Ok(None);
                }
                // A folder the user opened is read whole: its own caches are what they asked for.
                let excluded = if !self.honor_ignore {
                    None
                } else if CACHE_DIRS.contains(&e.name.as_str()) {
                    Some("cache")
                } else {
                    e.ignored.then_some("ignored")
                };
                match excluded {
                    Some(why) => self.collapsed(&path, e.name, why),
                    None => self.dir(&path, e.name)?,
                }
            }
            // A symlinked folder is not followed by a folder copy.
            (ide_vfs::EntryKind::Symlink, Some(ide_vfs::EntryKind::Dir)) => return Ok(None),
            _ => {
                if self.filtered(&path, false) {
                    return Ok(None);
                }
                let ignored = self.honor_ignore && e.ignored;
                self.file(&path, e.name, e.size, ignored)
            }
        };
        Ok((!(child.dir && child.files == 0 && !child.collapsed)).then_some(child))
    }

    /// A folder listed by its size and file count only (stat, no content read).
    fn collapsed(&self, p: &Path, name: String, why: &str) -> ClipScanNode {
        let mut node = ClipScanNode {
            path: p.to_path_buf(),
            name,
            dir: true,
            excluded: Some(why.into()),
            collapsed: true,
            ..Default::default()
        };
        let is_git = |d: &Path| d.file_name().is_some_and(|n| ide_clip::paths::has_git_segment(&n.to_string_lossy()));
        let walk = ide_clip::fsutil::list_files_recursive(p, |d| !(is_git(d) || d.join(".git").exists()));
        for item in walk {
            if self.cancel.is_cancelled() {
                break;
            }
            if let ide_clip::fsutil::WalkItem::File(f) = item
                && !is_git(&f)
                && let Ok(m) = std::fs::metadata(&f)
            {
                node.size += m.len() as f64;
                node.files += 1;
            }
        }
        node
    }
}

// ---------------------------------------------------------------------------
// Commands

/// The clipboard text for `source` (file or commit payload); the UI writes it. `non_text`
/// `Exclude` still reports the non-text files found, for the dialog that asks before `Include`.
#[command(trust = trusted)]
pub async fn clip_copy(
    host: &Host,
    window: &str,
    request: ide_core::RequestId,
    source: ClipCopySource,
    #[default] non_text: ClipNonTextMode,
    hold_over: Option<u32>,
) -> IdeResult<ClipCopyResult> {
    let project = host.project(window)?;
    let settings = clip_settings(&project.settings.effective().vcs.clip_code);
    if !matches!(source, ClipCopySource::Files { .. }) {
        host.ensure_git_enabled(window)?;
    }
    let mut result = cancellable(host, request, move |opts| {
        copy_in_cancellable(&project.root, &project.content_roots(), source, &settings, non_text, opts)
    })
    .await?;
    result.held = hold(host, window, &mut result.text, hold_over)?;
    Ok(result)
}

/// The copy that `held` belongs to ended without the clipboard.
#[command(trust = always)]
pub fn clip_copy_discard(host: &Host, window: &str, held: Vec<u32>) {
    let window = host.owner_window(window);
    let mut texts = HELD.lock().unwrap_or_else(|e| e.into_inner());
    texts.retain(|id, (owner, _)| owner != window || !held.contains(id));
}

/// Runs a copy's `work`, stopping its Git processes when `request` is cancelled: a copy the user gave up
/// on would otherwise keep the Git slots (`ide_clip::gitrun::MAX_CONCURRENT_GIT`) the next one waits for.
async fn cancellable<T: Send + 'static>(
    host: &Host,
    request: ide_core::RequestId,
    work: impl FnOnce(&RunOptions) -> IdeResult<T> + Send + 'static,
) -> IdeResult<T> {
    let cancel = host.begin_request(request);
    let stop = ide_clip::gitrun::CancelToken::new();
    let opts = RunOptions { cancel: Some(stop.clone()), ..RunOptions::default() };
    let work = blocking(move || work(&opts));
    tokio::pin!(work);
    let result = tokio::select! {
        done = &mut work => done,
        () = cancel.cancelled() => {
            stop.cancel();
            work.await
        }
    };
    host.end_request(request);
    result
}

/// The copy picker's tree for `paths` ([`copy_scan`]); cancellable through `request`.
#[command(trust = trusted)]
pub async fn clip_copy_scan(
    host: &Host,
    window: &str,
    request: ide_core::RequestId,
    paths: Vec<PathBuf>,
    honor_ignore: bool,
) -> IdeResult<Vec<ClipScanNode>> {
    let project = host.project(window)?;
    let settings = clip_settings(&project.settings.effective().vcs.clip_code);
    let cancel = host.begin_request(request);
    let result =
        blocking(move || copy_scan(&project.root, &project.content_roots(), &paths, honor_ignore, &settings, &cancel))
            .await;
    host.end_request(request);
    result
}

/// The copy picker's tree for a copy of commits ([`copy_scan_commits`]).
#[command(trust = trusted)]
pub async fn clip_copy_scan_commits(
    host: &Host,
    window: &str,
    request: ide_core::RequestId,
    source: ClipCopySource,
) -> IdeResult<ClipScanNode> {
    let project = host.project(window)?;
    let settings = clip_settings(&project.settings.effective().vcs.clip_code);
    host.ensure_git_enabled(window)?;
    cancellable(host, request, move |opts| {
        copy_scan_commits(&project.root, &project.content_roots(), &source, &settings, opts)
    })
    .await
}

/// Plans pasting `text`: files restore under `dest` (default: the project root),
/// commits replay into `repo` (the selected repository; default: `dest`'s). Nothing
/// is written; `repos` take the `<repo>/` prefixes of a payload copied from several
/// repositories.
#[allow(clippy::too_many_arguments)]
#[command(trust = trusted)]
pub async fn clip_paste_preview(
    host: &Host,
    window: &str,
    text: String,
    dest: Option<PathBuf>,
    repo: Option<PathBuf>,
    adjust_paths: bool,
    repos: Vec<PathBuf>,
    #[default] remaps: Vec<ClipPasteRemap>,
) -> IdeResult<ClipPastePreview> {
    let project = host.project(window)?;
    let settings = clip_settings(&project.settings.effective().vcs.clip_code);
    let git_access = host.ensure_git_enabled(window);
    let window = window.to_string();
    blocking(move || {
        if let Err(disabled) = git_access
            && commits::is_commit_payload(&text)
        {
            return Err(disabled);
        }
        let dest = dest.as_deref().unwrap_or(&project.root);
        // The project's other roots resolve their labels only when restoring into the project itself.
        // Missing ones too: their labels must not fall through to `dest`.
        let content_roots = if same_dir(dest, &project.root) { project.declared_content_roots() } else { Vec::new() };
        let preview = paste_preview_remapped(
            dest,
            repo.as_deref(),
            &content_roots,
            &text,
            adjust_paths,
            &repos,
            &remaps,
            &settings,
        )?;
        show_only(&window, Some(preview.id));
        Ok(preview)
    })
    .await
}

/// The dialog of the preview `id` closed without applying it: its files are no longer held in memory.
#[command(trust = trusted)]
pub async fn clip_paste_discard(host: &Host, window: &str, id: u32) -> IdeResult<()> {
    host.project(window)?;
    let mut guard = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(map) = guard.as_mut() {
        map.remove(&id);
    }
    Ok(())
}

const BEFORE_PASTE: &str = "Before Paste and Restore";
const UNSAVED_BEFORE_PASTE: &str = "Unsaved changes before Paste and Restore";
const PASTED: &str = "Paste and Restore";
const PASTED_LIMIT: u64 = 2 * 1024 * 1024;

/// Puts `bytes`, the content of `path` around an overwrite, into the Local History of `open`.
/// Binary content has no place there.
fn keep_version(open: &Project, path: &Path, bytes: &[u8], label: &str, utf8: bool) -> IdeResult<()> {
    if ide_vfs::looks_binary(bytes) {
        return Ok(());
    }
    let encoding = if utf8 { encoding_rs::UTF_8 } else { open.documents.detect_encoding(path, bytes) };
    open.history.record_overwritten(path, &encoding.decode_with_bom_removal(bytes).0, label, Some(bytes))
}

/// Writes the preview `apply.id` as confirmed.
#[command(trust = trusted)]
pub async fn clip_paste_apply(host: &Host, window: &str, apply: ClipPasteApply) -> IdeResult<ClipPasteResult> {
    host.require_trust(window)?;
    let project = host.project(window)?;
    let git_access = host.ensure_git_enabled(window);
    // Asked again for each file: a project can open while a large paste runs.
    let (shared, at_start) = (host.this.clone(), host.projects());
    let target = project.clone();
    let (result, utf8) = blocking(move || {
        let utf8 = std::cell::RefCell::new(Vec::new());
        let projects = || {
            let mut open = shared.upgrade().map(|host| host.projects()).unwrap_or_default();
            // A window can close meanwhile: what is still written counts for its project too.
            let closed: Vec<_> =
                at_start.iter().filter(|known| !open.iter().any(|open| open.root == known.root)).cloned().collect();
            open.extend(closed);
            open
        };
        // The real name of the file and the unsaved texts recorded before it is replaced.
        let (real, recorded) = (std::cell::RefCell::new(PathBuf::new()), std::cell::RefCell::new(Vec::new()));
        // The projects whose Local History has `path`.
        let keeps = |open: &Project, path: &Path| open.root == target.root || path.starts_with(&open.root);
        let keep = |path: &Path| -> IdeResult<()> {
            let projects = projects();
            recorded.borrow_mut().clear();
            let link = path.is_symlink();
            *real.borrow_mut() = ide_core::canonicalize(path).ok().filter(|_| !link).unwrap_or_else(|| path.to_owned());
            let bytes = match std::fs::metadata(path) {
                Ok(meta) if meta.is_file() && meta.len() <= ide_vfs::READ_ONLY_THRESHOLD => Some(std::fs::read(path)?),
                Ok(_) => None,
                // Gone since the preview: the paste says so itself.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e.into()),
            };
            if let Some(bytes) = bytes {
                for open in projects.iter().filter(|open| keeps(open, path)) {
                    keep_version(open, path, &bytes, BEFORE_PASTE, false)?;
                }
            }
            for open in &projects {
                if let Some((unsaved, true)) = open.documents.open_text(path) {
                    open.history.record_overwritten(path, &unsaved, UNSAVED_BEFORE_PASTE, None)?;
                    recorded.borrow_mut().push(unsaved);
                }
            }
            Ok(())
        };
        let kept =
            |path: &Path| keep(path).inspect_err(|e| tracing::warn!("local history: {}: {e}", path.display())).is_ok();
        // Told as each file lands: an agent at work can write it again right away. The user
        // confirmed the overwrite, so open editors in every project and window show the restored
        // content, not their unsaved buffer (a stale one could save over it), and what an agent
        // changes in it later is undone to these bytes.
        let written = |path: &Path, bytes: Option<&[u8]>| {
            let projects = projects();
            // Every queue first: the rest takes longer, and an agent's turn can end meanwhile.
            let mut shown = Vec::new();
            for open in &projects {
                let text = bytes.and_then(|bytes| open.documents.overwritten_text(path, bytes));
                shown.push(text.clone());
                // A deleted file no longer tells its real name.
                let path = if bytes.is_some() { path.to_owned() } else { real.borrow().clone() };
                open.agents.review_replaced(&path, bytes, text);
            }
            let Some(bytes) = bytes else { return };
            for (open, shown) in projects.iter().zip(shown) {
                let warn = |e: &IdeError| tracing::warn!("local history: {}: {e}", path.display());
                let typed_since = |unsaved: &str| {
                    recorded.borrow().iter().any(|text| text == unsaved)
                        || open
                            .history
                            .record_overwritten(path, unsaved, UNSAVED_BEFORE_PASTE, None)
                            .inspect_err(warn)
                            .is_ok()
                };
                let misread = open.documents.reload_overwritten(path, bytes, &typed_since);
                // The watcher may have shown an agent's text before its queue knew of the replacement.
                if let Some(shown) = shown
                    && let Some((now, false)) = open.documents.open_text(path)
                    && now != shown
                {
                    open.agents.review_edit(path, ide_agent::review::Origin::Disk, &shown, &now);
                }
                if misread {
                    utf8.borrow_mut().push((open.clone(), path.to_owned()));
                }
                // Not a large one: it could push the version it replaced out of a small history.
                if keeps(open, path) && bytes.len() as u64 <= PASTED_LIMIT {
                    let _ = keep_version(open, path, bytes, PASTED, misread).inspect_err(warn);
                }
            }
        };
        let (result, _) = apply_with_git_access(apply, git_access, &kept, &written)?;
        Ok((result, utf8.into_inner()))
    })
    .await?;
    // Text is written as UTF-8: a file kept in an encoding that misreads it is kept as UTF-8 from now
    // on, or it would open garbled again. Only once all are written: this changes the project's
    // settings file, which the same paste may be about to restore.
    for (open, path) in utf8 {
        if let Err(e) = crate::ops::doc::remember_encoding(&open, &path, "utf-8") {
            tracing::warn!("the encoding of {} was not kept: {e}", path.display());
        }
    }
    project.sink.emit(ide_core::IdeEvent::VcsChanged { root: project.root.clone().into() });
    Ok(result)
}

/// What the open preview `id`'s file `index` (of kind `action`) writes and what the
/// destination holds now, for the dialog's content pane.
#[command(trust = trusted)]
pub async fn clip_paste_preview_file(
    host: &Host,
    window: &str,
    id: u32,
    action: String,
    index: u32,
) -> IdeResult<ClipPasteFileContent> {
    host.project(window)?;
    blocking(move || paste_preview_file(id, &action, index)).await
}

/// ClipCode for VS Code's Copy Branch Commits: `branch` since its fork point (or `full` history) as an mbox.
#[command(trust = trusted)]
pub async fn clip_copy_branch_series(
    host: &Host,
    window: &str,
    repo: PathBuf,
    branch: String,
    base: Option<String>,
    full: bool,
    hold_over: Option<u32>,
) -> IdeResult<ClipBranchSeries> {
    host.project(window)?;
    host.ensure_git_enabled(window)?;
    let mut series = blocking(move || copy_branch_series(&repo, &branch, base.as_deref(), full)).await?;
    series.held = hold(host, window, &mut series.text, hold_over)?;
    Ok(series)
}

/// Copy Exact Branch: `branch` since its fork point (or `full` history) as a Git bundle in Base64.
#[command(trust = trusted)]
pub async fn clip_copy_branch_bundle(
    host: &Host,
    window: &str,
    repo: PathBuf,
    branch: String,
    full: bool,
    hold_over: Option<u32>,
) -> IdeResult<ClipBranchBundle> {
    host.project(window)?;
    host.ensure_git_enabled(window)?;
    let mut bundle = blocking(move || copy_branch_bundle(&repo, &branch, full)).await?;
    bundle.held = hold(host, window, &mut bundle.text, hold_over)?;
    Ok(bundle)
}

/// Copy Log and Diff: `revs` (in the order to print) as `git show` text.
#[command(trust = trusted)]
pub async fn clip_copy_commits_log(
    host: &Host,
    window: &str,
    request: ide_core::RequestId,
    repo: PathBuf,
    revs: Vec<String>,
    hold_over: Option<u32>,
) -> IdeResult<ClipLog> {
    host.project(window)?;
    host.ensure_git_enabled(window)?;
    let cancel = host.begin_request(request);
    let result = blocking(move || copy_commits_log(&repo, &revs, &cancel)).await;
    host.end_request(request);
    ide_core::memory::release_free_pages_soon();
    ClipLog::new(host, window, result?, hold_over)
}

/// Copy Log and Diff of a pull request: the messages of `base..tip` and their diff as one.
#[command(trust = trusted)]
pub async fn clip_copy_range_log(
    host: &Host,
    window: &str,
    request: ide_core::RequestId,
    repo: PathBuf,
    base: String,
    tip: String,
    hold_over: Option<u32>,
) -> IdeResult<ClipLog> {
    host.project(window)?;
    host.ensure_git_enabled(window)?;
    let cancel = host.begin_request(request);
    let result = blocking(move || copy_range_log(&repo, &base, &tip, &cancel)).await;
    host.end_request(request);
    ide_core::memory::release_free_pages_soon();
    ClipLog::new(host, window, result?, hold_over)
}

/// Paste Branch Commits: restores an mbox as the new branch `name` (`git am --3way`).
#[command(trust = trusted)]
pub async fn clip_paste_branch_series(
    host: &Host,
    window: &str,
    repo: PathBuf,
    text: String,
    name: String,
    on_head: bool,
) -> IdeResult<ClipBranchRestore> {
    host.require_trust(window)?;
    let project = host.project(window)?;
    host.ensure_git_enabled(window)?;
    let root = repo.clone();
    let result = blocking(move || paste_branch_series(&repo, &text, &name, on_head)).await?;
    // The event names the repository to refresh: the new branch is in `repo`, not always the project's.
    project.sink.emit(ide_core::IdeEvent::VcsChanged { root: root.into() });
    Ok(result)
}

/// Paste Exact Branch: restores a copied Git bundle as the new branch `name`.
#[command(trust = trusted)]
pub async fn clip_paste_branch_bundle(
    host: &Host,
    window: &str,
    repo: PathBuf,
    text: String,
    name: String,
) -> IdeResult<ClipBranchBundleRestore> {
    host.require_trust(window)?;
    let project = host.project(window)?;
    host.ensure_git_enabled(window)?;
    let root = repo.clone();
    let result = blocking(move || paste_branch_bundle(&repo, &text, &name)).await?;
    project.sink.emit(ide_core::IdeEvent::VcsChanged { root: root.into() });
    Ok(result)
}

ide_command::domain!(
    clip:
    clip_copy,
    clip_copy_discard,
    clip_copy_scan,
    clip_copy_scan_commits,
    clip_copy_branch_bundle,
    clip_copy_branch_series,
    clip_copy_commits_log,
    clip_copy_range_log,
    clip_paste_apply,
    clip_paste_branch_bundle,
    clip_paste_branch_series,
    clip_paste_discard,
    clip_paste_preview,
    clip_paste_preview_file,
);

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;
    use std::process::Command;

    /// A path as ClipCode headers spell it: `/` on every OS (`C:/x` on Windows).
    fn slash(path: &Path) -> String {
        path.to_string_lossy().replace('\\', "/")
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
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    fn repo(dir: &Path) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-q", "-b", "main"]);
        fs::OpenOptions::new()
            .append(true)
            .open(dir.join(".git/config"))
            .unwrap()
            .write_all(b"[user]\n\tname = Tester\n\temail = t@example.com\n[commit]\n\tgpgsign = false\n")
            .unwrap();
        fs::write(dir.join("README.md"), "base\n").unwrap();
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-q", "-m", "init"]);
        dunce::canonicalize(dir).unwrap()
    }

    /// Project `M` (a plain folder with `src/x.txt`) holding the repository `M/repo`,
    /// whose `src/a.ts` is added by `c1` and changed by `c2`. Returns (M, repo, c1, c2).
    fn monorepo(tmp: &Path) -> (PathBuf, PathBuf, String, String) {
        fs::create_dir_all(tmp).unwrap();
        let m = dunce::canonicalize(tmp).unwrap().join("M");
        fs::create_dir_all(m.join("src")).unwrap();
        fs::write(m.join("src/x.txt"), "x\n").unwrap();
        let r = repo(&m.join("repo"));
        fs::create_dir_all(r.join("src")).unwrap();
        let c1 = commit_file(&r, "src/a.ts", Some("a1\n"), "add a");
        let c2 = commit_file(&r, "src/a.ts", Some("a2\n"), "change a");
        (m, r, c1, c2)
    }

    #[cfg(unix)]
    fn copied_with(project: &Path, source: ClipCopySource, settings: &Settings) -> String {
        copy(project, source, settings).unwrap().text
    }

    fn copied(project: &Path, source: ClipCopySource) -> String {
        copy(project, source, &Settings::default()).unwrap().text
    }

    #[test]
    fn git_copies_are_anchored_on_the_project_not_the_nested_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let (m, r, c1, c2) = monorepo(tmp.path());
        let file = r.join("src/a.ts");
        let modified = "// file: [MODIFIED] repo/src/a.ts\n";
        let cases = [
            (ClipCopySource::CommitFiles { repo: r.clone(), rev: c2.clone(), paths: vec![] }, modified),
            (
                ClipCopySource::Range {
                    repo: r.clone(),
                    base: c1.clone(),
                    tip: c2.clone(),
                    paths: vec![],
                    repo_relative: false,
                },
                modified,
            ),
            (
                ClipCopySource::RootRange { repo: r.clone(), tip: c2.clone(), paths: vec![] },
                "// file: [NEW] repo/src/a.ts\n",
            ),
            (
                ClipCopySource::CommitList { repo: r.clone(), revs: vec![c2.clone(), c1.clone()], paths: vec![] },
                modified,
            ),
        ];
        for (source, header) in cases {
            let text = copied(&m, source.clone());
            assert!(text.starts_with("// clipcode-root: M\n"), "{source:?}:\n{text}");
            assert!(text.contains(header), "{source:?}:\n{text}");
            if matches!(source, ClipCopySource::RootRange { .. }) {
                // The root range carries the repository's other files under its folder too.
                assert!(text.contains("// file: [NEW] repo/README.md\n"), "{text}");
            }
        }

        fs::write(&file, "a3\n").unwrap();
        for side in [ClipChangeSide::Working, ClipChangeSide::Unstaged] {
            let text = copied(&m, ClipCopySource::Changes { paths: vec![file.clone()], side });
            assert!(text.starts_with("// clipcode-root: M\n"), "{side:?}:\n{text}");
            assert!(text.contains(modified), "{side:?}:\n{text}");
            assert!(text.contains("a3"), "{text}");
        }
        git(&r, &["add", "-A"]);
        let text = copied(&m, ClipCopySource::Changes { paths: vec![r.clone()], side: ClipChangeSide::Staged });
        assert!(text.starts_with("// clipcode-root: M\n"), "{text}");
        assert!(text.contains(modified), "{text}");
    }

    /// A repository linked into the project (upstream PR 10373 lists its changes under the link's spelling):
    /// selecting one of its files copies that file, not every change of the repository.
    #[cfg(unix)]
    #[test]
    fn a_change_selected_through_a_symlinked_repository_copies_only_that_file() {
        let tmp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(tmp.path()).unwrap();
        let real = repo(&base.join("real"));
        for name in ["one.txt", "two.txt", "three.txt"] {
            commit_file(&real, name, Some("v1\n"), name);
        }
        fs::write(real.join("one.txt"), "one changed\n").unwrap();
        fs::write(real.join("two.txt"), "two changed\n").unwrap();
        fs::remove_file(real.join("three.txt")).unwrap();
        let m = base.join("M");
        fs::create_dir_all(&m).unwrap();
        std::os::unix::fs::symlink(&real, m.join("api")).unwrap();
        let paths = vec![m.join("api/one.txt"), m.join("api/three.txt")];
        let text = copied(&m, ClipCopySource::Changes { paths, side: ClipChangeSide::Working });
        assert!(text.contains("one changed"), "{text}");
        assert!(text.contains("three.txt"), "{text}");
        assert!(!text.contains("two"), "{text}");

        // A file that is a symlink now is still the file a commit changed, not its target.
        let rev = commit_file(&real, "one.txt", Some("one again\n"), "edit one");
        fs::remove_file(real.join("one.txt")).unwrap();
        std::os::unix::fs::symlink("two.txt", real.join("one.txt")).unwrap();
        let source = ClipCopySource::CommitFiles { repo: m.join("api"), rev, paths: vec![m.join("api/one.txt")] };
        let text = copied(&m, source);
        assert!(text.contains("one again"), "{text}");
        assert!(!text.contains("two"), "{text}");
    }

    #[test]
    fn git_copy_filters_match_the_project_relative_path() {
        let tmp = tempfile::tempdir().unwrap();
        let (m, r, _, _) = monorepo(tmp.path());
        fs::write(r.join("src/a.ts"), "a3\n").unwrap();
        fs::write(r.join("README.md"), "changed\n").unwrap();
        use ide_clip::settings::{FilterAction, FilterRule, FilterType};
        let settings = Settings {
            use_filters: true,
            use_exclude_filters: true,
            filter_rules: vec![FilterRule {
                kind: FilterType::Path,
                action: FilterAction::Exclude,
                value: "repo/src/a.ts".into(),
                enabled: true,
            }],
            ..Settings::default()
        };
        let source = ClipCopySource::Changes { paths: vec![r.clone()], side: ClipChangeSide::Working };
        let text = copy(&m, source, &settings).unwrap().text;
        assert!(text.contains("// file: [MODIFIED] repo/README.md\n"), "{text}");
        assert!(!text.contains("a.ts"), "{text}");
    }

    #[test]
    fn several_nested_repositories_share_the_project_root_line() {
        let tmp = tempfile::tempdir().unwrap();
        let m = dunce::canonicalize(tmp.path()).unwrap().join("M");
        let a = repo(&m.join("a"));
        let b = repo(&m.join("b"));
        fs::write(a.join("README.md"), "from a\n").unwrap();
        fs::write(b.join("README.md"), "from b\n").unwrap();
        let text =
            copied(&m, ClipCopySource::Changes { paths: vec![a.clone(), b.clone()], side: ClipChangeSide::Working });
        assert!(text.starts_with("// clipcode-root: M\n"), "{text}");
        assert_eq!(text.matches("// clipcode-root:").count(), 1, "{text}");
        assert!(text.contains("// file: [MODIFIED] a/README.md\n"), "{text}");
        assert!(text.contains("// file: [MODIFIED] b/README.md\n"), "{text}");

        // `a/b/README.md` and `b/README.md` differ once anchored on the project, though
        // spelled against repository `a` they would both read `b/README.md`.
        fs::create_dir_all(a.join("b")).unwrap();
        fs::write(a.join("b/README.md"), "nested\n").unwrap();
        let text =
            copied(&m, ClipCopySource::Changes { paths: vec![a.clone(), b.clone()], side: ClipChangeSide::Working });
        assert!(text.contains("// file: [NEW] a/b/README.md\n"), "{text}");
        assert!(text.contains("// file: [MODIFIED] b/README.md\n"), "{text}");
    }

    #[test]
    fn a_project_inside_a_repository_spells_outside_files_absolute() {
        let tmp = tempfile::tempdir().unwrap();
        let r = repo(&tmp.path().join("repo"));
        let sub = r.join("sub");
        fs::create_dir_all(&sub).unwrap();
        commit_file(&r, "sub/s.txt", Some("s\n"), "add s");
        fs::write(sub.join("s.txt"), "s2\n").unwrap();
        fs::write(r.join("README.md"), "changed\n").unwrap();
        let text = copied(&sub, ClipCopySource::Changes { paths: vec![r.clone()], side: ClipChangeSide::Working });
        assert!(text.starts_with("// clipcode-root: sub\n"), "{text}");
        assert!(text.contains("// file: [MODIFIED] s.txt\n"), "{text}");
        let abs = format!("{}/README.md", slash(&r));
        assert!(text.contains(&format!("// file: [MODIFIED] {abs}\n")), "{text}");

        // A repository beside the project is no project root either: absolute, as Files copies spell it.
        let ext = repo(&tmp.path().join("ext"));
        fs::write(ext.join("README.md"), "ext\n").unwrap();
        let text = copied(&sub, ClipCopySource::Changes { paths: vec![ext.clone()], side: ClipChangeSide::Working });
        let abs = format!("{}/README.md", slash(&ext));
        assert!(text.contains(&format!("// file: [MODIFIED] {abs}\n")), "{text}");
    }

    /// Project `M` holding a plain `ext/a.txt`, beside the repository `ext` whose
    /// committed `a.txt` shares that label. Returns (M, ext).
    fn colliding_external_label(tmp: &Path) -> (PathBuf, PathBuf) {
        let base = dunce::canonicalize(tmp).unwrap();
        let m = base.join("M");
        fs::create_dir_all(m.join("ext")).unwrap();
        fs::write(m.join("ext/a.txt"), "project\n").unwrap();
        let ext = repo(&base.join("other/ext"));
        commit_file(&ext, "a.txt", Some("external\n"), "add a");
        (m, ext)
    }

    fn targets_of(preview: &ClipPastePreview) -> Vec<String> {
        preview.files.iter().filter_map(|f| f.target.as_deref().map(|t| slash(Path::new(t)))).collect()
    }

    /// Copied from deeper folders than this project has (`aaa/ccc/repo-1/…` into one holding
    /// `bbb/ddd/repo-1`): the namesake is offered, and only once adjusted do creates and deletes go there.
    #[test]
    fn a_namesake_folder_takes_the_payload_once_adjusted() {
        let tmp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(tmp.path()).unwrap();
        let w = base.join("W");
        let target = w.join("bbb/ddd/repo-1");
        fs::create_dir_all(target.join("src")).unwrap();
        fs::write(target.join("old.txt"), "old\n").unwrap();
        let text =
            "// clipcode-root: A\n// file: aaa/ccc/repo-1/src/a.txt\na\n// file: [DELETED] aaa/ccc/repo-1/old.txt\n";

        let preview = paste_preview_into(&w, None, &[], text, false, &[], &Settings::default()).unwrap();
        assert_eq!(preview.suggestion.as_deref(), Some("\"bbb/ddd/repo-1/\" instead of \"aaa/ccc/repo-1/\""));
        assert_eq!(preview.suggestion_folder.as_deref(), Some("bbb/ddd/repo-1"));
        assert_eq!(targets_of(&preview), vec![slash(&w.join("aaa/ccc/repo-1/src/a.txt"))]);

        let preview = paste_preview_into(&w, None, &[], text, true, &[], &Settings::default()).unwrap();
        let mut targets = targets_of(&preview);
        targets.sort();
        assert_eq!(
            targets,
            vec![slash(&target.join("old.txt")), slash(&target.join("src/a.txt"))],
            "{:?}",
            preview.files
        );
    }

    /// A repository deeper than the folder scan reaches is still found through the project's repositories.
    #[test]
    fn a_namesake_repository_below_the_scan_depth_is_offered() {
        let tmp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(tmp.path()).unwrap();
        let w = base.join("W");
        let deep = repo(&w.join("x1/x2/x3/x4/repo-1"));
        let text = "// file: aaa/ccc/repo-1/src/a.txt\na\n// file: aaa/ccc/repo-1/b.txt\nb\n";

        let preview = paste_preview_into(&w, None, &[], text, false, &[], &Settings::default()).unwrap();
        assert_eq!(preview.suggestion, None, "the scan stops above it");
        let preview =
            paste_preview_into(&w, None, &[], text, true, std::slice::from_ref(&deep), &Settings::default()).unwrap();
        assert_eq!(preview.suggestion_folder.as_deref(), Some("x1/x2/x3/x4/repo-1"));
        let mut targets = targets_of(&preview);
        targets.sort();
        assert_eq!(targets, vec![slash(&deep.join("b.txt")), slash(&deep.join("src/a.txt"))], "{:?}", preview.files);
    }

    #[test]
    fn an_external_label_taken_in_the_project_is_spelled_absolute_so_a_delete_cannot_hit_the_project() {
        let tmp = tempfile::tempdir().unwrap();
        let (m, ext) = colliding_external_label(tmp.path());
        fs::remove_file(ext.join("a.txt")).unwrap();
        let text = copied(&m, ClipCopySource::Changes { paths: vec![ext.clone()], side: ClipChangeSide::Working });
        let abs = format!("{}/a.txt", slash(&ext));
        assert!(text.contains(&format!("// file: [DELETED] {abs}\n")), "{text}");
        let preview = paste_preview(&m, &text, false, &[], &Settings::default()).unwrap();
        let project_file = slash(&m.join("ext/a.txt"));
        assert!(!targets_of(&preview).contains(&project_file), "{:?}", preview.files);
        assert!(preview.files.iter().all(|f| f.action != "delete"), "{:?}", preview.files);
    }

    #[test]
    fn an_external_label_taken_in_the_project_is_spelled_absolute_so_a_write_cannot_hit_the_project() {
        let tmp = tempfile::tempdir().unwrap();
        let (m, ext) = colliding_external_label(tmp.path());
        fs::write(ext.join("a.txt"), "external changed\n").unwrap();
        let text = copied(&m, ClipCopySource::Changes { paths: vec![ext.clone()], side: ClipChangeSide::Working });
        let abs = format!("{}/a.txt", slash(&ext));
        assert!(text.contains(&format!("// file: [MODIFIED] {abs}\n")), "{text}");
        let preview = paste_preview(&m, &text, false, &[], &Settings::default()).unwrap();
        let project_file = slash(&m.join("ext/a.txt"));
        assert!(!targets_of(&preview).contains(&project_file), "{:?}", preview.files);
    }

    /// Repository `W` with a committed `ext/a.txt`, the plain content root `C`, and
    /// the repository `other/a/ext` (not a project root) sharing that folder name.
    /// Returns (W, C, ext).
    fn multi_root_with_a_namesake_repository(tmp: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let base = dunce::canonicalize(tmp).unwrap();
        let w = repo(&base.join("W"));
        fs::create_dir_all(w.join("ext")).unwrap();
        commit_file(&w, "ext/a.txt", Some("project\n"), "add ext/a");
        let c = base.join("C");
        fs::create_dir_all(&c).unwrap();
        fs::write(c.join("c.txt"), "c\n").unwrap();
        let ext = repo(&base.join("other/a/ext"));
        commit_file(&ext, "a.txt", Some("external\n"), "add a");
        (w, c, ext)
    }

    #[test]
    fn a_multi_root_paste_keeps_primary_relative_paths_out_of_a_namesake_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let (w, c, ext) = multi_root_with_a_namesake_repository(tmp.path());
        let roots = vec![c.clone()];
        let repos = vec![w.clone(), ext.clone()];
        let project_file = slash(&w.join("ext/a.txt"));
        let external_file = slash(&ext.join("a.txt"));
        let copy_w = || {
            let source = ClipCopySource::Changes { paths: vec![w.clone()], side: ClipChangeSide::Working };
            copy_in(&w, &roots, source, &Settings::default()).unwrap().text
        };

        // A write: the modified project file restores into the project.
        fs::write(w.join("ext/a.txt"), "changed\n").unwrap();
        let text = copy_w();
        assert!(!text.contains("// clipcode-root:"), "{text}");
        assert!(text.contains("// file: [MODIFIED] ext/a.txt\n"), "{text}");
        fs::write(w.join("ext/a.txt"), "project\n").unwrap();
        let preview = paste_preview_into(&w, None, &roots, &text, false, &repos, &Settings::default()).unwrap();
        assert_eq!(targets_of(&preview), vec![project_file.clone()], "{:?}", preview.files);
        assert_eq!(preview.files[0].action, "overwrite");

        // A delete, also once the project's folder is gone with its last file.
        fs::remove_file(w.join("ext/a.txt")).unwrap();
        let text = copy_w();
        assert!(text.contains("// file: [DELETED] ext/a.txt\n"), "{text}");
        for remove_dir in [false, true] {
            if remove_dir {
                fs::remove_dir(w.join("ext")).unwrap();
            }
            let preview = paste_preview_into(&w, None, &roots, &text, false, &repos, &Settings::default()).unwrap();
            assert!(!targets_of(&preview).contains(&external_file), "{:?}", preview.files);
        }
        assert_eq!(fs::read_to_string(ext.join("a.txt")).unwrap(), "external\n");
    }

    /// Workspace `W` (a plain folder) whose content root `repos/ext/subdir` lies inside the
    /// repository `repos/ext` (committed `a.txt` and `subdir/b.txt`). Returns (W, ext).
    fn content_root_inside_a_repository(tmp: &Path) -> (PathBuf, PathBuf) {
        let base = dunce::canonicalize(tmp).unwrap();
        let w = base.join("W");
        fs::create_dir_all(&w).unwrap();
        fs::write(w.join("notes.txt"), "w\n").unwrap();
        let ext = repo(&base.join("repos/ext"));
        fs::create_dir_all(ext.join("subdir")).unwrap();
        commit_file(&ext, "a.txt", Some("a1\n"), "add a");
        commit_file(&ext, "subdir/b.txt", Some("b1\n"), "add b");
        (w, ext)
    }

    #[test]
    fn a_repository_file_outside_every_project_root_is_spelled_absolute_and_never_lands_in_the_project() {
        let tmp = tempfile::tempdir().unwrap();
        let (w, ext) = content_root_inside_a_repository(tmp.path());
        let roots = vec![ext.join("subdir")];
        fs::write(ext.join("a.txt"), "a2\n").unwrap();
        fs::write(ext.join("subdir/b.txt"), "b2\n").unwrap();
        let abs = format!("{}/a.txt", slash(&ext));
        let sources = [
            ClipCopySource::Files { paths: vec![ext.join("a.txt"), ext.join("subdir/b.txt")] },
            ClipCopySource::Changes { paths: vec![ext.clone()], side: ClipChangeSide::Working },
        ];
        for source in sources {
            let text = copy_in(&w, &roots, source.clone(), &Settings::default()).unwrap().text;
            assert!(!text.contains("// clipcode-root:"), "{source:?}:\n{text}");
            let (_, headers) = spelling(&text);
            assert!(headers.contains(&abs), "{source:?}:\n{text}");
            assert!(headers.contains(&"subdir/b.txt".to_string()), "{source:?}:\n{text}");
            assert!(!headers.contains(&"ext/a.txt".to_string()), "{source:?}:\n{text}");

            fs::write(ext.join("a.txt"), "a1\n").unwrap();
            fs::write(ext.join("subdir/b.txt"), "b1\n").unwrap();
            let repos = vec![ext.clone()];
            let preview = paste_preview_into(&w, None, &roots, &text, false, &repos, &Settings::default()).unwrap();
            let project_file = slash(&w.join("ext/a.txt"));
            assert!(!targets_of(&preview).contains(&project_file), "{:?}", preview.files);
            let overwrite = preview.files.iter().filter(|f| f.action == "overwrite").map(|f| f.index).collect();
            paste_apply(ClipPasteApply { id: preview.id, overwrite, ..Default::default() }).unwrap();
            assert!(!w.join("ext").exists());
            assert_eq!(fs::read_to_string(ext.join("subdir/b.txt")).unwrap().trim_end(), "b2");
            fs::write(ext.join("a.txt"), "a2\n").unwrap();
        }
    }

    #[test]
    fn a_selected_folder_spanning_a_content_root_labels_and_filters_each_file_by_its_own_root() {
        let tmp = tempfile::tempdir().unwrap();
        let (w, ext) = content_root_inside_a_repository(tmp.path());
        fs::write(ext.join("subdir/secrets.env"), "TOKEN=hunter2\n").unwrap();
        let roots = vec![ext.join("subdir")];
        use ide_clip::settings::{FilterAction, FilterRule, FilterType};
        let settings = Settings {
            use_filters: true,
            use_exclude_filters: true,
            filter_rules: vec![FilterRule {
                kind: FilterType::Path,
                action: FilterAction::Exclude,
                value: "subdir/secrets.env".into(),
                enabled: true,
            }],
            ..Settings::default()
        };
        let source = ClipCopySource::Files { paths: vec![ext.clone()] };
        let text = copy_in(&w, &roots, source, &settings).unwrap().text;
        let (_, headers) = spelling(&text);
        assert!(headers.contains(&"subdir/b.txt".to_string()), "{text}");
        assert!(!text.contains("secrets.env") && !text.contains("hunter2"), "{text}");
        assert!(headers.contains(&format!("{}/a.txt", slash(&ext))), "{text}");

        // The content root's file restores into the content root.
        fs::write(ext.join("subdir/b.txt"), "b2\n").unwrap();
        let preview = paste_preview_into(&w, None, &roots, &text, false, &[], &Settings::default()).unwrap();
        let b = slash(&ext.join("subdir/b.txt"));
        assert!(targets_of(&preview).contains(&b), "{:?}", preview.files);
        let overwrite = preview.files.iter().filter(|f| f.action == "overwrite").map(|f| f.index).collect();
        paste_apply(ClipPasteApply { id: preview.id, overwrite, ..Default::default() }).unwrap();
        assert_eq!(fs::read_to_string(ext.join("subdir/b.txt")).unwrap().trim_end(), "b1");
        assert!(!w.join("subdir").exists());
    }

    #[test]
    fn a_legacy_repository_prefix_never_takes_a_folder_the_project_holds() {
        let tmp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(tmp.path()).unwrap();
        let w = base.join("W");
        fs::create_dir_all(w.join("ext")).unwrap();
        fs::write(w.join("ext/a.txt"), "project\n").unwrap();
        let ext = repo(&base.join("other/a/ext"));
        commit_file(&ext, "a.txt", Some("external\n"), "add a");
        let text = "// file: ext/a.txt\nnew\n";
        let preview = paste_preview(&w, text, false, std::slice::from_ref(&ext), &Settings::default()).unwrap();
        assert_eq!(targets_of(&preview), vec![slash(&w.join("ext/a.txt"))]);
    }

    #[test]
    fn a_legacy_multi_repository_payload_restores_into_the_named_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(tmp.path()).unwrap();
        let w = base.join("W");
        fs::create_dir_all(&w).unwrap();
        let lib = repo(&base.join("lib"));
        let text = "// file: lib/x.txt\nnew\n";
        let preview = paste_preview(&w, text, false, std::slice::from_ref(&lib), &Settings::default()).unwrap();
        assert_eq!(targets_of(&preview), vec![slash(&lib.join("x.txt"))]);
        paste_apply(ClipPasteApply { id: preview.id, ..Default::default() }).unwrap();
        assert_eq!(fs::read_to_string(lib.join("x.txt")).unwrap().trim_end(), "new");
        assert!(!w.join("lib").exists());

        // Spelled `./lib/…` or `lib\…`, it is the same repository prefix.
        for text in ["// file: ./lib/y.txt\ny\n", "// file: lib\\y.txt\ny\n"] {
            let preview = paste_preview(&w, text, false, std::slice::from_ref(&lib), &Settings::default()).unwrap();
            assert_eq!(targets_of(&preview), vec![slash(&lib.join("y.txt"))], "{text:?}");
        }
    }

    /// A content root that no longer exists blocks its own label, but is not one of
    /// the project's roots: the single-root restore base and repository guess still apply.
    #[test]
    fn a_missing_content_root_keeps_the_single_root_guesses() {
        let tmp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(tmp.path()).unwrap();
        let w = base.join("W");
        fs::create_dir_all(w.join("app/src")).unwrap();
        fs::create_dir_all(w.join("app/test")).unwrap();
        let lib = repo(&base.join("lib"));
        let roots = vec![base.join("gone/ext")];

        let text = "// file: lib/x.txt\nnew\n";
        let preview =
            paste_preview_into(&w, None, &roots, text, false, std::slice::from_ref(&lib), &Settings::default())
                .unwrap();
        assert_eq!(targets_of(&preview), vec![slash(&lib.join("x.txt"))]);

        let text = "// file: src/a.txt\na\n// file: test/b.txt\nb\n";
        let preview = paste_preview_into(&w, None, &roots, text, false, &[], &Settings::default()).unwrap();
        assert_eq!(preview.suggestion.as_deref(), Some("place everything under \"app/\""));

        // The missing root's label still restores nowhere.
        let preview =
            paste_preview_into(&w, None, &roots, "// file: ext/y.txt\ny\n", false, &[], &Settings::default()).unwrap();
        assert!(targets_of(&preview).is_empty(), "{:?}", preview.files);
    }

    /// A missing root named like the project: stripping its label as a restore base
    /// would land its files (and deletes) in the project, so they restore nowhere.
    #[test]
    fn a_restore_base_does_not_route_a_missing_roots_label_into_the_project() {
        let tmp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(tmp.path()).unwrap();
        let w = base.join("W");
        fs::create_dir_all(w.join("src")).unwrap();
        fs::create_dir_all(w.join("test")).unwrap();
        fs::write(w.join("src/a.txt"), "keep\n").unwrap();
        let roots = vec![base.join("missing/W")];

        for text in [
            "// file: W/src/a.txt\nnew\n// file: W/test/b.txt\nb\n",
            "// file: [DELETED] W/src/a.txt\n// file: W/test/b.txt\nb\n",
        ] {
            let preview = paste_preview_into(&w, None, &roots, text, true, &[], &Settings::default()).unwrap();
            assert!(targets_of(&preview).is_empty(), "{text:?} {:?}", preview.files);
            assert!(preview.files.iter().all(|f| f.action == "skip"), "{text:?} {:?}", preview.files);
            assert_eq!(preview.suggestion, None, "{text:?}");
        }
        assert_eq!(fs::read_to_string(w.join("src/a.txt")).unwrap(), "keep\n");
        assert!(!w.join("test/b.txt").exists());
    }

    #[test]
    fn a_legacy_repository_prefix_shared_by_two_repositories_restores_nowhere() {
        let tmp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(tmp.path()).unwrap();
        let m = base.join("M");
        fs::create_dir_all(&m).unwrap();
        let (a, b) = (repo(&base.join("a/lib")), repo(&base.join("b/lib")));
        let text = "// file: lib/x.txt\nnew\n";
        let preview = paste_preview(&m, text, false, &[a.clone(), b.clone()], &Settings::default()).unwrap();
        assert!(targets_of(&preview).is_empty(), "{:?}", preview.files);
        assert_eq!(preview.files.len(), 1, "{:?}", preview.files);
        assert_eq!(preview.files[0].action, "skip");
        assert!(!a.join("x.txt").exists() && !b.join("x.txt").exists() && !m.join("lib").exists());
    }

    /// A repository inside the project is the project's own folder, not a legacy
    /// `<repo>/…` target: the path resolves from the project root, as in ClipCode.
    #[test]
    fn a_legacy_repository_prefix_never_routes_into_a_repository_inside_the_project() {
        let tmp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(tmp.path()).unwrap();
        let p = base.join("P");
        let inside = repo(&p.join("libs/a"));
        let text = "// file: a/src/f.ts\nnew\n";
        let preview = paste_preview(&p, text, false, std::slice::from_ref(&inside), &Settings::default()).unwrap();
        assert_eq!(targets_of(&preview), vec![slash(&p.join("a/src/f.ts"))]);

        // Beside a same-named repository outside the project, only the outside one counts.
        let outside = repo(&base.join("a"));
        let repos = [inside.clone(), outside.clone()];
        let preview = paste_preview(&p, text, false, &repos, &Settings::default()).unwrap();
        assert_eq!(targets_of(&preview), vec![slash(&outside.join("src/f.ts"))]);
    }

    /// As ClipCode's `ClipboardPathResolver`: an unlabelled path the primary lacks
    /// resolves to the content root that holds it; held by both, it is ambiguous.
    #[test]
    fn an_unlabelled_path_restores_into_the_content_root_that_holds_it() {
        let tmp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(tmp.path()).unwrap();
        let w = base.join("W");
        fs::create_dir_all(&w).unwrap();
        let c = base.join("C");
        fs::create_dir_all(c.join("src")).unwrap();
        fs::write(c.join("src/x.ts"), "c\n").unwrap();
        let roots = vec![c.clone()];
        let c_file = slash(&c.join("src/x.ts"));
        let preview_of =
            |text: &str| paste_preview_into(&w, None, &roots, text, false, &[], &Settings::default()).unwrap();

        let preview = preview_of("// file: src/x.ts\nnew\n");
        assert_eq!(targets_of(&preview), vec![c_file.clone()], "{:?}", preview.files);
        assert_eq!(preview.files[0].action, "overwrite");
        paste_apply(ClipPasteApply { id: preview.id, overwrite: vec![0], ..Default::default() }).unwrap();
        assert_eq!(fs::read_to_string(c.join("src/x.ts")).unwrap().trim_end(), "new");
        assert!(!w.join("src").exists());

        let preview = preview_of("// file: [DELETED] src/x.ts\n");
        assert_eq!(targets_of(&preview), vec![c_file.clone()], "{:?}", preview.files);
        assert_eq!(preview.files[0].action, "delete");

        fs::create_dir_all(w.join("src")).unwrap();
        fs::write(w.join("src/x.ts"), "w\n").unwrap();
        let preview = preview_of("// file: src/x.ts\nnew\n");
        assert!(targets_of(&preview).is_empty(), "{:?}", preview.files);
        assert_eq!(preview.files[0].reason.as_deref(), Some("AMBIGUOUS_PATH"), "{:?}", preview.files);
    }

    /// Workspace `W` (a plain folder) with the content root `x/a`, a repository
    /// whose committed `src/f.ts` is modified. Returns (W, a).
    fn workspace_with_external_root(tmp: &Path) -> (PathBuf, PathBuf) {
        let base = dunce::canonicalize(tmp).unwrap();
        let w = base.join("W");
        fs::create_dir_all(&w).unwrap();
        fs::write(w.join("notes.txt"), "w\n").unwrap();
        let a = repo(&base.join("x/a"));
        fs::create_dir_all(a.join("src")).unwrap();
        commit_file(&a, "src/f.ts", Some("f1\n"), "add f");
        fs::write(a.join("src/f.ts"), "f2\n").unwrap();
        (w, a)
    }

    #[test]
    fn a_project_with_several_roots_names_none_and_restores_a_root_label_into_that_root() {
        let tmp = tempfile::tempdir().unwrap();
        let (w, a) = workspace_with_external_root(tmp.path());
        let roots = vec![a.clone()];
        let source = ClipCopySource::Changes { paths: vec![a.clone()], side: ClipChangeSide::Working };
        let text = copy_in(&w, &roots, source, &Settings::default()).unwrap().text;
        assert!(!text.contains("// clipcode-root:"), "{text}");
        assert!(text.contains("// file: [MODIFIED] a/src/f.ts\n"), "{text}");

        fs::write(a.join("src/f.ts"), "f1\n").unwrap();
        let preview = paste_preview_into(&w, None, &roots, &text, false, &[], &Settings::default()).unwrap();
        assert_eq!(preview.suggestion, None);
        assert_eq!(preview.files.len(), 1, "{:?}", preview.files);
        assert_eq!(preview.files[0].target.as_deref().map(|t| slash(Path::new(t))), Some(slash(&a.join("src/f.ts"))));
        assert_eq!(preview.files[0].action, "overwrite");
        paste_apply(ClipPasteApply { id: preview.id, overwrite: vec![0], ..Default::default() }).unwrap();
        assert_eq!(fs::read_to_string(a.join("src/f.ts")).unwrap().trim_end(), "f2");
        assert!(!w.join("a").exists());
    }

    #[test]
    fn a_root_label_restores_into_its_root_even_under_a_clipcode_root_line() {
        let tmp = tempfile::tempdir().unwrap();
        let (w, a) = workspace_with_external_root(tmp.path());
        let roots = vec![a.clone()];
        let text = "// clipcode-root: W\n// file: a/src/f.ts\nf3\n";
        let preview = paste_preview_into(&w, None, &roots, text, false, &[], &Settings::default()).unwrap();
        assert_eq!(preview.files.len(), 1, "{:?}", preview.files);
        assert_eq!(preview.files[0].target.as_deref().map(|t| slash(Path::new(t))), Some(slash(&a.join("src/f.ts"))));

        // A label the project also holds as a folder is ambiguous: nothing is written to either.
        fs::create_dir_all(w.join("a/src")).unwrap();
        let preview = paste_preview_into(&w, None, &roots, text, false, &[], &Settings::default()).unwrap();
        assert!(preview.files.iter().all(|f| f.target.is_none()), "{:?}", preview.files);
    }

    #[test]
    fn a_single_root_project_still_names_itself() {
        let tmp = tempfile::tempdir().unwrap();
        let (w, a) = workspace_with_external_root(tmp.path());
        let source = ClipCopySource::Changes { paths: vec![a.clone()], side: ClipChangeSide::Working };
        let text = copy_in(&w, &[], source, &Settings::default()).unwrap().text;
        assert!(text.starts_with("// clipcode-root: W\n"), "{text}");
        let text = copy_in(&w, &[], ClipCopySource::Files { paths: vec![w.join("notes.txt")] }, &Settings::default())
            .unwrap()
            .text;
        assert!(text.starts_with("// clipcode-root: W\n"), "{text}");
    }

    /// The first line and the header paths (change labels dropped) of a payload.
    fn spelling(text: &str) -> (String, Vec<String>) {
        let headers = text
            .lines()
            .filter_map(|l| l.strip_prefix("// file: "))
            .map(|p| p.split_once("] ").filter(|_| p.starts_with('[')).map_or(p, |(_, rest)| rest).to_string())
            .collect();
        (text.lines().next().unwrap_or("").to_string(), headers)
    }

    #[test]
    fn files_and_changes_spell_the_same_files_alike() {
        let tmp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(tmp.path()).unwrap();
        let m = repo(&base.join("M"));
        let ext = repo(&base.join("ext"));
        fs::write(m.join("README.md"), "m\n").unwrap();
        fs::write(ext.join("README.md"), "ext\n").unwrap();
        let same = |content_roots: &[PathBuf], files: Vec<PathBuf>, repos: Vec<PathBuf>| {
            let f = copy_in(&m, content_roots, ClipCopySource::Files { paths: files }, &Settings::default()).unwrap();
            let changes = ClipCopySource::Changes { paths: repos, side: ClipChangeSide::Working };
            let c = copy_in(&m, content_roots, changes, &Settings::default()).unwrap();
            assert_eq!(spelling(&f.text), spelling(&c.text), "Files:\n{}\nChanges:\n{}", f.text, c.text);
            spelling(&f.text)
        };
        // Only a file of a repository beside the project: no project root covers it, so it is absolute.
        let abs = format!("{}/README.md", slash(&ext));
        let (first, headers) = same(&[], vec![ext.join("README.md")], vec![ext.clone()]);
        assert_eq!(first, "// clipcode-root: M");
        assert_eq!(headers, vec![abs.clone()]);
        // A project file and the external one, in either order.
        for (files, repos) in [
            (vec![m.join("README.md"), ext.join("README.md")], vec![m.clone(), ext.clone()]),
            (vec![ext.join("README.md"), m.join("README.md")], vec![ext.clone(), m.clone()]),
        ] {
            let (first, mut headers) = same(&[], files, repos);
            headers.sort();
            assert_eq!(first, "// clipcode-root: M");
            assert_eq!(headers, vec![abs.clone(), "README.md".to_string()]);
        }
        // The repository as a content root of the project: no root line, labelled alike.
        let (first, headers) = same(std::slice::from_ref(&ext), vec![ext.join("README.md")], vec![ext.clone()]);
        assert!(!first.starts_with("// clipcode-root:"), "{first}");
        assert_eq!(headers, vec!["ext/README.md"]);
    }

    #[test]
    fn a_monorepo_copy_restores_into_the_project_without_adjustment() {
        let tmp = tempfile::tempdir().unwrap();
        let (m, r, _, _) = monorepo(tmp.path());
        fs::write(r.join("src/a.ts"), "a3\n").unwrap();
        let text = copied(&m, ClipCopySource::Changes { paths: vec![r.clone()], side: ClipChangeSide::Working });
        fs::write(r.join("src/a.ts"), "a2\n").unwrap();
        let preview = paste_preview(&m, &text, false, &[], &Settings::default()).unwrap();
        assert_eq!(preview.suggestion, None);
        assert_eq!(preview.files.len(), 1, "{:?}", preview.files);
        let target = slash(&r.join("src/a.ts"));
        assert_eq!(preview.files[0].target.as_deref().map(|t| slash(Path::new(t))), Some(target));
        assert_eq!(preview.files[0].action, "overwrite");
    }

    #[test]
    fn commits_pasted_from_the_project_replay_into_the_selected_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let (_, src, _, c2) = monorepo(&tmp.path().join("src"));
        let commits = copied(
            &src,
            ClipCopySource::Commits { repo: src.clone(), tip: c2.clone(), selected: vec![c2], paths: vec![] },
        );
        let dst = dunce::canonicalize(tmp.path()).unwrap().join("dst");
        let target = repo(&dst.join("repo"));
        fs::create_dir_all(target.join("src")).unwrap();
        commit_file(&target, "src/a.ts", Some("a1\n"), "add a");

        // The project root is a plain folder: the files destination, never the replay's.
        assert!(paste_preview(&dst, &commits, false, &[], &Settings::default()).is_err());
        let preview = paste_preview_into(&dst, Some(&target), &[], &commits, false, &[], &Settings::default()).unwrap();
        assert_eq!(preview.mode, "commits");
        assert_eq!(slash(Path::new(&preview.destination)), slash(&target));
        let result =
            paste_apply(ClipPasteApply { id: preview.id, overwrite_existing: true, ..Default::default() }).unwrap();
        assert_eq!(result.commits.len(), 1, "{:?}", result.errors);
        assert_eq!(fs::read_to_string(target.join("src/a.ts")).unwrap(), "a2\n");
    }

    #[test]
    fn files_outside_the_project_and_any_repo_copy_with_absolute_headers() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        fs::write(a.join("main.kt"), "fun main() {}\n").unwrap();
        let outside = dunce::canonicalize(tmp.path()).unwrap().join("loose");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join(".zshrc"), "export A=1\n").unwrap();
        let abs = format!("{}/.zshrc", slash(&outside));

        // The external file first: the project file keeps its relative header.
        for paths in [vec![outside.join(".zshrc"), a.join("main.kt")], vec![a.join("main.kt"), outside.join(".zshrc")]]
        {
            let copied = copy(&a, ClipCopySource::Files { paths }, &Settings::default()).unwrap();
            assert_eq!(copied.files, 2, "{}", copied.text);
            assert!(copied.text.contains("// file: main.kt"), "{}", copied.text);
            assert!(copied.text.contains(&format!("// file: {abs}")), "{}", copied.text);
        }

        // Only the external file: still copies, with the absolute header.
        let copied =
            copy(&a, ClipCopySource::Files { paths: vec![outside.join(".zshrc")] }, &Settings::default()).unwrap();
        assert_eq!(copied.files, 1);
        assert!(copied.text.contains(&format!("// file: {abs}")), "{}", copied.text);
    }

    #[test]
    fn several_external_roots_and_a_project_file_copy_in_any_order() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        fs::write(a.join("main.kt"), "fun main() {}\n").unwrap();
        let base = dunce::canonicalize(tmp.path()).unwrap();
        // Two roots no repository covers, with the same basename and file name.
        let x = base.join("x/loose");
        let y = base.join("y/loose");
        for d in [&x, &y] {
            fs::create_dir_all(d).unwrap();
            fs::write(d.join(".zshrc"), "export A=1\n").unwrap();
        }
        let orders = [
            vec![x.join(".zshrc"), y.join(".zshrc"), a.join("main.kt")],
            vec![a.join("main.kt"), x.join(".zshrc"), y.join(".zshrc")],
            vec![x.join(".zshrc"), a.join("main.kt"), y.join(".zshrc")],
        ];
        for paths in orders {
            let copied = copy(&a, ClipCopySource::Files { paths }, &Settings::default()).unwrap();
            assert_eq!(copied.files, 3, "{}", copied.text);
            assert!(copied.text.contains("// file: main.kt"), "{}", copied.text);
            for d in [&x, &y] {
                assert!(copied.text.contains(&format!("// file: {}/.zshrc", slash(d))), "{}", copied.text);
            }
        }
    }

    #[test]
    fn filter_rules_still_match_project_files_when_an_external_file_is_selected_first() {
        use ide_clip::settings::{FilterAction, FilterRule, FilterType};
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        fs::write(a.join("main.kt"), "fun main() {}\n").unwrap();
        fs::write(a.join("secret.txt"), "s\n").unwrap();
        let outside = dunce::canonicalize(tmp.path()).unwrap().join("loose");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join(".zshrc"), "export A=1\n").unwrap();
        let settings = Settings {
            use_filters: true,
            use_exclude_filters: true,
            filter_rules: vec![FilterRule {
                kind: FilterType::Path,
                action: FilterAction::Exclude,
                value: a.join("secret.txt").to_string_lossy().into_owned(),
                enabled: true,
            }],
            ..Settings::default()
        };
        let paths = vec![outside.join(".zshrc"), a.join("main.kt"), a.join("secret.txt")];
        let copied = copy(&a, ClipCopySource::Files { paths }, &settings).unwrap();
        assert!(copied.text.contains("// file: main.kt"), "{}", copied.text);
        assert!(!copied.text.contains("secret.txt"), "{}", copied.text);
    }

    #[test]
    fn apply_reports_only_the_files_it_wrote() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        fs::write(a.join("README.md"), "from a\n").unwrap();
        let copied =
            copy(&a, ClipCopySource::Files { paths: vec![a.join("README.md")] }, &Settings::default()).unwrap();
        let b = repo(&tmp.path().join("b"));

        // An existing file not chosen for overwrite is left alone and not reported.
        let preview = paste_preview(&b, &copied.text, false, &[], &Settings::default()).unwrap();
        let (_, kept) = paste_apply_with_paths(ClipPasteApply { id: preview.id, ..Default::default() }).unwrap();
        assert!(kept.is_empty());

        let preview = paste_preview(&b, &copied.text, false, &[], &Settings::default()).unwrap();
        let (_, written) =
            paste_apply_with_paths(ClipPasteApply { id: preview.id, overwrite: vec![0], ..Default::default() })
                .unwrap();
        assert_eq!(written.len(), 1);
        assert!(written[0].ends_with("README.md"));
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_write_is_not_reported_as_written() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        fs::create_dir_all(a.join("locked")).unwrap();
        fs::write(a.join("locked/f.txt"), "from a\n").unwrap();
        fs::write(a.join("ok.txt"), "from a\n").unwrap();
        let copied = copy(
            &a,
            ClipCopySource::Files { paths: vec![a.join("locked/f.txt"), a.join("ok.txt")] },
            &Settings::default(),
        )
        .unwrap();
        let b = repo(&tmp.path().join("b"));
        fs::create_dir_all(b.join("locked")).unwrap();
        fs::write(b.join("locked/f.txt"), "mine\n").unwrap();
        fs::set_permissions(b.join("locked"), fs::Permissions::from_mode(0o555)).unwrap();

        let preview = paste_preview(&b, &copied.text, false, &[], &Settings::default()).unwrap();
        let all: Vec<u32> = (0..preview.files.len() as u32).collect();
        let outcome = paste_apply_with_paths(ClipPasteApply { id: preview.id, overwrite: all, ..Default::default() });
        fs::set_permissions(b.join("locked"), fs::Permissions::from_mode(0o755)).unwrap();
        let (result, written) = outcome.unwrap();
        assert!(!result.errors.is_empty(), "the locked write must fail: {result:?}");
        assert!(written.iter().all(|p| !p.ends_with("locked/f.txt")), "{written:?}");
        assert!(written.iter().any(|p| p.ends_with("ok.txt")), "{written:?}");
    }

    #[test]
    fn files_round_trip_through_the_clipcode_format() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        fs::create_dir_all(a.join("src")).unwrap();
        fs::write(a.join("src/App.kt"), "fun main() = println(\"hi\")\n").unwrap();
        let copied = copy(&a, ClipCopySource::Files { paths: vec![a.join("src")] }, &Settings::default()).unwrap();
        assert_eq!(copied.mode, "files");
        assert_eq!(copied.files, 1);
        assert!(copied.text.contains("// file: src/App.kt"), "{}", copied.text);

        let b = repo(&tmp.path().join("b"));
        let preview = paste_preview(&b, &copied.text, false, &[], &Settings::default()).unwrap();
        assert_eq!(preview.mode, "files");
        assert_eq!(
            preview.files.iter().map(|f| (f.path.as_str(), f.action.as_str())).collect::<Vec<_>>(),
            [("src/App.kt", "create")]
        );
        let result = paste_apply(ClipPasteApply { id: preview.id, ..Default::default() }).unwrap();
        assert_eq!(result.created, 1);
        assert_eq!(fs::read_to_string(b.join("src/App.kt")).unwrap(), "fun main() = println(\"hi\")");
    }

    #[test]
    fn an_existing_file_is_overwritten_only_when_chosen() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        fs::write(a.join("README.md"), "from a\n").unwrap();
        let copied =
            copy(&a, ClipCopySource::Files { paths: vec![a.join("README.md")] }, &Settings::default()).unwrap();
        let b = repo(&tmp.path().join("b"));

        let preview = paste_preview(&b, &copied.text, false, &[], &Settings::default()).unwrap();
        assert_eq!(preview.files[0].action, "overwrite");
        let kept = paste_apply(ClipPasteApply { id: preview.id, ..Default::default() }).unwrap();
        assert_eq!(kept.overwritten, 0);
        assert_eq!(fs::read_to_string(b.join("README.md")).unwrap(), "base\n");

        let preview = paste_preview(&b, &copied.text, false, &[], &Settings::default()).unwrap();
        let written = paste_apply(ClipPasteApply { id: preview.id, overwrite: vec![0], ..Default::default() }).unwrap();
        assert_eq!(written.overwritten, 1);
        assert_eq!(fs::read_to_string(b.join("README.md")).unwrap(), "from a");
    }

    #[test]
    fn staged_changes_carry_their_labels() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        fs::write(a.join("README.md"), "changed\n").unwrap();
        fs::write(a.join("new.txt"), "new\n").unwrap();
        git(&a, &["add", "-A"]);
        fs::write(a.join("README.md"), "changed again, unstaged\n").unwrap();
        let copied = copy(
            &a,
            ClipCopySource::Changes { paths: vec![a.clone()], side: ClipChangeSide::Staged },
            &Settings::default(),
        )
        .unwrap();
        assert!(copied.text.contains("// file: [MODIFIED] README.md"), "{}", copied.text);
        assert!(copied.text.contains("// file: [NEW] new.txt"), "{}", copied.text);
        // The index's content, not the working tree's.
        assert!(copied.text.contains("changed\n") && !copied.text.contains("unstaged"), "{}", copied.text);
    }

    #[test]
    fn commits_replay_with_their_message_and_author() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        fs::write(a.join("one.txt"), "1\n").unwrap();
        git(&a, &["add", "-A"]);
        git(&a, &["commit", "-q", "-m", "feat: one", "--author", "Alice <alice@example.com>"]);
        let first = git(&a, &["rev-parse", "HEAD"]);
        fs::write(a.join("two.txt"), "2\n").unwrap();
        git(&a, &["add", "-A"]);
        git(&a, &["commit", "-q", "-m", "feat: two"]);
        let tip = git(&a, &["rev-parse", "HEAD"]);

        let copied = copy(
            &a,
            ClipCopySource::Commits { repo: a.clone(), tip: tip.clone(), selected: vec![tip, first], paths: vec![] },
            &Settings::default(),
        )
        .unwrap();
        assert_eq!(copied.mode, "commits");
        assert_eq!(copied.commits, 2);
        assert!(copied.text.starts_with("// snip-sync commits v1\n"));

        let b = repo(&tmp.path().join("b"));
        let preview = paste_preview(&b, &copied.text, false, &[], &Settings::default()).unwrap();
        assert_eq!(preview.mode, "commits");
        assert_eq!(preview.commits.len(), 2);
        let result = paste_apply(ClipPasteApply { id: preview.id, ..Default::default() }).unwrap();
        assert_eq!(result.commits.len(), 2, "{:?}", result.errors);
        assert_eq!(git(&b, &["log", "-2", "--format=%s|%an"]), "feat: two|Tester\nfeat: one|Alice");
        assert_eq!(fs::read_to_string(b.join("two.txt")).unwrap(), "2\n");
    }

    #[test]
    fn a_range_copies_the_files_changed_between_two_revisions() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        let base = git(&a, &["rev-parse", "HEAD"]);
        git(&a, &["checkout", "-q", "-b", "topic"]);
        fs::write(a.join("feature.txt"), "f\n").unwrap();
        git(&a, &["add", "-A"]);
        git(&a, &["commit", "-q", "-m", "topic"]);
        let tip = git(&a, &["rev-parse", "HEAD"]);
        let files = copy(
            &a,
            ClipCopySource::Range {
                repo: a.clone(),
                base: base.clone(),
                tip: tip.clone(),
                paths: vec![],
                repo_relative: false,
            },
            &Settings::default(),
        )
        .unwrap();
        assert!(files.text.contains("// file: [NEW] feature.txt"), "{}", files.text);
        let commits =
            copy(&a, ClipCopySource::CommitRange { repo: a.clone(), base, tip }, &Settings::default()).unwrap();
        assert_eq!(commits.commits, 1);
    }

    #[test]
    fn pr_range_copies_paths_relative_to_the_selected_checkout() {
        let tmp = tempfile::tempdir().unwrap();
        let project = repo(&tmp.path().join("project"));
        let independent = repo(&project.join("tools"));
        let tools_base = git(&independent, &["rev-parse", "HEAD"]);
        let tools_tip = commit_file(&independent, "feature.txt", Some("independent repo\n"), "tools feature");
        let base = commit_file(&project, "before.txt", Some("renamed content\n"), "base");
        let first = project.join("worktrees").join("feature-a");
        let second = project.with_file_name("feature-b");
        fs::create_dir_all(first.parent().unwrap()).unwrap();
        git(&project, &["worktree", "add", "-q", "-b", "feature-a", first.to_str().unwrap()]);
        git(&project, &["worktree", "add", "-q", "-b", "feature-b", second.to_str().unwrap()]);
        let other = commit_file(&second, "other.txt", Some("other branch\n"), "feature B");
        git(&first, &["mv", "before.txt", "after.txt"]);
        let tip = commit_file(&first, "feature.txt", Some("committed feature\n"), "feature A");
        fs::write(first.join("feature.txt"), "dirty worktree\n").unwrap();

        let copy_pr = |repo: &Path, base: &str, tip: &str| {
            copy_in(
                &project,
                &[],
                ClipCopySource::Range {
                    repo: repo.to_path_buf(),
                    base: base.into(),
                    tip: tip.into(),
                    paths: vec![],
                    repo_relative: true,
                },
                &Settings::default(),
            )
            .unwrap()
            .text
        };
        let text = copy_pr(&first, &base, &tip);
        let (_, mut paths) = spelling(&text);
        paths.sort();
        assert_eq!(paths, ["after.txt", "feature.txt"], "{text}");
        assert!(text.contains("committed feature"), "{text}");
        assert!(!text.contains("dirty worktree") && !text.contains("independent repo"), "{text}");
        assert_eq!(spelling(&copy_pr(&second, &base, &other)).1, ["other.txt"]);
        assert_eq!(spelling(&copy_pr(&independent, &tools_base, &tools_tip)).1, ["tools/feature.txt"]);

        let dest = repo(&tmp.path().join("destination"));
        let preview = paste_preview(&dest, &text, false, &[], &Settings::default()).unwrap();
        assert!(
            preview
                .files
                .iter()
                .any(|f| { f.target.as_deref().map(Path::new) == Some(dest.join("feature.txt").as_path()) })
        );
    }

    /// `tmp/project` with a linked worktree at `worktrees/<name>` whose branch adds `src/app.txt` and
    /// `private.txt` and changes `README.md`. Returns (project, worktree, base, tip).
    fn pr_worktree(tmp: &Path, name: &str) -> (PathBuf, PathBuf, String, String) {
        let project = repo(&tmp.join("project"));
        let base = git(&project, &["rev-parse", "HEAD"]);
        let wt = project.join("worktrees").join(name);
        fs::create_dir_all(wt.parent().unwrap()).unwrap();
        git(&project, &["worktree", "add", "-q", "-b", "feature", wt.to_str().unwrap()]);
        fs::create_dir_all(wt.join("src")).unwrap();
        fs::write(wt.join("src/app.txt"), "app body\n").unwrap();
        fs::write(wt.join("private.txt"), "private body\n").unwrap();
        let tip = commit_file(&wt, "README.md", Some("readme body\n"), "feature");
        (project, wt, base, tip)
    }

    fn range_copy(
        project: &Path,
        content_roots: &[PathBuf],
        repo: &Path,
        (base, tip): (&str, &str),
        repo_relative: bool,
        settings: &Settings,
    ) -> String {
        let source = ClipCopySource::Range {
            repo: repo.to_path_buf(),
            base: base.into(),
            tip: tip.into(),
            paths: vec![],
            repo_relative,
        };
        copy_in(project, content_roots, source, settings).map_or_else(|e| format!("error: {e:?}"), |r| r.text)
    }

    fn path_rule(action: ide_clip::settings::FilterAction, value: &str) -> Settings {
        Settings {
            use_filters: true,
            use_include_filters: true,
            use_exclude_filters: true,
            filter_rules: vec![ide_clip::settings::FilterRule {
                kind: ide_clip::settings::FilterType::Path,
                action,
                value: value.into(),
                enabled: true,
            }],
            ..Settings::default()
        }
    }

    fn kept(text: &str) -> Vec<&'static str> {
        ["app body", "private body", "readme body"].into_iter().filter(|b| text.contains(b)).collect()
    }

    #[test]
    fn pr_range_filters_decide_like_the_git_log_copy() {
        use ide_clip::settings::FilterAction::{Exclude, Include};
        let tmp = tempfile::tempdir().unwrap();
        let (project, wt, base, tip) = pr_worktree(tmp.path(), "feature-a");
        let all = vec!["app body", "private body", "readme body"];
        let cases = [
            (path_rule(Exclude, "worktrees/feature-a/private.txt"), vec!["app body", "readme body"]),
            (path_rule(Include, "worktrees/feature-a/src"), vec!["app body"]),
            // The project's own README.md, not the worktree's.
            (path_rule(Exclude, "README.md"), all.clone()),
            (path_rule(Exclude, &slash(&wt.join("private.txt"))), vec!["app body", "readme body"]),
        ];
        for (settings, expected) in cases {
            let rule = &settings.filter_rules[0].value;
            let log = range_copy(&project, &[], &wt, (&base, &tip), false, &settings);
            let pr = range_copy(&project, &[], &wt, (&base, &tip), true, &settings);
            assert_eq!(kept(&log), expected, "Git Log, rule {rule}:\n{log}");
            assert_eq!(kept(&pr), expected, "PR, rule {rule}:\n{pr}");
        }
        let pr = range_copy(&project, &[], &wt, (&base, &tip), true, &Settings::default());
        let (_, mut paths) = spelling(&pr);
        paths.sort();
        assert_eq!(paths, ["README.md", "private.txt", "src/app.txt"], "{pr}");
    }

    /// The project with a linked worktree `feature-c` beside it whose branch adds `private.txt` and changes
    /// `README.md`. Returns (project, worktree, base, tip).
    fn outside_worktree(tmp: &Path) -> (PathBuf, PathBuf, String, String) {
        let (project, _, _, _) = pr_worktree(tmp, "feature-a");
        let base = git(&project, &["rev-parse", "main"]);
        let outside = project.with_file_name("feature-c");
        git(&project, &["worktree", "add", "-q", "-b", "feature-c", outside.to_str().unwrap()]);
        fs::write(outside.join("private.txt"), "private body\n").unwrap();
        let tip = commit_file(&outside, "README.md", Some("readme body\n"), "feature C");
        (project, outside, base, tip)
    }

    #[test]
    fn pr_range_filters_of_a_worktree_outside_the_project_decide_like_the_git_log_copy() {
        use ide_clip::settings::FilterAction::Exclude;
        let tmp = tempfile::tempdir().unwrap();
        let (project, outside, base, tip) = outside_worktree(tmp.path());
        for content_roots in [vec![], vec![outside.clone()]] {
            // The project's own README.md, and what Ignore When Copying stores for a path outside the project.
            for rule in ["README.md".to_string(), slash(&outside.join("private.txt"))] {
                let settings = path_rule(Exclude, &rule);
                let log = range_copy(&project, &content_roots, &outside, (&base, &tip), false, &settings);
                let pr = range_copy(&project, &content_roots, &outside, (&base, &tip), true, &settings);
                let expected =
                    if rule == "README.md" { vec!["private body", "readme body"] } else { vec!["readme body"] };
                assert_eq!(kept(&log), expected, "{log}");
                assert_eq!(kept(&pr), kept(&log), "rule {rule}\nGit Log:\n{log}\nPR:\n{pr}");
            }
        }
    }

    #[test]
    #[ignore = "known gap: filter_root is one root, so a content root's label spelling needs ide-clip"]
    fn pr_range_filters_of_a_worktree_under_a_content_root_decide_like_the_git_log_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let (project, outside, base, tip) = outside_worktree(tmp.path());
        let content_roots = [outside.clone()];
        // The Git Log copy spells this file `feature-c/private.txt` (the content root's label).
        let settings = path_rule(ide_clip::settings::FilterAction::Exclude, "feature-c/private.txt");
        let log = range_copy(&project, &content_roots, &outside, (&base, &tip), false, &settings);
        let pr = range_copy(&project, &content_roots, &outside, (&base, &tip), true, &settings);
        assert_eq!(kept(&pr), kept(&log), "Git Log:\n{log}\nPR:\n{pr}");
    }

    #[cfg(unix)]
    #[test]
    fn pr_range_of_a_worktree_named_with_a_trailing_space() {
        let tmp = tempfile::tempdir().unwrap();
        let (project, wt, base, tip) = pr_worktree(tmp.path(), "feature-a ");
        let log = range_copy(&project, &[], &wt, (&base, &tip), false, &Settings::default());
        assert!(spelling(&log).1.contains(&"worktrees/feature-a /src/app.txt".to_string()), "{log}");
        let pr = range_copy(&project, &[], &wt, (&base, &tip), true, &Settings::default());
        assert!(spelling(&pr).1.contains(&"src/app.txt".to_string()), "{pr}");
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "pre-existing: PathResolver trims the anchor root's trailing space (ide-clip)"]
    fn a_git_log_range_of_a_project_named_with_a_trailing_space() {
        let tmp = tempfile::tempdir().unwrap();
        let project = repo(&tmp.path().join("project "));
        let base = git(&project, &["rev-parse", "HEAD"]);
        let tip = commit_file(&project, "app.txt", Some("app body\n"), "app");
        let log = range_copy(&project, &[], &project, (&base, &tip), false, &Settings::default());
        assert_eq!(spelling(&log).1, ["app.txt"], "{log}");
    }

    #[cfg(unix)]
    #[test]
    fn pr_range_through_a_symlinked_project_path() {
        use ide_clip::settings::FilterAction::Exclude;
        let tmp = tempfile::tempdir().unwrap();
        let real = dunce::canonicalize(tmp.path()).unwrap().join("real");
        let (_, _, base, tip) = pr_worktree(&real, "feature-a");
        let link = real.with_file_name("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let project = link.join("project");
        let wt = project.join("worktrees/feature-a");
        let pr = range_copy(&project, &[], &wt, (&base, &tip), true, &Settings::default());
        let (_, mut paths) = spelling(&pr);
        paths.sort();
        assert_eq!(paths, ["README.md", "private.txt", "src/app.txt"], "{pr}");
        let settings = path_rule(Exclude, "worktrees/feature-a/private.txt");
        let pr = range_copy(&project, &[], &wt, (&base, &tip), true, &settings);
        assert_eq!(kept(&pr), ["app body", "readme body"], "{pr}");
    }

    #[test]
    fn pr_range_names_the_project_and_pastes_like_a_git_log_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let (project, wt, base, tip) = pr_worktree(tmp.path(), "feature-a");
        let other = repo(&tmp.path().join("other"));
        for content_roots in [vec![], vec![other]] {
            let log = range_copy(&project, &content_roots, &wt, (&base, &tip), false, &Settings::default());
            let pr = range_copy(&project, &content_roots, &wt, (&base, &tip), true, &Settings::default());
            let root = ide_clip::format::extract_source_root;
            assert_eq!(root(&pr), root(&log), "Git Log:\n{log}\nPR:\n{pr}");
        }
        let pr = range_copy(&project, &[], &wt, (&base, &tip), true, &Settings::default());
        assert!(pr.starts_with("// clipcode-root: project\n"), "{pr}");
        let into_project = paste_preview(&project, &pr, false, &[], &Settings::default()).unwrap();
        assert_eq!(into_project.suggestion, None);
        let parent = dunce::canonicalize(tmp.path()).unwrap();
        let into_parent = paste_preview(&parent, &pr, false, &[], &Settings::default()).unwrap();
        assert_eq!(into_parent.suggestion.as_deref(), Some("place everything under \"project/\""));
    }

    #[test]
    fn pr_range_of_a_nested_repositorys_worktree_keeps_project_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let project = repo(&tmp.path().join("project"));
        let tools = repo(&project.join("tools"));
        let base = git(&tools, &["rev-parse", "HEAD"]);
        let wt = project.join("tools-wt");
        git(&tools, &["worktree", "add", "-q", "-b", "feature", wt.to_str().unwrap()]);
        let tip = commit_file(&wt, "feature.txt", Some("tools feature\n"), "tools feature");
        let pr = range_copy(&project, &[], &wt, (&base, &tip), true, &Settings::default());
        assert_eq!(spelling(&pr).1, ["tools-wt/feature.txt"], "{pr}");
    }

    fn commit_file(dir: &Path, name: &str, body: Option<&str>, msg: &str) -> String {
        match body {
            Some(b) => fs::write(dir.join(name), b).unwrap(),
            None => fs::remove_file(dir.join(name)).unwrap(),
        }
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-q", "-m", msg]);
        git(dir, &["rev-parse", "HEAD"])
    }

    #[test]
    fn a_commit_list_copies_only_the_selected_commits_files_at_the_newest_one() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        let c1 = commit_file(&a, "one.txt", Some("1\n"), "one");
        commit_file(&a, "between.txt", Some("skipped\n"), "between");
        let c3 = commit_file(&a, "one.txt", Some("1 changed\n"), "three");
        commit_file(&a, "gone.txt", Some("g\n"), "add gone");
        let c5 = commit_file(&a, "gone.txt", None, "remove gone");
        let c6 = commit_file(&a, "six.txt", Some("6\n"), "six");

        // c1, c3, c5, c6 are not one chain: `between.txt` and the "add gone" commit sit between them.
        let out = copy(
            &a,
            ClipCopySource::CommitList { repo: a.clone(), revs: vec![c6, c5, c3, c1], paths: vec![] },
            &Settings::default(),
        )
        .unwrap();
        assert!(!out.text.contains("between.txt"), "{}", out.text);
        assert!(out.text.contains("six.txt"), "{}", out.text);
        // one.txt appears once, with the newest selected commit's content.
        assert_eq!(out.text.matches("] one.txt").count(), 1, "{}", out.text);
        assert!(out.text.contains("1 changed"), "{}", out.text);
        assert!(out.text.contains("[DELETED] gone.txt"), "{}", out.text);
        assert_eq!(out.files, 3);
    }

    #[test]
    fn a_commit_list_does_not_resurrect_a_path_a_newer_selected_commit_renamed_away() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        commit_file(&a, "a.txt", Some("base content line one\nline two\nline three\n"), "add a");
        let c1 = commit_file(&a, "a.txt", Some("base content line one\nline two\nline three\nold edit\n"), "edit a");
        commit_file(&a, "other.txt", Some("unrelated\n"), "unrelated");
        git(&a, &["mv", "a.txt", "b.txt"]);
        git(&a, &["commit", "-q", "-m", "rename a to b"]);
        let c3 = git(&a, &["rev-parse", "HEAD"]);

        let out = copy(
            &a,
            ClipCopySource::CommitList { repo: a.clone(), revs: vec![c3, c1], paths: vec![] },
            &Settings::default(),
        )
        .unwrap();
        assert!(out.text.contains("b.txt"), "{}", out.text);
        assert!(!out.text.contains("a.txt"), "{}", out.text);
        assert_eq!(out.files, 1, "{}", out.text);

        // An older commit that only touches other files is unaffected.
        let out = copy(
            &a,
            ClipCopySource::CommitList { repo: a.clone(), revs: vec![git(&a, &["rev-parse", "HEAD"])], paths: vec![] },
            &Settings::default(),
        )
        .unwrap();
        assert_eq!(out.files, 1, "{}", out.text);
    }

    /// A merge whose first parent renamed `a.txt` to `b.txt` lists `M b.txt` against that parent
    /// and `R a.txt -> b.txt` against the second: the rename source must still count as renamed
    /// away, or an older selected commit on the second parent's side resurrects `a.txt`.
    #[test]
    fn a_commit_list_does_not_resurrect_a_path_a_selected_merge_renamed_away_on_one_side() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        let body: String = (1..=20).map(|i| format!("shared line {i}\n")).collect();
        commit_file(&a, "a.txt", Some(&body), "add a");
        git(&a, &["checkout", "-q", "-b", "feature"]);
        let edit = commit_file(&a, "a.txt", Some(&format!("{body}feature edit\n")), "edit a on feature");
        git(&a, &["checkout", "-q", "main"]);
        git(&a, &["mv", "a.txt", "b.txt"]);
        git(&a, &["commit", "-q", "-m", "rename a to b"]);
        git(&a, &["merge", "-q", "--no-ff", "-m", "merge feature", "feature"]);
        let merge = git(&a, &["rev-parse", "HEAD"]);
        // The shape under test: one parent lists the target as modified, the other as a rename.
        let first = git(&a, &["diff-tree", "-r", "--name-status", "--no-commit-id", "-M", "HEAD^1", "HEAD"]);
        let second = git(&a, &["diff-tree", "-r", "--name-status", "--no-commit-id", "-M", "HEAD^2", "HEAD"]);
        assert_eq!(first, "M\tb.txt");
        assert!(second.starts_with('R') && second.ends_with("a.txt\tb.txt"), "{second}");

        let out = copy(
            &a,
            ClipCopySource::CommitList { repo: a.clone(), revs: vec![merge, edit], paths: vec![] },
            &Settings::default(),
        )
        .unwrap();
        assert!(out.text.contains("b.txt"), "{}", out.text);
        assert!(!out.text.contains("a.txt"), "{}", out.text);
        assert_eq!(out.files, 1, "{}", out.text);
    }

    /// Every file of a picker tree: path below the repository, size, flag.
    fn picked_files(node: &ClipScanNode, below: &str, out: &mut Vec<(String, f64, Option<String>)>) {
        for c in &node.children {
            let rel = if below.is_empty() { c.name.clone() } else { format!("{below}/{}", c.name) };
            if c.dir {
                picked_files(c, &rel, out);
            } else {
                out.push((rel, c.size, c.flag.clone()));
            }
        }
    }

    #[test]
    fn the_commit_picker_lists_what_a_copy_takes_and_the_copy_keeps_what_was_picked() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        fs::create_dir_all(a.join("src/deep")).unwrap();
        let base = commit_file(&a, "old.txt", Some("bye\n"), "add old");
        let c1 = commit_file(&a, "src/deep/x.ts", Some("let x\n"), "add x");
        let c2 = commit_file(&a, "src/deep/x.ts", Some("let xx\n"), "edit x");
        git(&a, &["commit", "-q", "--allow-empty", "-m", "empty"]);
        let c3 = git(&a, &["rev-parse", "HEAD"]);
        let c4 = commit_file(&a, "old.txt", None, "remove old");
        let settings = Settings::default();
        let tree = |source: &ClipCopySource| copy_scan_commits(&a, &[], source, &settings, &RunOptions::default());
        let files = |source: &ClipCopySource| {
            let mut out = Vec::new();
            picked_files(&tree(source).unwrap(), "", &mut out);
            out.into_iter().map(|(path, size, _)| (path, size)).collect::<Vec<_>>()
        };

        // Full source: the content at the newest commit, a deleted file's content before it went.
        let full = |paths| ClipCopySource::Range {
            repo: a.clone(),
            base: base.clone(),
            tip: c4.clone(),
            paths,
            repo_relative: false,
        };
        let list = |paths| ClipCopySource::CommitList { repo: a.clone(), revs: vec![c4.clone(), c1.clone()], paths };
        assert_eq!(files(&full(vec![])), [("src/deep/x.ts".into(), 7.0), ("old.txt".into(), 4.0)]);
        assert_eq!(files(&list(vec![])), [("src/deep/x.ts".into(), 6.0), ("old.txt".into(), 4.0)]);
        let root = tree(&full(vec![])).unwrap().path;
        assert_eq!(copied(&a, full(vec![root.clone()])), copied(&a, full(vec![])));
        assert_eq!(copied(&a, list(vec![root.clone()])), copied(&a, list(vec![])));
        let picked = copied(&a, full(vec![root.join("src")]));
        assert!(picked.contains("x.ts") && !picked.contains("old.txt"), "{picked}");

        // Replay: every version counts, a commit the pick emptied goes, one that was empty stays.
        let selected = vec![c4.clone(), c3, c2, c1];
        let replay =
            |paths| ClipCopySource::Commits { repo: a.clone(), tip: c4.clone(), selected: selected.clone(), paths };
        assert_eq!(files(&replay(vec![])), [("src/deep/x.ts".into(), 13.0), ("old.txt".into(), 0.0)]);
        assert_eq!(copied(&a, replay(vec![root.clone()])), copied(&a, replay(vec![])));
        let text = copied(&a, replay(vec![root.join("src/deep")]));
        let payload = commits::parse_commit_payload(&text).unwrap();
        let kept: Vec<_> = payload.commits.iter().map(|c| (c.message.trim(), c.files.len())).collect();
        assert_eq!(kept, [("add x", 1), ("edit x", 1), ("empty", 0)]);
        // The same for one commit, which is not read as a batch.
        let one =
            |paths| ClipCopySource::Commits { repo: a.clone(), tip: c4.clone(), selected: vec![c4.clone()], paths };
        assert_eq!(copy(&a, one(vec![root.join("src")]), &settings).unwrap().commits, 0);

        // A selection the copy would refuse is refused before anything is picked.
        let gap = ClipCopySource::Commits {
            repo: a.clone(),
            tip: c4.clone(),
            selected: vec![c4.clone(), base],
            paths: vec![],
        };
        assert!(tree(&gap).unwrap_err().message.contains("not contiguous"));
    }

    #[test]
    fn the_commit_picker_shows_a_deleted_non_text_file_as_the_marker_the_copy_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        fs::write(a.join("bin.dat"), [0u8; 500]).unwrap();
        git(&a, &["add", "."]);
        git(&a, &["commit", "-q", "-m", "bin"]);
        let rev = commit_file(&a, "bin.dat", None, "gone");
        let source = ClipCopySource::CommitFiles { repo: a.clone(), rev, paths: vec![] };
        let mut out = Vec::new();
        let tree = copy_scan_commits(&a, &[], &source, &Settings::default(), &RunOptions::default()).unwrap();
        picked_files(&tree, "", &mut out);
        assert_eq!(out, [("bin.dat".into(), 0.0, None)]);
    }

    #[cfg(unix)]
    #[test]
    fn the_commit_picker_filters_by_project_paths_through_a_symlinked_project() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        fs::create_dir(a.join("gen")).unwrap();
        commit_file(&a, "gen/x.txt", Some("x\n"), "gen");
        let rev = commit_file(&a, "kept.txt", Some("k\n"), "kept");
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&a, &link).unwrap();
        let settings = ide_clip::settings::normalize(&serde_json::json!({
            "useFilters": true,
            "useExcludeFilters": true,
            "filterRules": [{ "type": "PATH", "action": "EXCLUDE", "value": "gen", "enabled": true }],
        }));
        let source = ClipCopySource::RootRange { repo: link.clone(), tip: rev, paths: vec![] };
        let tree = copy_scan_commits(&link, &[], &source, &settings, &RunOptions::default()).unwrap();
        assert!(tree.children.iter().all(|c| c.name != "gen"), "{:?}", tree.children);
        assert!(!copied_with(&link, source, &settings).contains("gen/x.txt"));
    }

    /// A project folder named like an outside content root makes that label ambiguous: the copy spells the
    /// absolute path there, so a project-relative rule matches nothing. The picker must agree.
    #[test]
    fn the_commit_picker_filters_by_the_paths_the_copy_spells() {
        let tmp = tempfile::tempdir().unwrap();
        let project = repo(&tmp.path().join("p"));
        fs::create_dir(project.join("lib")).unwrap();
        let outside = repo(&tmp.path().join("x/lib"));
        fs::create_dir(outside.join("gen")).unwrap();
        for f in ["gen/a.txt", "b.txt"] {
            fs::write(outside.join(f), "x\n").unwrap();
        }
        git(&outside, &["add", "."]);
        git(&outside, &["commit", "-q", "-m", "both"]);
        let settings = ide_clip::settings::normalize(&serde_json::json!({
            "useFilters": true,
            "useExcludeFilters": true,
            "filterRules": [{ "type": "PATH", "action": "EXCLUDE", "value": "lib/gen", "enabled": true }],
        }));
        let rev = git(&outside, &["rev-parse", "HEAD"]);
        let source = ClipCopySource::CommitFiles { repo: outside.clone(), rev, paths: vec![] };
        let roots = [outside];
        let tree = copy_scan_commits(&project, &roots, &source, &settings, &RunOptions::default()).unwrap();
        let mut listed = Vec::new();
        picked_files(&tree, "", &mut listed);
        let copy = copy_in(&project, &roots, source, &settings).unwrap();
        for f in ["gen/a.txt", "b.txt"] {
            assert_eq!(listed.iter().any(|(p, ..)| p == f), copy.text.contains(f), "{f}: {listed:?}");
        }
        assert_eq!(listed.len() as f64, copy.files as f64);
    }

    #[test]
    fn the_commit_picker_reads_a_file_an_octopus_merge_deleted_from_the_parent_that_had_it() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        let base = git(&a, &["rev-parse", "HEAD"]);
        let mut parents = Vec::new();
        for n in 1..=3 {
            git(&a, &["checkout", "-q", "--detach", &base]);
            parents.push(commit_file(&a, &format!("f{n}"), Some("12345678\n"), "side"));
        }
        let tree = git(&a, &["rev-parse", &format!("{}^{{tree}}", base)]);
        let args = ["commit-tree", &tree, "-p", &parents[0], "-p", &parents[1], "-p", &parents[2], "-m", "octopus"];
        let source = ClipCopySource::CommitFiles { repo: a.clone(), rev: git(&a, &args), paths: vec![] };
        let tree = copy_scan_commits(&a, &[], &source, &Settings::default(), &RunOptions::default()).unwrap();
        let mut out = Vec::new();
        picked_files(&tree, "", &mut out);
        assert!(!out.is_empty() && out.iter().all(|(_, size, _)| *size == 9.0), "{out:?}");
        assert!(out.iter().any(|(p, ..)| p == "f3"), "{out:?}");
    }

    /// The copy refuses a path that is now a link out of the repository; the picker must open to untick it.
    #[cfg(unix)]
    #[test]
    fn the_commit_picker_opens_when_a_file_is_now_a_link_out_of_the_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        for f in ["one.txt", "two.txt"] {
            fs::write(a.join(f), "x\n").unwrap();
        }
        git(&a, &["add", "."]);
        git(&a, &["commit", "-q", "-m", "both"]);
        fs::write(tmp.path().join("outside"), "o\n").unwrap();
        fs::remove_file(a.join("two.txt")).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("outside"), a.join("two.txt")).unwrap();
        let settings = ide_clip::settings::normalize(&serde_json::json!({
            "useFilters": true,
            "useExcludeFilters": true,
            "filterRules": [{ "type": "PATH", "action": "EXCLUDE", "value": "none", "enabled": true }],
        }));
        let rev = git(&a, &["rev-parse", "HEAD"]);
        let source = |paths| ClipCopySource::CommitFiles { repo: a.clone(), rev: rev.clone(), paths };
        let tree = copy_scan_commits(&a, &[], &source(vec![]), &settings, &RunOptions::default()).unwrap();
        assert!(tree.children.iter().any(|c| c.name == "two.txt"));
        let picked = copy(&a, source(vec![tree.path.join("one.txt")]), &settings).unwrap();
        assert_eq!(picked.files, 1);
    }

    #[test]
    fn a_path_that_was_a_file_and_a_folder_is_one_row() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        let c1 = commit_file(&a, "both", Some("file\n"), "as a file");
        let c2 = commit_file(&a, "both", None, "gone");
        fs::create_dir_all(a.join("both")).unwrap();
        let c3 = commit_file(&a, "both/in.txt", Some("in\n"), "as a folder");
        let source =
            ClipCopySource::Commits { repo: a.clone(), tip: c3.clone(), selected: vec![c3, c2, c1], paths: vec![] };
        let tree = copy_scan_commits(&a, &[], &source, &Settings::default(), &RunOptions::default()).unwrap();
        let rows: Vec<_> = tree.children.iter().map(|c| (c.name.as_str(), c.dir, c.files, c.size)).collect();
        assert_eq!(rows, [("both", false, 2, 8.0)]);
        assert_eq!(tree.files, 2);
    }

    #[test]
    fn a_cancelled_copy_of_commits_stops() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        let tip = commit_file(&a, "x.txt", Some("x\n"), "x");
        let stop = ide_clip::gitrun::CancelToken::new();
        stop.cancel();
        let opts = RunOptions { cancel: Some(stop), ..RunOptions::default() };
        let settings = Settings::default();
        for source in [
            ClipCopySource::Commits { repo: a.clone(), tip: tip.clone(), selected: vec![tip.clone()], paths: vec![] },
            ClipCopySource::CommitFiles { repo: a.clone(), rev: tip.clone(), paths: vec![] },
            ClipCopySource::CommitList { repo: a.clone(), revs: vec![tip.clone()], paths: vec![] },
        ] {
            let scan = copy_scan_commits(&a, &[], &source, &settings, &opts).unwrap_err().message;
            let copy =
                copy_in_cancellable(&a, &[], source, &settings, ClipNonTextMode::Exclude, &opts).unwrap_err().message;
            assert!(scan.contains("cancel") && copy.contains("cancel"), "{scan} / {copy}");
        }
    }

    #[test]
    fn the_commit_picker_flags_sizes_and_leaves_filtered_files_out() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        fs::write(a.join("big.txt"), "x".repeat(3000)).unwrap();
        fs::write(a.join("bin.dat"), [0u8, 1, 2]).unwrap();
        fs::write(a.join("secret.env"), "k\n").unwrap();
        git(&a, &["add", "."]);
        git(&a, &["commit", "-q", "-m", "all"]);
        let source =
            ClipCopySource::CommitFiles { repo: a.clone(), rev: git(&a, &["rev-parse", "HEAD"]), paths: vec![] };
        let settings = ide_clip::settings::normalize(&serde_json::json!({
            "maxFileSizeKB": 1,
            "useFilters": true,
            "useExcludeFilters": true,
            "filterRules": [{ "type": "PATTERN", "action": "EXCLUDE", "value": "*.env", "enabled": true }],
        }));
        let mut out = Vec::new();
        picked_files(&copy_scan_commits(&a, &[], &source, &settings, &RunOptions::default()).unwrap(), "", &mut out);
        assert_eq!(
            out,
            [("big.txt".into(), 3000.0, Some("overLimit".into())), ("bin.dat".into(), 3.0, Some("nonText".into()))]
        );
    }

    #[test]
    fn a_root_range_copies_everything_from_the_root_commit_through_the_tip() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        let root = git(&a, &["rev-parse", "HEAD"]);
        assert!(git(&a, &["rev-list", "--parents", "-n1", &root]).split(' ').count() == 1);
        let tip = commit_file(&a, "two.txt", Some("2\n"), "two");
        let out =
            copy(&a, ClipCopySource::RootRange { repo: a.clone(), tip, paths: vec![] }, &Settings::default()).unwrap();
        assert!(out.text.contains("README.md"), "{}", out.text);
        assert!(out.text.contains("two.txt"), "{}", out.text);
        assert_eq!(out.files, 2);
    }

    #[test]
    fn a_commit_without_net_changes_is_a_typed_no_net_changes_error() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        git(&a, &["commit", "-q", "--allow-empty", "-m", "empty"]);
        let tip = git(&a, &["rev-parse", "HEAD"]);
        let e =
            copy(&a, ClipCopySource::CommitFiles { repo: a.clone(), rev: tip, paths: vec![] }, &Settings::default())
                .unwrap_err();
        assert_eq!(e.data, Some(ide_core::error::ErrorData::NoNetChanges));
        assert_eq!(e.message, "Selected commit introduces no net file changes. Clipboard unchanged.");
    }

    #[test]
    fn a_stale_preview_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        fs::write(a.join("x.txt"), "x\n").unwrap();
        let copied = copy(&a, ClipCopySource::Files { paths: vec![a.join("x.txt")] }, &Settings::default()).unwrap();
        let b = repo(&tmp.path().join("b"));
        let preview = paste_preview(&b, &copied.text, false, &[], &Settings::default()).unwrap();
        fs::write(b.join("x.txt"), "appeared meanwhile\n").unwrap();
        assert!(paste_apply(ClipPasteApply { id: preview.id, ..Default::default() }).is_err());
        assert_eq!(fs::read_to_string(b.join("x.txt")).unwrap(), "appeared meanwhile\n");
    }

    fn never() -> ide_core::CancellationToken {
        ide_core::CancellationToken::new()
    }

    #[test]
    fn commits_log_reads_as_git_show_with_merges_as_combined_diffs() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        let commit = |name: &str, text: &str, message: &str| {
            fs::write(a.join(name), text).unwrap();
            git(&a, &["add", "-A"]);
            git(&a, &["commit", "-q", "-m", message]);
            git(&a, &["rev-parse", "HEAD"])
        };
        git(&a, &["checkout", "-q", "-b", "topic"]);
        let topic = commit("中文 檔.txt", "t\n", "topic file");
        git(&a, &["checkout", "-q", "main"]);
        git(&a, &["merge", "-q", "--no-ff", "-m", "clean merge", "topic"]);
        let clean = git(&a, &["rev-parse", "HEAD"]);
        git(&a, &["checkout", "-q", "-b", "other"]);
        commit("o.txt", "o\n", "other file");
        git(&a, &["checkout", "-q", "main"]);
        git(&a, &["merge", "-q", "--no-ff", "--no-commit", "other"]);
        // Differs from both parents, like a conflict resolved by hand.
        let hand = commit("o.txt", "by hand\n", "merge with an edit");

        let text = copy_commits_log(&a, &[topic.clone(), clean.clone(), hand.clone()], &never()).unwrap();
        let block = |sha: &str| {
            let from = text.find(&format!("commit {sha}")).unwrap();
            let rest = &text[from + 7..];
            &text[from..from + 7 + rest.find("\ncommit ").unwrap_or(rest.len())]
        };
        assert!(text.starts_with(&format!("commit {topic}")), "{text}");
        assert!(block(&topic).contains("+++ b/中文 檔.txt"), "{text}");
        let parents = |sha: &str| block(sha).lines().nth(1).unwrap().split_whitespace().count() - 1;
        assert!(block(&topic).lines().nth(1).unwrap().starts_with("Parents: "), "{text}");
        assert_eq!((parents(&topic), parents(&clean), parents(&hand)), (1, 2, 2), "{text}");
        assert!(!block(&clean).contains("diff --"), "{text}");
        assert!(block(&hand).contains("(HEAD -> main)"), "{text}");
        assert!(block(&hand).contains("diff --cc o.txt"), "{text}");
        assert!(block(&hand).contains("++by hand"), "{text}");
        assert!(!ide_clip::branch_series::is_series(&text));

        for bad in ["HEAD", "--all", ""] {
            assert!(copy_commits_log(&a, &[bad.to_string()], &never()).is_err(), "{bad}");
        }
        assert!(copy_commits_log(&a, &[], &never()).is_err());
    }

    #[test]
    fn range_log_has_every_message_then_one_diff_from_the_merge_base() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        git(&a, &["checkout", "-q", "-b", "release"]);
        commit_file(&a, "檔 案.txt", Some("draft\n"), "first");
        git(&a, &["commit", "-q", "--allow-empty", "-m", "second", "-m", "why it changed"]);
        let tip = commit_file(&a, "檔 案.txt", Some("final\n"), "third");
        git(&a, &["checkout", "-q", "main"]);
        // Only on the base: neither its message nor its file belongs to the pull request.
        commit_file(&a, "base-only.txt", Some("b\n"), "base moved");

        let text = copy_range_log(&a, "refs/heads/main", &tip, &never()).unwrap();
        let at = |s: &str| text.find(s).unwrap_or_else(|| panic!("{s} missing in {text}"));
        assert!(at("    first\n") < at("    second\n") && at("    why it changed") < at("    third\n"), "{text}");
        assert!(at("    third\n") < at("diff --git a/檔 案.txt"), "{text}");
        assert!(text.contains("\n\ncommit "), "{text}");
        assert_eq!(text.matches("diff --git").count(), 1, "{text}");
        assert!(text.contains("+final") && !text.contains("draft"), "{text}");
        assert!(!text.contains("base moved") && !text.contains("base-only"), "{text}");
        assert!(copy_range_log(&a, "--all", &tip, &never()).is_err());
    }

    #[test]
    fn ranges_copy_several_repositories_as_one_payload() {
        let tmp = tempfile::tempdir().unwrap();
        let project = repo(&tmp.path().join("project"));
        let range = |name: &str, change: bool| {
            let r = repo(&project.join(name));
            let base = git(&r, &["rev-parse", "HEAD"]);
            let tip = if change { commit_file(&r, "same.txt", Some(name), "release") } else { base.clone() };
            ClipRange { repo: r, base, tip }
        };
        let ranges = vec![range("api", true), range("web", true), range("idle", false)];
        let out = copy(&project, ClipCopySource::Ranges { ranges: ranges.clone() }, &Settings::default()).unwrap();
        assert_eq!(out.files, 2, "{}", out.text);
        assert!(out.text.contains("// file: [NEW] api/same.txt"), "{}", out.text);
        assert!(out.text.contains("// file: [NEW] web/same.txt"), "{}", out.text);
        // Pasted into another checkout of the project, each file lands in its own repository.
        let other = tmp.path().join("other");
        fs::create_dir_all(other.join("api")).unwrap();
        fs::create_dir_all(other.join("web")).unwrap();
        let preview = paste_preview(&other, &out.text, false, &[], &Settings::default()).unwrap();
        paste_apply(ClipPasteApply { id: preview.id, ..Default::default() }).unwrap();
        assert_eq!(fs::read_to_string(other.join("api/same.txt")).unwrap().trim(), "api");
        assert_eq!(fs::read_to_string(other.join("web/same.txt")).unwrap().trim(), "web");

        let idle = ClipCopySource::Ranges { ranges: vec![ranges[2].clone()] };
        let e = copy(&project, idle, &Settings::default()).unwrap_err();
        assert_eq!(e.data, Some(ide_core::error::ErrorData::NoNetChanges));
    }

    #[test]
    fn a_branch_series_restores_as_a_new_branch() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("a"));
        git(&a, &["checkout", "-q", "-b", "topic"]);
        fs::write(a.join("one.txt"), "1\n").unwrap();
        git(&a, &["add", "-A"]);
        git(&a, &["commit", "-q", "-m", "one"]);
        fs::write(a.join("two.txt"), "2\n").unwrap();
        git(&a, &["add", "-A"]);
        git(&a, &["commit", "-q", "-m", "two"]);
        let series = copy_branch_series(&a, "topic", None, false).unwrap();
        assert_eq!(series.commits, 2);
        assert!(ide_clip::branch_series::is_series(&series.text));
        assert!(series.text.contains("base-commit: "));

        // The other side has the base commit (a clone of main).
        let b = tmp.path().join("b");
        git(tmp.path(), &["clone", "-q", "-b", "main", a.to_str().unwrap(), b.to_str().unwrap()]);
        git(&b, &["config", "user.name", "Tester"]);
        git(&b, &["config", "user.email", "t@example.com"]);
        let r = paste_branch_series(&b, &series.text, "restored", false).unwrap();
        assert_eq!(r.commits, 2);
        assert_eq!(git(&b, &["log", "-2", "--format=%s", "restored"]), "two\none");

        // Entire history into an unrelated repository: an orphan branch.
        let full = copy_branch_series(&a, "topic", None, true).unwrap();
        assert_eq!(full.base, None);
        let c = repo(&tmp.path().join("c"));
        let r = paste_branch_series(&c, &full.text, "imported", false).unwrap();
        assert_eq!(r.commits, 3);
        assert_eq!(git(&c, &["log", "--format=%s", "imported"]), "two\none\ninit");

        // A series that does not apply is aborted and the branch removed.
        git(&c, &["checkout", "-q", "main"]);
        fs::write(c.join("one.txt"), "conflict\n").unwrap();
        git(&c, &["add", "-A"]);
        git(&c, &["commit", "-q", "-m", "conflict"]);
        assert!(paste_branch_series(&c, &series.text, "clash", true).is_err());
        assert_eq!(git(&c, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
        assert!(git(&c, &["branch", "--list", "clash"]).is_empty());
    }

    /// A group refused whole (here: a non-portable name outside the project) leaves no part, so the groups after
    /// it must not be looked up by the group's index.
    #[cfg(unix)]
    #[test]
    fn a_group_refused_whole_does_not_break_the_groups_after_it() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo(&tmp.path().join("proj"));
        fs::write(a.join("ok.txt"), "ok\n").unwrap();
        let outside = dunce::canonicalize(tmp.path()).unwrap().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("bad\".txt"), "bad\n").unwrap();
        for paths in
            [vec![outside.join("bad\".txt"), a.join("ok.txt")], vec![a.join("ok.txt"), outside.join("bad\".txt")]]
        {
            let copied =
                copy_in_with(&a, &[], ClipCopySource::Files { paths }, &Settings::default(), ClipNonTextMode::Exclude)
                    .unwrap();
            assert_eq!(copied.files, 1, "{}", copied.text);
            assert!(copied.text.contains("// file: ok.txt"), "{}", copied.text);
        }
    }
}
