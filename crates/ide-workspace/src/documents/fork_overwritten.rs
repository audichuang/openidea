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

    /// Reloads the open document of `path` from disk after the user had it overwritten with `bytes`
    /// (Paste and Restore), discarding unsaved changes: `keep` is given those first, and `false`
    /// leaves them in the editor.
    ///
    /// fork: Paste and Restore writes text as UTF-8. A file whose encoding (the document's, or the
    /// one File Encodings keeps for it, open or not) shows those bytes as other text is read as
    /// UTF-8; `true` asks the caller to keep UTF-8 as its encoding.
    pub fn reload_overwritten(&self, path: &Path, bytes: &[u8], keep: &dyn Fn(&str) -> bool) -> bool {
        let kept_misreads = self.kept_encoding_misreads(path, bytes);
        let Some(id) = self.by_path(path) else { return kept_misreads };
        let result = self.with_doc(id, |st| {
            if !shows_file(st) {
                return Ok(false);
            }
            // An encoding nobody chose is detected again, which already reads UTF-8.
            let misreads = kept_misreads || (st.encoding_chosen && misreads_utf8(bytes, &st.encoding));
            if st.dirty && !keep(&st.doc.text()) {
                return Ok(false);
            }
            if self.reload_locked(id, st, misreads.then(|| "utf-8".to_owned()))? {
                st.encoding_unsaved = false;
                self.set_dirty(id, st, false);
                Ok(misreads)
            } else {
                tracing::warn!("reload {}: not a text file now", st.path.display());
                Ok(false)
            }
        });
        result.unwrap_or_else(|e| {
            tracing::warn!("reload {}: {e}", path.display());
            false
        })
    }

    /// What the open document of `path` shows once [`Self::reload_overwritten`] has read `bytes`; `None`
    /// where it does not take them: binary content leaves it as it was.
    pub fn overwritten_text(&self, path: &Path, bytes: &[u8]) -> Option<String> {
        let id = self.by_path(path).filter(|_| !ide_vfs::looks_binary(bytes))?;
        let kept_misreads = self.kept_encoding_misreads(path, bytes);
        let (chosen, native_to_ascii) = self
            .with_doc(id, |st| {
                let misreads = kept_misreads || (st.encoding_chosen && misreads_utf8(bytes, &st.encoding));
                let chosen =
                    if misreads { Some("utf-8".to_owned()) } else { st.encoding_chosen.then(|| st.encoding.clone()) };
                Ok(shows_file(st).then_some((chosen, st.native_to_ascii)))
            })
            .ok()??;
        let encoding = chosen
            .and_then(|label| encoding_rs::Encoding::for_label(label.trim().as_bytes()))
            .unwrap_or_else(|| self.detect_encoding(path, bytes));
        let text = encoding.decode_with_bom_removal(bytes).0;
        let text = ide_text::normalize_line_endings(&text);
        Some(if native_to_ascii { ide_vfs::decode_properties_escapes(&text) } else { text.into_owned() })
    }

    /// The text of the open document of `path` and whether it is unsaved.
    pub fn open_text(&self, path: &Path) -> Option<(String, bool)> {
        self.with_doc(self.by_path(path)?, |st| Ok(shows_file(st).then(|| (st.doc.text(), st.dirty)))).ok()?
    }

    fn kept_encoding_misreads(&self, path: &Path, bytes: &[u8]) -> bool {
        let defaults = self.file_defaults();
        let configured = defaults.configured_encoding_for(&absolute(path));
        configured.source == EncodingSource::File && misreads_utf8(bytes, configured.label)
    }
}

fn shows_file(st: &DocState) -> bool {
    st.uri.is_none() && !st.binary && !ide_vfs::is_archive_path(&st.path)
}
