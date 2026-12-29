//! fork (ClipCode Paste and Restore): the user replaced or deleted a whole file, unsaved buffer
//! included. Kept out of the upstream `review.rs`.
use super::*;

/// What the queue is told, in the order it happened. A replacement in the same line as the edits
/// needs no lock of the queue, and what an agent writes right after it is compared with it.
pub(super) enum Report {
    Edit(Edit),
    Replaced(Replaced),
}

impl Report {
    /// The file a report changes and what it held before, for a read of the disk that may already
    /// show the change. `None` for a replacement: what is there is not to be compared yet.
    pub(super) fn unheard(&self) -> Option<(PathBuf, Option<String>)> {
        match self {
            Self::Edit(e) if matches!(e.origin, Origin::Save | Origin::Closed) => None,
            Self::Edit(e) => Some((e.path.clone(), Some(e.before.clone()))),
            Self::Replaced(replaced) => Some((replaced.path.clone(), None)),
        }
    }
}

pub(super) struct Replaced {
    path: PathBuf,
    now: Now,
}

enum Now {
    Deleted,
    /// `None`: the file is not text, or too large to follow.
    Holds(Option<(String, Vouched)>),
}

/// How a file the user replaced stands since.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Since {
    Holds,
    Deleted,
    Changed,
}

impl State {
    /// Whatever was known of the file is about content that is gone: it leaves the queue, and an
    /// agent's later change starts from the replacement. Where that is no text, the change is
    /// listed but Undo refuses it: nothing known here is what the file held.
    pub(super) fn replaced(&mut self, replaced: Replaced, checkout: &Path) {
        let Replaced { path, now } = replaced;
        // A deleted file has no real path, but its folder does. Something else can be there by now.
        let real = match now {
            Now::Deleted => path
                .parent()
                .zip(path.file_name())
                .and_then(|(folder, name)| Some(ide_core::canonicalize(folder).ok()?.join(name))),
            Now::Holds(_) => ide_core::canonicalize(&path).ok(),
        };
        let path = real.unwrap_or(path);
        if !path.starts_with(checkout) {
            return;
        }
        self.pending.retain(|p| p.edit.path != path);
        self.unsaved.remove(&path);
        self.unwritten.remove(&path);
        // The text before the agent is known again.
        self.left_out.remove(&path);
        self.left.remove(&path);
        self.vouched.remove(&path);
        self.removed.forget(&path);
        let listed = self.files.remove(&path).is_some();
        if self.deleted.remove(&path) || listed {
            self.revision = self.revision.wrapping_add(1);
        }
        let since = if matches!(now, Now::Deleted) { Since::Deleted } else { Since::Holds };
        for turn in self.turns.values_mut() {
            let rel = turn.rel(&path);
            let start = Arc::make_mut(&mut turn.start);
            match &now {
                Now::Deleted => {
                    turn.seen.remove(&path);
                    if let Some(rel) = rel {
                        start.unknown.remove(&rel);
                        start.before.insert(rel, None);
                    }
                }
                Now::Holds(text) => {
                    // What the turn found there says nothing of the bytes that are there now.
                    start.unknown.extend(rel);
                    let text = text.as_ref().map_or("\u{fffd}", |(text, _)| text);
                    turn.seen.insert(path.clone(), text.to_owned());
                }
            }
        }
        if let Now::Holds(Some((_, vouched))) = now {
            self.vouched.insert(path.clone(), vouched);
        }
        self.replaced.insert(path, since);
    }

    /// The first edit since the file was replaced changes the replacement: a document that had not
    /// shown it yet reports what it held before. A turn begun since found the replacement itself.
    pub(super) fn start_from_replaced(&mut self, edit: &mut Edit) {
        let Some(since) = self.replaced.get_mut(&edit.path) else { return };
        match std::mem::replace(since, Since::Changed) {
            Since::Holds => {
                if let Some(text) = self.turns.values().find_map(|turn| turn.seen.get(&edit.path)) {
                    edit.before.clone_from(text);
                }
            }
            Since::Deleted => edit.absent = true,
            Since::Changed => {}
        }
    }

    /// Whether the file on disk is still the replacement, which its document can show as other text
    /// (`.properties` escapes).
    pub(super) fn still_replaced(&self, path: &Path, text: &str) -> bool {
        self.replaced.get(path) == Some(&Since::Holds)
            && self.vouched.get(path).is_some_and(|v| v.text == text_hash(text))
    }

    /// Whether the user deleted the file: what an agent makes there is new, not another file moved.
    pub(super) fn user_deleted(&self, path: &Path) -> bool {
        self.replaced.get(path) == Some(&Since::Deleted)
    }
}

impl AgentManager {
    /// The user had `path` replaced with `bytes` (`None`: deleted); `text` is what its document
    /// shows for them, when one is open.
    pub fn review_replaced(&self, path: &Path, bytes: Option<&[u8]>, text: Option<String>) {
        // As a save: rolling back a command that runs meanwhile must not take the replacement back.
        let real = if bytes.is_some() { ide_core::canonicalize(path).ok() } else { None };
        self.record_ide_writes(&[real.unwrap_or_else(|| known_as(path))]);
        if !self.watches_review(path) {
            return;
        }
        let now = bytes.map_or(Now::Deleted, |bytes| {
            let fits = bytes.len() as u64 <= worktree::SAVED_MAX;
            // As `read` reads the file.
            let read = fits.then(|| ide_vfs::decode_text(bytes, None)).flatten().map(|text| text.replace("\r\n", "\n"));
            Now::Holds(read.map(|read| {
                let vouched = match format::decode(bytes) {
                    // Two byte sequences can read as one character: Undo needs the ones there were.
                    Some((text, format)) => {
                        let exact = format.encode(&text).is_some_and(|written| written == bytes);
                        Vouched { text: text_hash(&text), format: exact.then_some(format) }
                    }
                    // Some bytes are not text: Undo must not write them back from it.
                    None => Vouched { text: text_hash(&read), format: None },
                };
                (text.unwrap_or(read), vouched)
            }))
        });
        let mut edits = self.shared.review.edits.lock();
        let wake = edits.is_empty();
        edits.push(Report::Replaced(Replaced { path: path.to_owned(), now }));
        drop(edits);
        if wake {
            let shared = self.shared.clone();
            self.shared.runtime.spawn_blocking(move || shared.flush_review());
        }
    }
}
