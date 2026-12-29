//! fork (ClipCode Paste and Restore): the versions around an overwrite, kept out of the upstream
//! `history.rs`.
use super::*;

impl LocalHistory {
    /// A version of `path` around its overwrite, unless it is the latest one recorded. `bytes` is
    /// what the file holds for it; `None`: an unsaved buffer. Not limited to the size of an automatic
    /// snapshot: this may be the only copy left. A file's version is written without fsync, like a
    /// watcher batch, as a paste can overwrite hundreds of files.
    pub fn record_overwritten(&self, path: &Path, content: &str, label: &str, bytes: Option<&[u8]>) -> IdeResult<()> {
        // A paste can reach the settings file through a linked folder.
        let settings = never_recorded(path) || ide_core::canonicalize(path).is_ok_and(|real| never_recorded(&real));
        if settings || self.is_internal_path(path) {
            return Ok(());
        }
        let content = document_text(content);
        // Bytes equal to the text are stored once.
        let size = content.len() + bytes.filter(|bytes| *bytes != content.as_bytes()).map_or(0, <[u8]>::len);
        let unknown_bytes = {
            let state = self.state.lock();
            if state.retention.is_some_and(|retention| size as u64 > retention.max_bytes) {
                return Err(IdeError::invalid("larger than Local History may grow"));
            }
            // The same text recorded without its bytes would not bring a deleted file back as it was.
            bytes.is_some() && state.last.get(path).is_some_and(|last| last.1.is_none())
        };
        self.store(path, &content, label, unknown_bytes, bytes, bytes.is_none()).map(|_| ())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn the_settings_file_reached_through_a_link_is_not_recorded() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("project");
        fs::create_dir_all(root.join(".openidea")).unwrap();
        fs::write(root.join(".openidea/settings.toml"), "secret\n").unwrap();
        std::os::unix::fs::symlink(root.join(".openidea"), root.join("link")).unwrap();
        let history = LocalHistory::open(&tmp.path().join("history"), &root).unwrap();
        let settings = root.join("link/settings.toml");
        for bytes in [Some(&b"secret\n"[..]), None] {
            history.record_overwritten(&settings, "secret\n", "Before", bytes).unwrap();
        }
        assert!(history.list(&settings).unwrap().is_empty());
    }
}
