//! fork (#1157): releasing an unloaded window's documents, kept out of the upstream `documents.rs`.
use super::*;

impl Documents {
    /// fork: closes `doc` unless it has unsaved changes, in one step so an edit cannot land between
    /// the check and the close; `false` when it stays open.
    pub fn close_if_clean(&self, doc: DocId) -> bool {
        let _operation = self.operations.lock();
        if self.is_dirty(doc).unwrap_or(true) {
            return false;
        }
        self.close(doc);
        true
    }
}
