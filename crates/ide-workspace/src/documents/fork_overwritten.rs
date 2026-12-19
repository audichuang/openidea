//! fork (ClipCode Paste and Restore): reloading the files a restore overwrote, kept out of the
//! upstream `documents.rs`.
use super::*;

/// fork: whether `bytes` are UTF-8 text that `encoding` decodes to other text.
fn misreads_utf8(bytes: &[u8], encoding: &str) -> bool {
    let Some(enc) = encoding_rs::Encoding::for_label(encoding.trim().as_bytes()) else { return false };
    std::str::from_utf8(bytes).is_ok_and(|text| enc.decode_without_bom_handling(bytes).0 != text)
}

impl Documents {
    /// fork (ClipCode): re-reads the document from disk and replaces its text (minimal diff).
    /// `codec` re-reads in that encoding (the UTF-8 Paste and Restore wrote) instead of the
    /// document's own. `false`: the file is no longer text, and the buffer was left as it was.
    fn reload_locked(&self, id: DocId, st: &mut DocState, codec: Option<String>) -> IdeResult<bool> {
        let defaults = self.file_defaults();
        let native_to_ascii = if codec.is_some() { st.native_to_ascii } else { defaults.native_to_ascii_for(&st.path) };
        let loaded = if let Some(codec) = codec {
            Self::load_as(&st.path, &codec, native_to_ascii)?
        } else if st.encoding_chosen {
            Self::load_as(&st.path, &st.encoding, native_to_ascii)?
        } else {
            Self::load_with_defaults(&st.path, &defaults, st.editorconfig.as_ref())?.0
        };
        if loaded.binary || turned_binary(st, &loaded)? {
            return Ok(false);
        }
        let before = Self::encoding_state(st);
        st.native_to_ascii = native_to_ascii;
        st.encoding.clone_from(&loaded.encoding);
        st.has_bom = loaded.has_bom;
        self.take_disk_text(id, st, &loaded, before)?;
        Ok(true)
    }

    /// Reloads the open documents among `paths` from disk, discarding unsaved
    /// changes. For files the user explicitly had overwritten (e.g. Paste and
    /// Restore), where the editor must end up showing exactly the disk content.
    ///
    /// fork: Paste and Restore writes text as UTF-8. A file whose encoding (the document's, or the
    /// one File Encodings keeps for it, open or not) shows those bytes as other text is read as
    /// UTF-8; those files are returned, for the caller to keep UTF-8 as their encoding.
    pub fn reload_overwritten(&self, paths: &[PathBuf]) -> Vec<PathBuf> {
        let defaults = self.file_defaults();
        let mut utf8 = Vec::new();
        for path in paths {
            let bytes = std::fs::read(path).unwrap_or_default();
            let configured = defaults.configured_encoding_for(&absolute(path));
            let kept_misreads = configured.source == EncodingSource::File && misreads_utf8(&bytes, configured.label);
            let Some(id) = self.by_path(path) else {
                if kept_misreads {
                    utf8.push(path.clone());
                }
                continue;
            };
            let result = self.with_doc(id, |st| {
                if st.uri.is_some() || st.binary || ide_vfs::is_archive_path(&st.path) {
                    return Ok(false);
                }
                // An encoding nobody chose is detected again, which already reads UTF-8.
                let misreads = kept_misreads || (st.encoding_chosen && misreads_utf8(&bytes, &st.encoding));
                let codec = misreads.then(|| "utf-8".to_owned());
                let switched = codec.is_some();
                if self.reload_locked(id, st, codec)? {
                    st.encoding_unsaved = false;
                    self.set_dirty(id, st, false);
                    Ok(switched)
                } else {
                    tracing::warn!("reload {}: not a text file now", st.path.display());
                    Ok(false)
                }
            });
            match result {
                Ok(true) => utf8.push(path.clone()),
                Ok(false) => {}
                Err(e) => tracing::warn!("reload {}: {e}", path.display()),
            }
        }
        utf8
    }
}
