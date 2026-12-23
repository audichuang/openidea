//! What a copy of commits would carry, measured for the picker shown before it.

use crate::blob::{BlobRead, BlobReader};
use crate::gitrun::RunOptions;
use crate::gitsrc::{Git, GitError};
use crate::stats::estimate_tokens;

/// A file and the contents a copy reads for it: one per commit that carries it, each as the
/// objects (`<oid>` or `<rev>:<path>`) to try in order.
pub struct CopiedFile {
    pub path: String,
    pub contents: Vec<Vec<String>>,
    /// The contents are what a deletion removed: only text is carried, never non-text bytes.
    pub deleted: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MeasuredFile {
    pub path: String,
    /// Raw bytes of all its contents.
    pub size: u64,
    /// Estimated tokens of its text contents within the limit.
    pub tokens: usize,
    pub over_limit: bool,
    pub non_text: bool,
}

/// Measures `files`; a text over `max_text` bytes is `over_limit`. A missing object counts nothing.
pub fn measure(
    git: &Git,
    files: Vec<CopiedFile>,
    max_text: u64,
    opts: &RunOptions,
) -> Result<Vec<MeasuredFile>, GitError> {
    let mut blobs = BlobReader::new(opts);
    let mut measured = Vec::with_capacity(files.len());
    for file in files {
        let mut out = MeasuredFile { path: file.path, ..Default::default() };
        for candidates in &file.contents {
            for object in candidates {
                match blobs.read_keeping_non_text(git, object, max_text)? {
                    BlobRead::Missing => continue,
                    BlobRead::NonText { .. } | BlobRead::NotText(_) | BlobRead::TooLarge { not_text: Some(_), .. }
                        if file.deleted =>
                    {
                        continue;
                    }
                    BlobRead::Text(text) => {
                        out.size += text.len() as u64;
                        out.tokens += estimate_tokens(&text);
                    }
                    BlobRead::NonText { bytes, .. } => {
                        out.size += bytes.len() as u64;
                        out.non_text = true;
                    }
                    BlobRead::TooLarge { size, not_text } => {
                        out.size += size;
                        out.non_text |= not_text.is_some();
                        out.over_limit |= not_text.is_none();
                    }
                    BlobRead::NotText(_) | BlobRead::NotABlob { .. } => out.non_text = true,
                }
                break;
            }
        }
        measured.push(out);
    }
    blobs.close()?;
    Ok(measured)
}
