use std::path::{Path, PathBuf};

use crate::gitrun::RunOptions;
use crate::gitsrc::{self, ChangedPathEntry, Git, GitSource};
use crate::transfer::{CanonicalRootId, ExportItem, SourceKind, TransferError};

/// Changes discovered in a Git repository for transfer planning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedItems {
    pub items: Vec<ExportItem>,
    /// Entries dropped because their path name is not UTF-8 (cannot go in a header).
    pub skipped_non_utf8: usize,
    /// Their lossy spellings, relative to the repository root.
    pub non_utf8_paths: Vec<String>,
    /// Listed paths whose new side is a submodule commit (gitlink).
    pub gitlinks: Vec<String>,
    /// Changes outside `root` when `root` is a subdirectory of the repository.
    pub out_of_scope: Vec<String>,
    /// Source paths of renames, relative to `root`: those paths no longer exist on the new side.
    pub renamed_from: Vec<String>,
}

fn strip_offset(path: &str, offset: &Path) -> Option<String> {
    if offset.as_os_str().is_empty() {
        return Some(path.to_string());
    }
    let offset_components: Vec<&str> = offset
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    if offset_components.is_empty() {
        return Some(path.to_string());
    }
    let path_parts: Vec<&str> = path.split('/').collect();
    if path_parts.len() > offset_components.len() && path_parts[..offset_components.len()] == offset_components[..] {
        Some(path_parts[offset_components.len()..].join("/"))
    } else {
        None
    }
}

/// Where `root` sits below the repository top level.
fn root_offset(root: &CanonicalRootId, git: &Git) -> Result<PathBuf, TransferError> {
    let unknown = || TransferError::UnknownRoot(root.path().to_path_buf());
    let git_root = dunce::canonicalize(git.root()).map_err(|_| unknown())?;
    let root_path = dunce::canonicalize(root.path()).map_err(|_| unknown())?;
    root_path.strip_prefix(&git_root).map(Path::to_path_buf).map_err(|_| unknown())
}

/// [`changed_items`] of each commit in `revs`, in order, read in one batch.
pub fn changed_items_of_commits(
    root: &CanonicalRootId,
    git: &Git,
    revs: &[String],
    opts: &RunOptions,
) -> Result<Vec<ChangedItems>, TransferError> {
    let offset = root_offset(root, git)?;
    if let Some(listed) = gitsrc::list_commits_changes(git, revs, opts)? {
        return Ok(listed
            .into_iter()
            .map(|(rev, changes, non_utf8)| to_items(root, &offset, SourceKind::Commit { rev }, changes, non_utf8))
            .collect());
    }
    revs.iter().map(|rev| changed_items(root, git, &GitSource::Commit(rev.clone()), opts)).collect()
}

/// Lists changed files in `gitsrc` order, converting them to transfer [`ExportItem`]s.
pub fn changed_items(
    root: &CanonicalRootId,
    git: &Git,
    source: &GitSource,
    opts: &RunOptions,
) -> Result<ChangedItems, TransferError> {
    let offset = root_offset(root, git)?;
    let (changes, non_utf8_paths) = gitsrc::list_changes_named_with(git, source, opts)?;
    let kind = match source {
        GitSource::Working => SourceKind::Working,
        GitSource::Staged => SourceKind::Staged,
        GitSource::Commit(rev) => {
            let sha = git.resolve_commit_with(rev, opts)?;
            SourceKind::Commit { rev: sha }
        }
        GitSource::Range(a, b) => {
            let base = git.resolve_range_base_with(a, opts)?;
            let tip = git.resolve_commit_with(b, opts)?;
            SourceKind::Range { base, tip }
        }
    };
    Ok(to_items(root, &offset, kind, changes, non_utf8_paths))
}

fn to_items(
    root: &CanonicalRootId,
    offset: &Path,
    kind: SourceKind,
    changes: Vec<ChangedPathEntry>,
    non_utf8_paths: Vec<String>,
) -> ChangedItems {
    let skipped_non_utf8 = non_utf8_paths.len();
    let mut items = Vec::new();
    let mut gitlinks = Vec::new();
    let mut out_of_scope = Vec::new();
    let mut renamed_from = Vec::new();

    for change in changes {
        renamed_from.extend(change.renamed_from.iter().filter_map(|p| strip_offset(p, offset)));
        if let Some(rel_path) = strip_offset(&change.path, offset) {
            if change.gitlink {
                gitlinks.push(rel_path.clone());
            }
            items.push(ExportItem {
                root: root.clone(),
                relative_path: rel_path,
                source: kind.clone(),
                change_type: Some(change.change_type),
                gitlink: change.gitlink,
            });
        } else {
            out_of_scope.push(change.path);
        }
    }

    ChangedItems { items, skipped_non_utf8, non_utf8_paths, gitlinks, out_of_scope, renamed_from }
}
