use crate::editorconfig::{EditorConfig, EditorConfigProps};
use crate::file_defaults::{EncodingSource, FileDefaults};
use ide_core::error::ErrorKind;
use ide_core::{ChangeSet, DocId, IdeError, IdeEvent, IdeResult, LanguageId, SharedSink, TextEdit};
use ide_text::{AppliedChange, ByteEdit, Document, LineEnding};
use parking_lot::{Mutex, ReentrantMutex, RwLock};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::cell::OnceCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What the UI needs to show an opened document.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DocumentInfo {
    pub id: DocId,
    pub path: ide_core::IpcPath,
    pub text: String,
    pub version: u32,
    pub language: LanguageId,
    pub encoding: String,
    pub has_bom: bool,
    pub line_ending: LineEnding,
    pub read_only: bool,
    pub dirty: bool,
    /// Whether "Reload with Encoding" can re-decode this document's source
    /// bytes: true for files and virtual documents the backend can re-read
    /// (archive entries, JDT sources with an editable attachment encoding,
    /// Git revisions); false for server-generated content (decompiled code).
    pub can_reload_encoding: bool,
    /// Marks files above the editor's code insight size limit for reduced editor
    /// features such as disabling language servers and folding.
    #[specta(optional)]
    pub large: bool,
    /// File exceeds the hard editing limit independently of the code insight preference.
    #[serde(default)]
    #[specta(optional)]
    pub too_large: bool,
    /// Effective `.editorconfig` properties, when any section applies.
    #[specta(optional)]
    pub editorconfig: Option<EditorConfigProps>,
    /// Set for read-only virtual documents (library classes a language server
    /// provides, e.g. `jdt://…`); `path` then holds the same URI.
    #[specta(optional)]
    pub uri: Option<String>,
    /// CodeMirror mode replacing the language's own one (an Angular project's
    /// HTML templates).
    #[specta(optional)]
    pub ui_mode: Option<String>,
}

/// The language and CodeMirror mode a file is shown with, like `DocumentInfo`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DocumentLanguage {
    pub language: LanguageId,
    /// CodeMirror mode replacing the language's own one (`DocumentInfo::ui_mode`).
    #[specta(optional)]
    pub ui_mode: Option<String>,
}

/// Encoding and BOM currently applied to an open document.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DocumentEncoding {
    pub encoding: String,
    pub has_bom: bool,
}

/// Current text and identity of a document, for analyses (outline, folding).
#[derive(Clone, Debug)]
pub struct TextSnapshot {
    pub version: u32,
    pub language: LanguageId,
    pub large: bool,
    pub text: String,
}

/// Language of a file from its path and first line (hashbangs).
pub type DetectLanguage = dyn Fn(&Path, Option<&str>) -> LanguageId + Send + Sync;

/// CodeMirror mode of a file replacing its language's own one; `None` keeps it.
pub type DetectUiMode = dyn Fn(&Path, &LanguageId) -> Option<String> + Send + Sync;

struct DocumentPatch<'a> {
    base_version: u32,
    changes: ChangeSet,
    applied: &'a [AppliedChange],
    edits: &'a [ByteEdit],
    workspace_edit: bool,
}

/// Registry of open documents keyed by path, with ref-counting so split
/// editors on the same file share one buffer.
///
/// Every document has its own lock; operations on one document are serialized
/// and observers see them in version order.
pub struct Documents {
    /// Workspace transactions hold this across preflight/commit/rollback; ordinary
    /// operations re-enter it while accessing the individual document locks.
    operations: ReentrantMutex<()>,
    workspace_edits: Arc<Mutex<workspace_edit::History>>,
    workspace_edit_active: std::sync::atomic::AtomicBool,
    registry: Mutex<Registry>,
    observers: RwLock<Vec<Arc<dyn DocumentObserver>>>,
    sink: SharedSink,
    detect_language: Box<DetectLanguage>,
    detect_ui_mode: Box<DetectUiMode>,
    editorconfig: EditorConfig,
    /// Shared so readers get a cheap snapshot; writers copy it only when a reader still holds it.
    defaults: RwLock<Arc<FileDefaults>>,
}

/// Hook so other subsystems (LSP sync, local history) observe document life-cycle
/// without `ide-workspace` depending on them.
///
/// Callbacks run synchronously while the document is locked (which keeps them
/// in version order); they must be quick and must not call back into
/// [`Documents`] for the same document. Binary and too-large documents are
/// not reported to observers.
pub trait DocumentObserver: Send + Sync {
    fn opened(&self, _info: &DocumentInfo) {}
    fn changed(
        &self,
        _doc: DocId,
        _path: &Path,
        _version: u32,
        _changes: &[AppliedChange],
        _full_text: &dyn Fn() -> String,
    ) {
    }
    /// The same changes as the preceding [`DocumentObserver::changed`] call, in
    /// byte coordinates of the `\n`-normalized text (incremental re-parsing).
    fn edited(&self, _doc: DocId, _version: u32, _edits: &[ByteEdit]) {}
    /// `bytes`: the file as the save left it.
    fn saved(&self, _doc: DocId, _path: &Path, _text: &str, _bytes: &[u8]) {}
    fn closed(&self, _doc: DocId, _path: &Path) {}
}

mod workspace_edit;

type Slot = Arc<Mutex<DocState>>;

#[derive(Default)]
struct Registry {
    docs: HashMap<DocId, RegEntry>,
    /// Both the path as given and its canonical form map to the document.
    by_key: HashMap<PathBuf, DocId>,
}

struct RegEntry {
    slot: Slot,
    refs: u32,
    keys: Vec<PathBuf>,
    /// Disk path eligible for external sync (`None` for virtual, untitled, binary or archive buffers).
    syncable_path: Option<PathBuf>,
}

#[derive(Clone)]
struct DocState {
    path: PathBuf,
    doc: Document,
    language: LanguageId,
    ui_mode: Option<String>,
    encoding: String,
    has_bom: bool,
    native_to_ascii: bool,
    properties_source_has_nul: Option<bool>,
    /// Whether the decoder substituted an invalid UTF-16 sequence in the current disk baseline.
    disk_lossy_utf16: bool,
    read_only: bool,
    /// Analysis observers register when the document opens, so this stays fixed until close.
    large: bool,
    too_large: bool,
    editorconfig: Option<EditorConfigProps>,
    /// Observers were told about this document (not binary / too large).
    observed: bool,
    binary: bool,
    dirty: bool,
    can_reload_encoding: bool,
    /// The user picked `encoding`; reloads keep it instead of detecting again.
    encoding_chosen: bool,
    /// The user converted the text to `encoding`; it is theirs to keep once a save writes it.
    encoding_unsaved: bool,
    /// Disk state we last loaded or wrote; changes matching it are our own.
    disk_mtime: f64,
    disk_len: u64,
    /// Hash of the bytes the file held then; `None` when it could not be read.
    disk_hash: Option<blake3::Hash>,
    /// External disk state already reported as conflicting with unsaved changes; autosave leaves
    /// the file alone until the user saves explicitly or the buffer is reloaded.
    conflict: Option<DiskStamp>,
    /// External changes seen while the buffer had unsaved changes (each new `conflict`, or bytes
    /// loaded as the baseline before one was recorded), so an undo of a refactoring can tell a write by
    /// another program from the IDE's own saves.
    external_writes: u64,
    /// Text as of that disk state: an edit that returns to it (undo) leaves the document clean.
    /// `None` above the fixed snapshot budget, for virtual documents, and once a pending encoding,
    /// line-ending or BOM change makes the buffer differ from the file whatever the text.
    clean_text: Option<Document>,
    closed: bool,
    /// URI of a virtual document (no file behind it).
    uri: Option<String>,
}

/// A file's state on disk: modification time, length and a hash of its bytes
/// (`None`: missing or unreadable).
#[derive(Clone, Copy, Debug, PartialEq)]
struct DiskStamp {
    mtime: f64,
    len: u64,
    hash: Option<blake3::Hash>,
}

impl DiskStamp {
    fn read(path: &Path) -> Self {
        match std::fs::metadata(path) {
            Ok(meta) => Self { mtime: ide_vfs::mtime_ms(&meta), len: meta.len(), hash: file_hash(path) },
            Err(_) => Self { mtime: 0.0, len: 0, hash: None },
        }
    }
}

fn file_hash(path: &Path) -> Option<blake3::Hash> {
    std::fs::read(path).ok().map(|bytes| blake3::hash(&bytes))
}

impl DocState {
    /// The buffer matches the file on disk again, read or written at `mtime` (`source_bytes` long). `hash` is of
    /// the bytes that were decoded or written, never of a second read, which could see an
    /// external write the buffer does not hold.
    fn synced(
        &mut self,
        mtime: f64,
        source_bytes: u64,
        hash: Option<blake3::Hash>,
        properties_source_has_nul: Option<bool>,
        disk_lossy_utf16: bool,
    ) {
        self.disk_lossy_utf16 = disk_lossy_utf16;
        self.properties_source_has_nul = properties_source_has_nul;
        self.disk_mtime = mtime;
        self.disk_len = source_bytes;
        self.disk_hash = hash;
        self.conflict = None;
        self.clean_text = clean_snapshot(&self.doc, source_bytes);
    }

    fn synced_from_load(&mut self, loaded: &ide_vfs::LoadedText) {
        self.synced(
            loaded.mtime_ms,
            loaded.source_bytes,
            loaded.content_hash,
            loaded.properties_source_has_nul,
            loaded.text_reload_issue == Some(ide_vfs::TextReloadIssue::LossyUtf16),
        );
    }

    fn utf16_reload_issue(&self, loaded: &ide_vfs::LoadedText) -> Option<ide_vfs::TextReloadIssue> {
        if !self.encoding.starts_with("utf-16") {
            return None;
        }
        loaded
            .text_reload_issue
            .filter(|issue| *issue != ide_vfs::TextReloadIssue::LossyUtf16 || !self.disk_lossy_utf16)
    }

    /// The bytes saving `doc` with this document's encoding, BOM and conversion would write.
    fn bytes_for_save(&self, doc: &Document) -> IdeResult<Vec<u8>> {
        let text = doc.text_for_save();
        Ok(if self.native_to_ascii {
            ide_vfs::encode_properties_ascii(&text).into_bytes()
        } else {
            ide_vfs::encode(&text, &self.encoding, self.has_bom)?
        })
    }

    /// Disk state of a file whose bytes changed since we last read or wrote it. The
    /// bytes decide, not the stamp: a same-length write can restore the mtime, and a
    /// touch or stash pop rewrites identical bytes. A missing or unreadable file
    /// counts as changed. Identical bytes adopt the new stamp.
    fn changed_on_disk(&mut self) -> Option<DiskStamp> {
        let current = DiskStamp::read(&self.path);
        if current.hash.is_none() || current.hash != self.disk_hash {
            return Some(current);
        }
        self.disk_mtime = current.mtime;
        self.disk_len = current.len;
        // Another program putting the baseline bytes back over a conflict is still a write.
        if self.conflict.take().is_some() {
            self.external_writes += 1;
        }
        None
    }

    /// The buffer is about to take another program's bytes as its baseline, which hides that
    /// write from refactoring undo: count it unless it is the conflict already counted.
    fn adopt_external(&mut self, stamp: DiskStamp) {
        if self.conflict.is_none_or(|seen| seen.hash != stamp.hash) {
            self.external_writes += 1;
        }
    }
}

const CLEAN_SNAPSHOT_LIMIT: u64 = 5 * 1024 * 1024;

fn clean_snapshot(doc: &Document, source_bytes: u64) -> Option<Document> {
    (source_bytes <= CLEAN_SNAPSHOT_LIMIT).then(|| doc.clone())
}

fn keys_for(path: &Path) -> Vec<PathBuf> {
    let mut keys = vec![path.to_path_buf()];
    if let Ok(canonical) = dunce::canonicalize(path)
        && canonical != path
    {
        keys.push(canonical);
    }
    keys
}

fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map(|d| d.join(path)).unwrap_or_else(|_| path.to_path_buf())
    }
}

/// Whether the file became binary under a text buffer. Decoding in a given encoding never reports
/// binary content, so the head is checked as detection does, except for UTF-16 text, which holds
/// NUL bytes; a buffer already holding such bytes was opened as text on purpose.
fn turned_binary(st: &DocState, loaded: &ide_vfs::LoadedText) -> IdeResult<bool> {
    Ok(!loaded.binary
        && !loaded.encoding.starts_with("utf-16")
        && ide_vfs::probe(&st.path)?.binary
        && !st.bytes_for_save(&st.doc).is_ok_and(|bytes| ide_vfs::looks_binary(&bytes)))
}

/// fork: [`turned_binary`] leaves UTF-16 alone. Without a BOM, a decoded NUL code unit (an empty
/// ZIP under a chosen or remembered UTF-16LE, #533) is binary, as a NUL byte is in other encodings.
/// When properties escapes are expanded, only literal NULs in the source count on either side.
fn utf16_binary(st: &DocState, loaded: &ide_vfs::LoadedText) -> bool {
    loaded.encoding.starts_with("utf-16")
        && !loaded.has_bom
        && loaded.properties_source_has_nul.unwrap_or_else(|| loaded.text.contains('\0'))
        && !st.properties_source_has_nul.unwrap_or_else(|| st.doc.rope().chunks().any(|chunk| chunk.contains('\0')))
}

/// fork: whether `bytes` are UTF-8 text that `encoding` decodes to other text.
fn misreads_utf8(bytes: &[u8], encoding: &str) -> bool {
    let Some(enc) = encoding_rs::Encoding::for_label(encoding.trim().as_bytes()) else { return false };
    std::str::from_utf8(bytes).is_ok_and(|text| enc.decode_without_bom_handling(bytes).0 != text)
}

fn disk_len(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

/// EditorConfig takes precedence over File Encodings for legacy text and ASCII labels.
/// UTF-16 is detected, not assumed; invalid UTF-8 still uses the File Encodings fallback.
fn configured_fallback<'a>(
    defaults: &'a FileDefaults,
    path: &Path,
    editorconfig: Option<&EditorConfigProps>,
) -> Option<ide_vfs::Fallback<'a>> {
    let path = absolute(path);
    let charset = editorconfig.filter(|_| defaults.editorconfig).and_then(EditorConfigProps::encoding);
    let inherited = defaults.inherited_encoding_for(&path);
    let fallback = if inherited.source == EncodingSource::Folder && charset.is_some() {
        defaults.project_encoding_for(&path).fallback()
    } else {
        inherited.fallback()
    };
    match charset {
        Some(("utf-8", _)) => fallback.map(|f| ide_vfs::Fallback { ascii: false, ..f }),
        Some((encoding, _)) if !encoding.starts_with("utf-16") => Some(ide_vfs::Fallback { encoding, ascii: true }),
        _ => fallback,
    }
}

fn read_only_error(path: &Path) -> IdeError {
    IdeError::new(ErrorKind::PermissionDenied, format!("{} is read-only", path.display()))
}

/// The synthetic key of an unsaved new-file buffer (`untitled:Untitled-1`);
/// minted by [`Documents::open_untitled`], replaced by a real path on save.
fn is_untitled(path: &Path) -> bool {
    path.to_str().is_some_and(|p| p.starts_with("untitled:"))
}

impl Documents {
    pub fn new(sink: SharedSink, detect_language: Box<DetectLanguage>) -> Self {
        Self {
            operations: ReentrantMutex::new(()),
            workspace_edits: Arc::default(),
            workspace_edit_active: std::sync::atomic::AtomicBool::new(false),
            registry: Mutex::default(),
            observers: RwLock::default(),
            sink,
            detect_language,
            detect_ui_mode: Box::new(|_, _| None),
            editorconfig: EditorConfig::new(),
            defaults: RwLock::default(),
        }
    }

    /// Detects per-file CodeMirror modes (framework templates) besides languages.
    pub fn with_ui_mode_detection(mut self, detect_ui_mode: Box<DetectUiMode>) -> Self {
        self.detect_ui_mode = detect_ui_mode;
        self
    }

    /// The language and mode `path` gets when opened, without opening it (previews, diffs
    /// of other revisions), detected from `first_line` (hashbangs) or, without one, the
    /// first line of its open buffer or of the file on disk.
    pub fn language_of(&self, path: &Path, first_line: Option<&str>) -> DocumentLanguage {
        let current = match first_line {
            Some(_) => None,
            None => self.text_of(path).or_else(|| first_line_on_disk(path)),
        };
        let first_line = first_line.or(current.as_deref()).and_then(|l| l.lines().next());
        let language = (self.detect_language)(path, first_line);
        let ui_mode = (self.detect_ui_mode)(path, &language);
        DocumentLanguage { language, ui_mode }
    }

    /// Settings-derived defaults for new files, fallback decoding and EditorConfig support.
    pub fn set_file_defaults(&self, defaults: FileDefaults) {
        *self.defaults.write() = Arc::new(defaults);
    }

    /// The settings changed: `defaults` replace the current ones, except for what the build
    /// model contributed.
    pub fn set_settings_defaults(&self, defaults: FileDefaults) {
        let mut current = self.defaults.write();
        let current = Arc::make_mut(&mut current);
        let pom_encodings = std::mem::take(&mut current.pom_encodings);
        *current = FileDefaults { pom_encodings, ..defaults };
    }

    /// Source encodings of the Maven modules (see [`FileDefaults::pom_encodings`]), from the build model.
    /// The build model is read after the window restored its editors, so open files below a folder
    /// whose encoding changed are decoded again (see [`Documents::reload_encodings_under`]).
    pub fn set_pom_encodings(&self, encodings: Vec<(PathBuf, String)>) {
        let changed: Vec<PathBuf> = {
            let mut defaults = self.defaults.write();
            let defaults = Arc::make_mut(&mut defaults);
            let mut changed: Vec<PathBuf> = defaults
                .pom_encodings
                .iter()
                .chain(&encodings)
                .filter(|entry| !(defaults.pom_encodings.contains(entry) && encodings.contains(entry)))
                .map(|(dir, _)| dir.clone())
                .collect();
            changed.dedup();
            defaults.pom_encodings = encodings;
            changed
        };
        self.reload_encodings_under(&changed);
    }

    /// Reads clean files below `folders` again when the encoding configured for them is no longer
    /// the one they were decoded with. Files with unsaved changes or an encoding the user chose
    /// keep theirs.
    pub fn reload_encodings_under(&self, folders: &[PathBuf]) {
        if folders.is_empty() {
            return;
        }
        for id in self.open_documents() {
            let result = self.with_doc(id, |st| {
                let path = absolute(&st.path);
                if st.dirty
                    || st.uri.is_some()
                    || st.binary
                    || st.encoding_chosen
                    || !folders.iter().any(|dir| path.starts_with(dir))
                {
                    return Ok(());
                }
                let defaults = self.file_defaults();
                let loaded = Self::load_with_defaults(&st.path, &defaults, st.editorconfig.as_ref())?.0;
                if loaded.binary || loaded.encoding == st.encoding {
                    return Ok(());
                }
                let before = Self::encoding_state(st);
                st.encoding = loaded.encoding.clone();
                st.has_bom = loaded.has_bom;
                self.replace_locked(id, st, &loaded.text)?;
                st.synced_from_load(&loaded);
                self.announce_encoding(id, st, before);
                Ok(())
            });
            if let Err(e) = result {
                tracing::warn!("reload encoding {id}: {e}");
            }
        }
    }

    /// Re-decode only clean properties buffers after the conversion setting changes.
    /// Runs on the host's blocking pool; dirty documents retain their current codec.
    pub fn reload_properties(&self) {
        for id in self.open_documents() {
            let result = self.with_doc(id, |st| {
                let defaults = self.file_defaults();
                let enabled = defaults.native_to_ascii_for(&st.path);
                if st.dirty || st.uri.is_some() || st.binary || enabled == st.native_to_ascii {
                    return Ok(());
                }
                let loaded = Self::load_as(&st.path, &st.encoding, enabled)?;
                if (loaded.binary_hint || loaded.text_reload_issue.is_some()) && loaded.content_hash != st.disk_hash {
                    self.report_disk_change(id, st);
                    return Ok(());
                }
                self.replace_locked(id, st, &loaded.text)?;
                st.native_to_ascii = enabled;
                st.synced_from_load(&loaded);
                Ok(())
            });
            if let Err(e) = result {
                tracing::warn!("reload properties {id}: {e}");
            }
        }
    }

    pub fn native_to_ascii_for(&self, path: &Path) -> bool {
        if let Some(id) = self.by_path(path)
            && let Ok(enabled) = self.with_doc(id, |st| Ok(st.native_to_ascii))
        {
            return enabled;
        }
        self.file_defaults().native_to_ascii_for(path)
    }

    fn load_as(path: &Path, encoding: &str, native_to_ascii: bool) -> IdeResult<ide_vfs::LoadedText> {
        let mut loaded = if native_to_ascii {
            let detected = ide_vfs::load_text(path)?;
            // Converted files are ASCII even when the selected source charset is UTF-16.
            if detected.text.is_ascii() && !detected.binary && detected.encoding == "utf-8" {
                detected
            } else {
                ide_vfs::load_text_as(path, encoding)?
            }
        } else {
            ide_vfs::load_text_as(path, encoding)?
        };
        if native_to_ascii {
            loaded.expand_properties_escapes();
        }
        Ok(loaded)
    }

    /// A different user-selected encoding deliberately reinterprets bytes, even if they look binary.
    fn load_for_explicit_reload(
        st: &DocState,
        encoding: &str,
        native_to_ascii: bool,
    ) -> IdeResult<ide_vfs::LoadedText> {
        let loaded = Self::load_as(&st.path, encoding, native_to_ascii)?;
        let codec = |label: &str| encoding_rs::Encoding::for_label(label.trim().as_bytes());
        if codec(encoding) != codec(&st.encoding) {
            return Ok(loaded);
        }
        let reject = || IdeError::invalid("The file on disk looks binary. The editor kept your text.");
        if loaded.content_hash != st.disk_hash
            && let Some(issue) = st.utf16_reload_issue(&loaded)
        {
            return Err(match issue {
                ide_vfs::TextReloadIssue::LossyUtf16 => {
                    IdeError::invalid("The file on disk contains invalid UTF-16. The editor kept your text.")
                }
                ide_vfs::TextReloadIssue::Jpeg => reject(),
            });
        }
        if !loaded.binary_hint {
            return Ok(loaded);
        }
        if native_to_ascii {
            // The original bytes can still be restored when only the editor changed.
            if loaded.content_hash.is_some() && loaded.content_hash == st.disk_hash {
                return Ok(loaded);
            }
        } else {
            let normalized = ide_text::normalize_line_endings(&loaded.text);
            let text = match st.doc.line_ending() {
                LineEnding::Lf => normalized,
                ending => normalized.replace('\n', ending.as_str()).into(),
            };
            if ide_vfs::encode(&text, encoding, loaded.has_bom)
                .is_ok_and(|bytes| Some(blake3::hash(&bytes)) == loaded.content_hash)
            {
                return Ok(loaded);
            }
        }
        Err(reject())
    }

    /// Closed-file readers use the same decoding as document opening.
    pub fn load_file(&self, path: &Path) -> IdeResult<ide_vfs::LoadedText> {
        let defaults = self.file_defaults();
        Ok(Self::load_with_defaults(path, &defaults, self.editorconfig_for(path, &defaults).as_ref())?.0)
    }

    /// Encoding of `bytes`, a revision of `path`, with the same rules as opening the file.
    pub fn detect_encoding(&self, path: &Path, bytes: &[u8]) -> &'static encoding_rs::Encoding {
        let defaults = self.file_defaults();
        let editorconfig = self.editorconfig_for(path, &defaults);
        let configured = defaults.configured_encoding_for(&absolute(path));
        if configured.source == EncodingSource::File
            && let Some(enc) = encoding_rs::Encoding::for_label(configured.label.as_bytes())
            && !enc.decode_with_bom_removal(bytes).0.contains(char::REPLACEMENT_CHARACTER)
        {
            return enc;
        }
        ide_vfs::detect_encoding(bytes, configured_fallback(&defaults, path, editorconfig.as_ref()))
    }

    fn editorconfig_for(&self, path: &Path, defaults: &FileDefaults) -> Option<EditorConfigProps> {
        if !defaults.editorconfig || ide_vfs::is_archive_path(path) {
            return None;
        }
        self.editorconfig.resolve(&absolute(path))
    }

    /// Fallback encoding for closed-file search; ASCII relabelling does not affect its text.
    pub fn configured_encoding_for(&self, path: &Path) -> Option<String> {
        let defaults = self.file_defaults();
        let editorconfig = self.editorconfig_for(path, &defaults);
        let configured = defaults.configured_encoding_for(&absolute(path));
        if configured.source == EncodingSource::File {
            return Some(configured.label.to_owned());
        }
        configured_fallback(&defaults, path, editorconfig.as_ref()).map(|f| f.encoding.to_owned())
    }

    /// Bounded closed-file snapshots use the same project defaults as open documents.
    pub fn load_file_bounded(&self, path: &Path, max_bytes: usize) -> IdeResult<ide_vfs::LoadedText> {
        let defaults = self.file_defaults();
        let editorconfig = self.editorconfig_for(path, &defaults);
        let mut loaded =
            ide_vfs::load_text_bounded(path, configured_fallback(&defaults, path, editorconfig.as_ref()), max_bytes)?;
        if !loaded.binary && defaults.native_to_ascii_for(path) {
            loaded.expand_properties_escapes();
        }
        Ok(loaded.with_code_insight_limit(defaults.max_code_insight_bytes))
    }

    pub fn load_file_as(&self, path: &Path, encoding: &str) -> IdeResult<ide_vfs::LoadedText> {
        // Fork: an open document's pinned conversion, as partial staging decodes the index with it.
        Self::load_as(path, encoding, self.native_to_ascii_for(path))
            .map(|loaded| loaded.with_code_insight_limit(self.max_code_insight_bytes()))
    }

    /// Loads `path` as the settings say. `true`: decoded in the encoding chosen for this
    /// very file, as "Reload with Encoding" does, instead of detecting it.
    fn load_with_defaults(
        path: &Path,
        defaults: &FileDefaults,
        editorconfig: Option<&EditorConfigProps>,
    ) -> IdeResult<(ide_vfs::LoadedText, bool)> {
        let path_abs = absolute(path);
        let configured = defaults.configured_encoding_for(&path_abs);
        if configured.source == EncodingSource::File {
            let loaded = Self::load_as(path, configured.label, defaults.native_to_ascii_for(path))?
                .with_code_insight_limit(defaults.max_code_insight_bytes);
            // The bytes are not text in that encoding (the file changed outside the IDE):
            // open it as if nothing was chosen, rather than show and save broken characters.
            // A single-byte encoding decodes any bytes, so this only catches the others.
            if !loaded.text.contains(char::REPLACEMENT_CHARACTER) {
                return Ok((loaded, true));
            }
        }
        let fallback = configured_fallback(defaults, path, editorconfig);
        let mut loaded = ide_vfs::load_text_with_fallback(path, fallback)?;
        if !loaded.binary && defaults.native_to_ascii_for(path) {
            loaded.expand_properties_escapes();
        }
        Ok((loaded.with_code_insight_limit(defaults.max_code_insight_bytes), false))
    }

    /// The current defaults, as a cheap shared snapshot: later settings changes do not
    /// alter it, and readers must not hold it to keep settings fresh.
    pub fn file_defaults(&self) -> Arc<FileDefaults> {
        self.defaults.read().clone()
    }

    /// Maximum source bytes for analysis of a disk file or an in-memory snapshot.
    pub fn max_code_insight_bytes(&self) -> u64 {
        self.defaults.read().max_code_insight_bytes
    }

    pub fn add_observer(&self, observer: std::sync::Arc<dyn DocumentObserver>) {
        self.observers.write().push(observer);
    }

    fn observers(&self) -> Vec<Arc<dyn DocumentObserver>> {
        self.observers.read().clone()
    }

    fn slot(&self, doc: DocId) -> IdeResult<Slot> {
        self.registry
            .lock()
            .docs
            .get(&doc)
            .map(|e| e.slot.clone())
            .ok_or_else(|| IdeError::not_found(format!("document {doc} is not open")))
    }

    /// Locks a document, failing if it was closed concurrently.
    fn with_doc<T>(&self, doc: DocId, f: impl FnOnce(&mut DocState) -> IdeResult<T>) -> IdeResult<T> {
        let _operation = self.operations.lock();
        let slot = self.slot(doc)?;
        let mut st = slot.lock();
        if st.closed {
            return Err(IdeError::not_found(format!("document {doc} is not open")));
        }
        f(&mut st)
    }

    /// EditorConfig resolver shared by every document of the project.
    pub fn editorconfig(&self) -> &EditorConfig {
        &self.editorconfig
    }

    fn info(id: DocId, st: &DocState) -> DocumentInfo {
        Self::info_with_text(id, st, st.doc.text())
    }

    fn info_with_text(id: DocId, st: &DocState, text: String) -> DocumentInfo {
        DocumentInfo {
            id,
            path: st.path.clone().into(),
            text,
            version: st.doc.version(),
            language: st.language.clone(),
            encoding: st.encoding.clone(),
            has_bom: st.has_bom,
            line_ending: st.doc.line_ending(),
            read_only: st.read_only,
            dirty: st.dirty,
            can_reload_encoding: st.can_reload_encoding,
            large: st.large,
            too_large: st.too_large,
            editorconfig: st.editorconfig.clone(),
            uri: st.uri.clone(),
            ui_mode: st.ui_mode.clone(),
        }
    }

    fn lookup(reg: &Registry, path: &Path) -> Option<DocId> {
        if let Some(id) = reg.by_key.get(path) {
            return Some(*id);
        }
        if reg.docs.is_empty() {
            return None;
        }
        dunce::canonicalize(path).ok().and_then(|c| reg.by_key.get(&c).copied())
    }

    /// Opens (or re-references) the document at `path`.
    pub fn open(&self, path: &Path) -> IdeResult<DocumentInfo> {
        let _operation = self.operations.lock();
        if let Some(info) = self.reopen(path) {
            return Ok(info);
        }
        let defaults = self.file_defaults();
        let editorconfig = self.editorconfig_for(path, &defaults);
        let (loaded, encoding_chosen) = Self::load_with_defaults(path, &defaults, editorconfig.as_ref())?;
        let editorconfig = editorconfig.filter(|_| !loaded.binary);
        let language = (self.detect_language)(path, loaded.text.lines().next());
        let ui_mode = (self.detect_ui_mode)(path, &language);
        // Archive entries (`<jar>!/<entry>`) are read-only and kept from language
        // servers and Local History, which only know real files.
        let in_archive = ide_vfs::is_archive_path(path);
        let meta = if in_archive { None } else { std::fs::metadata(path).ok() };
        let writable = !in_archive && meta.as_ref().map(|m| !m.permissions().readonly()).unwrap_or(true);
        let empty_file = meta.as_ref().is_some_and(|m| m.len() == 0);
        let observed = !(loaded.binary || loaded.too_large || in_archive);
        let mut doc = Document::new(&loaded.text);
        let (mut encoding, mut has_bom) = (loaded.encoding, loaded.has_bom);
        // An empty file has nothing to detect: Code Style / File Encodings defaults apply.
        if empty_file && !loaded.binary {
            doc.set_line_ending(defaults.line_ending);
            if !encoding_chosen {
                let configured = defaults.configured_encoding_for(&absolute(path));
                encoding = match configured.source {
                    EncodingSource::Folder => configured.label.to_owned(),
                    _ => defaults.encoding.clone(),
                };
                has_bom = encoding == "utf-8" && defaults.utf8_bom;
            }
        }
        if let Some(ec) = &editorconfig {
            if let Some(le) = ec.end_of_line {
                doc.set_line_ending(le);
            }
            if let Some((enc, bom)) = ec.encoding()
                && empty_file
                && !encoding_chosen
            {
                (encoding, has_bom) = (enc.to_owned(), bom);
            }
        }
        // The loaded text doubles as the IPC copy when normalization had nothing
        // to do, so a huge file is held at most twice (rope + response).
        let ipc_text = (!loaded.text.contains('\r')).then_some(loaded.text);
        let clean_text = clean_snapshot(&doc, loaded.source_bytes);
        let state = DocState {
            path: path.to_path_buf(),
            doc,
            language,
            ui_mode,
            encoding,
            has_bom,
            native_to_ascii: !loaded.binary && defaults.native_to_ascii_for(path),
            properties_source_has_nul: loaded.properties_source_has_nul,
            disk_lossy_utf16: loaded.text_reload_issue == Some(ide_vfs::TextReloadIssue::LossyUtf16),
            read_only: !observed || !writable,
            large: loaded.large,
            too_large: loaded.too_large,
            editorconfig,
            observed,
            binary: loaded.binary,
            dirty: false,
            can_reload_encoding: true,
            encoding_chosen,
            encoding_unsaved: false,
            disk_mtime: loaded.mtime_ms,
            disk_len: loaded.source_bytes,
            disk_hash: loaded.content_hash,
            conflict: None,
            external_writes: 0,
            clean_text,
            closed: false,
            uri: None,
        };
        let slot: Slot = Arc::new(Mutex::new(state));
        let st = slot.lock();
        let id = {
            let mut reg = self.registry.lock();
            if Self::lookup(&reg, path).is_some() {
                // Lost a race with a concurrent open of the same file.
                drop(reg);
                drop(st);
                return self.reopen(path).ok_or_else(|| IdeError::internal("document vanished while opening"));
            }
            let id = DocId::next();
            let keys = keys_for(path);
            for k in &keys {
                reg.by_key.insert(k.clone(), id);
            }
            let syncable_path = (!loaded.binary && !in_archive).then(|| path.to_path_buf());
            reg.docs.insert(id, RegEntry { slot: slot.clone(), refs: 1, keys, syncable_path });
            id
        };
        let info = match ipc_text {
            Some(text) => Self::info_with_text(id, &st, text),
            None => Self::info(id, &st),
        };
        if st.observed {
            for o in self.observers() {
                o.opened(&info);
            }
        }
        Ok(info)
    }

    /// Opens (or re-references) a read-only virtual document: contents a
    /// language server provides for a non-`file:` URI. It is keyed by the URI,
    /// never touches the disk and cannot be edited or saved. `encoding` /
    /// `has_bom` describe how the content was decoded (not a guess);
    /// `can_reload_encoding` tells whether [`Documents::replace_virtual`] can
    /// re-decode it ("Reload with Encoding").
    pub fn open_virtual(
        &self,
        uri: &str,
        language: LanguageId,
        text: &str,
        encoding: &str,
        has_bom: bool,
        can_reload_encoding: bool,
    ) -> IdeResult<DocumentInfo> {
        let _operation = self.operations.lock();
        let key = PathBuf::from(uri);
        if let Some(info) = self.reopen(&key) {
            return Ok(info);
        }
        let max_code_insight_bytes = self.max_code_insight_bytes();
        let state = DocState {
            path: key.clone(),
            doc: Document::new(text),
            language,
            ui_mode: None,
            encoding: encoding.into(),
            has_bom,
            native_to_ascii: false,
            properties_source_has_nul: None,
            disk_lossy_utf16: false,
            read_only: true,
            large: text.len() as u64 > max_code_insight_bytes,
            too_large: false,
            editorconfig: None,
            observed: true,
            binary: false,
            dirty: false,
            can_reload_encoding,
            encoding_chosen: false,
            encoding_unsaved: false,
            disk_mtime: 0.0,
            disk_len: 0,
            disk_hash: None,
            conflict: None,
            external_writes: 0,
            clean_text: None,
            closed: false,
            uri: Some(uri.to_owned()),
        };
        let slot: Slot = Arc::new(Mutex::new(state));
        let st = slot.lock();
        let id = {
            let mut reg = self.registry.lock();
            if reg.by_key.contains_key(&key) {
                drop(reg);
                drop(st);
                return self.reopen(&key).ok_or_else(|| IdeError::internal("document vanished while opening"));
            }
            let id = DocId::next();
            reg.by_key.insert(key.clone(), id);
            reg.docs.insert(id, RegEntry { slot: slot.clone(), refs: 1, keys: vec![key], syncable_path: None });
            id
        };
        let info = Self::info(id, &st);
        for o in self.observers() {
            o.opened(&info);
        }
        Ok(info)
    }

    /// Opens (or re-references) an editable buffer without a file behind it:
    /// a new-file tab ("Untitled-1"). Keyed by an `untitled:` URI like virtual
    /// documents, so it never touches the disk until [`Documents::save_as`]
    /// gives it a path (which also re-detects the language). Encoding, BOM and
    /// line ending come from the file defaults. `name` re-references an
    /// existing buffer (`Some("untitled:Untitled-1")`); `None` mints the
    /// first free one.
    pub fn open_untitled(&self, name: Option<&str>) -> IdeResult<DocumentInfo> {
        let _operation = self.operations.lock();
        let key = name.map(PathBuf::from).unwrap_or_else(|| self.next_untitled_key());
        if let Some(info) = self.reopen(&key) {
            return Ok(info);
        }
        let defaults = self.file_defaults();
        let mut doc = Document::new("");
        doc.set_line_ending(defaults.line_ending);
        let state = DocState {
            path: key.clone(),
            doc,
            language: LanguageId::plain_text(),
            ui_mode: None,
            encoding: defaults.encoding.clone(),
            has_bom: defaults.encoding == "utf-8" && defaults.utf8_bom,
            native_to_ascii: false,
            properties_source_has_nul: None,
            disk_lossy_utf16: false,
            read_only: false,
            large: false,
            too_large: false,
            editorconfig: None,
            observed: true,
            binary: false,
            dirty: false,
            can_reload_encoding: false,
            encoding_chosen: false,
            encoding_unsaved: false,
            disk_mtime: 0.0,
            disk_len: 0,
            disk_hash: None,
            conflict: None,
            external_writes: 0,
            clean_text: None,
            closed: false,
            uri: Some(key.to_string_lossy().into_owned()),
        };
        let slot: Slot = Arc::new(Mutex::new(state));
        let st = slot.lock();
        let id = {
            let mut reg = self.registry.lock();
            if reg.by_key.contains_key(&key) {
                // Lost a race with a concurrent open of the same untitled buffer.
                drop(reg);
                drop(st);
                return self.reopen(&key).ok_or_else(|| IdeError::internal("document vanished while opening"));
            }
            let id = DocId::next();
            reg.by_key.insert(key.clone(), id);
            reg.docs.insert(id, RegEntry { slot: slot.clone(), refs: 1, keys: vec![key], syncable_path: None });
            id
        };
        let info = Self::info(id, &st);
        for o in self.observers() {
            o.opened(&info);
        }
        Ok(info)
    }

    /// The first free `untitled:Untitled-N` key.
    fn next_untitled_key(&self) -> PathBuf {
        let reg = self.registry.lock();
        let mut n = 1;
        while reg.by_key.contains_key(&PathBuf::from(format!("untitled:Untitled-{n}"))) {
            n += 1;
        }
        PathBuf::from(format!("untitled:Untitled-{n}"))
    }

    fn reopen(&self, path: &Path) -> Option<DocumentInfo> {
        let slot = {
            let mut reg = self.registry.lock();
            let id = Self::lookup(&reg, path)?;
            let entry = reg.docs.get_mut(&id)?;
            entry.refs += 1;
            (id, entry.slot.clone())
        };
        let st = slot.1.lock();
        Some(Self::info(slot.0, &st))
    }

    pub fn close(&self, doc: DocId) {
        let _operation = self.operations.lock();
        let slot = {
            let mut reg = self.registry.lock();
            let Some(entry) = reg.docs.get_mut(&doc) else { return };
            entry.refs = entry.refs.saturating_sub(1);
            if entry.refs > 0 {
                return;
            }
            let entry = reg.docs.remove(&doc).expect("present");
            for k in &entry.keys {
                if reg.by_key.get(k) == Some(&doc) {
                    reg.by_key.remove(k);
                }
            }
            entry.slot
        };
        let mut st = slot.lock();
        st.closed = true;
        // A buffer closed with changes (Don't Save) has nothing left to save.
        self.set_dirty(doc, &mut st, false);
        if st.observed {
            for o in self.observers() {
                o.closed(doc, &st.path);
            }
        }
    }

    /// Releases client-held document references when a remote window disconnects:
    /// clean documents close so external changes on disk are picked up cleanly on
    /// reopen, while dirty buffers remain registered (`refs = 0`) so reconnecting
    /// after a dropped connection keeps unsaved edits without leaking refcounts.
    pub fn release_client_refs(&self) {
        let _operation = self.operations.lock();
        let mut to_close = Vec::new();
        {
            let mut reg = self.registry.lock();
            let ids: Vec<DocId> = reg.docs.keys().copied().collect();
            for id in ids {
                let dirty = reg.docs.get(&id).is_some_and(|e| e.slot.lock().dirty);
                if dirty {
                    if let Some(entry) = reg.docs.get_mut(&id) {
                        entry.refs = 0;
                    }
                } else if let Some(entry) = reg.docs.remove(&id) {
                    for k in &entry.keys {
                        if reg.by_key.get(k) == Some(&id) {
                            reg.by_key.remove(k);
                        }
                    }
                    to_close.push((id, entry.slot));
                }
            }
        }
        let observers = self.observers();
        for (doc, slot) in to_close {
            let mut st = slot.lock();
            st.closed = true;
            if st.observed {
                for o in &observers {
                    o.closed(doc, &st.path);
                }
            }
        }
    }

    fn set_dirty(&self, doc: DocId, st: &mut DocState, dirty: bool) {
        if st.dirty != dirty {
            st.dirty = dirty;
            self.sink.emit(IdeEvent::DocDirty { doc, dirty, version: st.doc.version() });
        }
    }

    fn notify_changed(&self, doc: DocId, st: &DocState, applied: &[AppliedChange], edits: &[ByteEdit]) {
        if !st.observed {
            return;
        }
        // Several observers (language servers, linters) may ask for the whole
        // text of the same edit: convert the rope once and hand out copies.
        let text = OnceCell::new();
        let full_text = || text.get_or_init(|| st.doc.text()).clone();
        for o in self.observers() {
            o.changed(doc, &st.path, st.doc.version(), applied, &full_text);
            o.edited(doc, st.doc.version(), edits);
        }
    }

    /// Applies an edit from the UI. Returns the new version.
    pub fn edit(&self, doc: DocId, base_version: u32, changes: ChangeSet) -> IdeResult<u32> {
        self.with_doc(doc, |st| {
            if st.read_only {
                tracing::warn!("edit rejected: {} is read-only", st.path.display());
                return Err(read_only_error(&st.path));
            }
            let (applied, edits) = st.doc.apply_detailed(base_version, &changes).inspect_err(|e| {
                // A stale version is routine (the UI rebases); anything else makes the editor drop the edit.
                if e.kind != ErrorKind::OutOfSync {
                    tracing::warn!("edit of {} rejected: {e}", st.path.display());
                }
            })?;
            let clean = st.clean_text.as_ref().is_some_and(|clean| clean.same_text(&st.doc));
            // Back to the text of a file that changed on disk meanwhile (its watcher event was
            // spent warning about the unsaved changes): show what the file holds now.
            let changed = if clean && st.uri.is_none() { st.changed_on_disk() } else { None };
            if let Some(stamp) = changed {
                st.adopt_external(stamp);
            }
            let reload = changed.is_some();
            self.set_dirty(doc, st, !clean || reload);
            self.notify_changed(doc, st, &applied, &edits);
            let version = st.doc.version();
            if reload {
                // A file that cannot be loaded (now binary) keeps the buffer dirty on its old baseline.
                match self.reload_locked(doc, st, None) {
                    Ok(true) => self.set_dirty(doc, st, false),
                    Ok(false) => tracing::warn!("reload {}: not a text file now", st.path.display()),
                    Err(e) => tracing::warn!("reload {}: {e}", st.path.display()),
                }
            }
            Ok(version)
        })
    }

    /// Applies a backend-originated edit and emits `IdeEvent::DocPatched`.
    pub fn apply_edits(&self, doc: DocId, edits: &[TextEdit]) -> IdeResult<u32> {
        self.with_doc(doc, |st| {
            if st.read_only {
                return Err(read_only_error(&st.path));
            }
            if edits.is_empty() {
                return Ok(st.doc.version());
            }
            let base_version = st.doc.version();
            let (set, applied, bytes) = st.doc.apply_edits_detailed(edits)?;
            self.patched(
                doc,
                st,
                DocumentPatch { base_version, changes: set, applied: &applied, edits: &bytes, workspace_edit: false },
            );
            self.set_dirty(doc, st, true);
            Ok(st.doc.version())
        })
    }

    /// [`apply_edits`](Self::apply_edits) only if the document is still at
    /// `version` (checked under the document's lock). `Ok(None)` when it
    /// changed since; nothing is applied then.
    pub fn apply_edits_at(&self, doc: DocId, version: u32, edits: &[TextEdit]) -> IdeResult<Option<u32>> {
        self.versioned_edits(doc, version, edits, false)
    }

    /// [`apply_edits_at`](Self::apply_edits_at) for a background caller (a plugin
    /// event, not a command in the editor): the editor gets no Undo entry for it,
    /// and it isn't reported back as a local change.
    pub fn apply_background_edits_at(&self, doc: DocId, version: u32, edits: &[TextEdit]) -> IdeResult<Option<u32>> {
        self.versioned_edits(doc, version, edits, true)
    }

    fn versioned_edits(
        &self,
        doc: DocId,
        version: u32,
        edits: &[TextEdit],
        background: bool,
    ) -> IdeResult<Option<u32>> {
        self.with_doc(doc, |st| {
            if st.doc.version() != version {
                return Ok(None);
            }
            if st.read_only {
                return Err(read_only_error(&st.path));
            }
            if edits.is_empty() {
                return Ok(Some(version));
            }
            let (set, applied, bytes) = st.doc.apply_edits_detailed(edits)?;
            self.patched(
                doc,
                st,
                DocumentPatch {
                    base_version: version,
                    changes: set,
                    applied: &applied,
                    edits: &bytes,
                    workspace_edit: background,
                },
            );
            self.set_dirty(doc, st, true);
            Ok(Some(st.doc.version()))
        })
    }

    fn patched(&self, doc: DocId, st: &DocState, patch: DocumentPatch<'_>) {
        self.notify_changed(doc, st, patch.applied, patch.edits);
        self.sink.emit(IdeEvent::DocPatched {
            doc,
            base_version: patch.base_version,
            version: st.doc.version(),
            changes: patch.changes.changes,
            workspace_edit: patch.workspace_edit
                || self.workspace_edit_active.load(std::sync::atomic::Ordering::Relaxed),
        });
    }

    /// Minimal-diff replacement; no event when the text is unchanged.
    fn replace_locked(&self, doc: DocId, st: &mut DocState, text: &str) -> IdeResult<bool> {
        let set = st.doc.diff(text);
        if set.changes.is_empty() {
            return Ok(false);
        }
        let base_version = st.doc.version();
        let (applied, edits) = st.doc.apply_detailed(base_version, &set)?;
        self.patched(
            doc,
            st,
            DocumentPatch { base_version, changes: set, applied: &applied, edits: &edits, workspace_edit: false },
        );
        Ok(true)
    }

    /// Replaces the whole text (minimal diff) and emits `IdeEvent::DocPatched`.
    pub fn replace_all(&self, doc: DocId, text: &str) -> IdeResult<u32> {
        self.with_doc(doc, |st| {
            if st.read_only {
                return Err(read_only_error(&st.path));
            }
            if self.replace_locked(doc, st, text)? {
                self.set_dirty(doc, st, true);
            }
            Ok(st.doc.version())
        })
    }

    /// Writes the document with its original encoding, BOM and line ending.
    /// A clean document is not rewritten.
    pub fn save(&self, doc: DocId) -> IdeResult<()> {
        self.with_doc(doc, |st| self.write(doc, st))
    }

    /// An automatic save (switching tabs, the window losing focus): `false` when the file changed
    /// on disk since the buffer last matched it, even when no watcher event reported the change,
    /// which only an explicit save may overwrite (or Reload from Disk discard the buffer).
    pub fn autosave(&self, doc: DocId) -> IdeResult<bool> {
        self.with_doc(doc, |st| {
            if self.check_disk_conflict(doc, st) {
                return Ok(false);
            }
            self.write(doc, st).map(|()| true)
        })
    }

    /// An unsaved buffer whose file another program wrote: the watcher event may not have arrived
    /// yet, so check the file now. `true` while the file differs from the buffer's baseline.
    fn check_disk_conflict(&self, doc: DocId, st: &mut DocState) -> bool {
        st.dirty && st.uri.is_none() && self.report_disk_change(doc, st)
    }

    fn report_disk_change(&self, doc: DocId, st: &mut DocState) -> bool {
        let Some(stamp) = st.changed_on_disk() else { return false };
        if st.conflict != Some(stamp) {
            self.disk_conflict(doc, st, stamp);
        }
        true
    }

    /// Records a new disk state conflicting with the unsaved buffer, counted in `external_writes`
    /// and reported once. The baseline stays: undoing back to its text reloads the file.
    fn disk_conflict(&self, doc: DocId, st: &mut DocState, stamp: DiskStamp) {
        // A touch of the conflicting file (same bytes, new mtime) is no new external write.
        if st.conflict.is_none_or(|seen| seen.hash != stamp.hash) {
            st.external_writes += 1;
        }
        st.conflict = Some(stamp);
        self.sink.emit(IdeEvent::DocDiskConflict {
            doc,
            path: st.path.to_string_lossy().into_owned(),
            deleted: matches!(std::fs::metadata(&st.path), Err(e) if e.kind() == std::io::ErrorKind::NotFound),
        });
    }

    fn write(&self, doc: DocId, st: &mut DocState) -> IdeResult<()> {
        {
            if !st.dirty || st.uri.is_some() {
                return Ok(());
            }
            let (mtime, bytes, properties_source_has_nul) = Self::save_buffer(st, &st.path)?;
            st.synced(mtime, disk_len(&st.path), Some(blake3::hash(&bytes)), properties_source_has_nul, false);
            self.set_dirty(doc, st, false);
            if st.observed {
                let text = st.doc.text();
                for o in self.observers() {
                    o.saved(doc, &st.path, &text, &bytes);
                }
            }
            Ok(())
        }
    }

    /// Writes the current buffer with its encoding, BOM, line ending and file-type conversion.
    /// Returns the new mtime, the bytes the file holds after the save and, for a
    /// `.properties` file, whether its preserved ASCII source held a literal NUL.
    fn save_buffer(st: &DocState, target: &Path) -> IdeResult<(f64, Vec<u8>, Option<bool>)> {
        if st.native_to_ascii {
            let (mtime, bytes, nul) = ide_vfs::save_properties_text_with_source_nul(target, &st.doc.text_for_save())?;
            Ok((mtime, bytes, Some(nul)))
        } else {
            let bytes = st.bytes_for_save(&st.doc)?;
            Ok((ide_vfs::save_file(target, &bytes)?, bytes, None))
        }
    }

    /// [`save_buffer`](Self::save_buffer), creating missing parent folders.
    fn write_to(st: &DocState, target: &Path) -> IdeResult<(f64, Vec<u8>, Option<bool>)> {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Self::save_buffer(st, target)
    }

    /// Save As for an untitled buffer: writes it to `target` (creating missing
    /// parent folders) and turns it into a regular file document — the buffer
    /// keeps its identity (undo history, version), the registry is re-keyed and
    /// the language is re-detected from the new path. The target path must not
    /// be open as another document.
    pub fn save_as(&self, doc: DocId, target: &Path) -> IdeResult<DocumentInfo> {
        let _operation = self.operations.lock();
        // The caller picks a real file path; an `untitled:` key is never one
        // (and must not be resolved against the working directory either).
        if is_untitled(target) {
            return Err(IdeError::invalid("cannot save over an untitled buffer"));
        }
        let target = absolute(target);
        {
            let reg = self.registry.lock();
            if let Some(other) = Self::lookup(&reg, &target)
                && other != doc
            {
                return Err(IdeError::invalid(format!("{} is already open", target.display())));
            }
        }
        self.with_doc(doc, |st| {
            if st.uri.is_none() || !is_untitled(&st.path) {
                return Err(IdeError::invalid("only an untitled document can be saved to a new path"));
            }
            let (mtime, bytes, _) = Self::write_to(st, &target)?;
            // Re-key the registry before anyone opens the new path in parallel.
            let keys = keys_for(&target);
            {
                let mut reg = self.registry.lock();
                let old_keys = match reg.docs.get_mut(&doc) {
                    Some(entry) => std::mem::take(&mut entry.keys),
                    None => return Err(IdeError::not_found("document closed while saving")),
                };
                for k in &old_keys {
                    if reg.by_key.get(k) == Some(&doc) {
                        reg.by_key.remove(k);
                    }
                }
                for k in &keys {
                    reg.by_key.insert(k.clone(), doc);
                }
                if let Some(entry) = reg.docs.get_mut(&doc) {
                    entry.keys = keys;
                    entry.syncable_path = (!ide_vfs::is_archive_path(&target)).then(|| target.clone());
                }
            }
            let old_path = std::mem::replace(&mut st.path, target.clone());
            st.uri = None;
            let defaults = self.file_defaults();
            let first_line = st.doc.text();
            let first_line = first_line.lines().next();
            let language = (self.detect_language)(&st.path, first_line);
            let ui_mode = (self.detect_ui_mode)(&st.path, &language);
            let language_changed = language != st.language;
            st.language = language.clone();
            st.ui_mode = ui_mode;
            st.editorconfig = if defaults.editorconfig { self.editorconfig.resolve(&st.path) } else { None };
            st.native_to_ascii = defaults.native_to_ascii_for(&st.path);
            st.synced(mtime, disk_len(&st.path), Some(blake3::hash(&bytes)), None, false);
            self.set_dirty(doc, st, false);
            let info = Self::info(doc, st);
            if st.observed {
                for o in self.observers() {
                    o.closed(doc, &old_path);
                    o.opened(&info);
                    o.saved(doc, &st.path, &st.doc.text(), &bytes);
                }
            }
            if language_changed {
                self.sink.emit(IdeEvent::DocLanguage { doc, language, ui_mode: st.ui_mode.clone() });
            }
            Ok(info)
        })
    }

    /// Copies the document without changing the source: an unmodified one as its file's bytes, as a
    /// closed file is copied, one with unsaved changes as its buffer. An existing target is never overwritten.
    pub fn copy_as(&self, doc: DocId, target: &Path) -> IdeResult<bool> {
        // Keep the operation lock across the target check and write so opening cannot race the copy.
        let _operation = self.operations.lock();
        if is_untitled(target) {
            return Err(IdeError::invalid("cannot copy over an untitled buffer"));
        }
        let target = absolute(target);
        {
            let reg = self.registry.lock();
            match Self::lookup(&reg, &target) {
                Some(other) if other != doc => {
                    return Err(IdeError::invalid(format!("{} is already open", target.display())));
                }
                Some(_) => return Ok(false),
                None => {}
            }
        }
        let slot = self.slot(doc)?;
        let st = slot.lock();
        if st.closed {
            return Err(IdeError::not_found(format!("document {doc} is not open")));
        }
        if st.uri.is_some() || ide_vfs::is_archive_path(&st.path) {
            return Err(IdeError::invalid("only a file document can be copied to a new path"));
        }
        // Claims the name, so whatever exists there is refused; `write_to` would replace it.
        ide_vfs::create_file(&target)?;
        // Re-encoding a clean buffer would unify mixed line endings and empty a binary file opened as text.
        let copied = if st.dirty || st.conflict.is_some() || !st.path.is_file() {
            Self::write_to(&st, &target).map(|_| ())
        } else {
            std::fs::copy(&st.path, &target).map(|_| ()).map_err(IdeError::from)
        };
        copied.inspect_err(|_| {
            let _ = std::fs::remove_file(&target);
        })?;
        Ok(true)
    }

    pub fn has_unsaved_changes(&self) -> bool {
        self.registry.lock().docs.values().any(|entry| entry.slot.lock().dirty)
    }

    /// Saves every dirty document; reports the first failure after trying all.
    pub fn save_all(&self) -> IdeResult<()> {
        let ids: Vec<DocId> = self.registry.lock().docs.keys().copied().collect();
        let mut first_err = None;
        for id in ids {
            match self.save(id) {
                Ok(()) => {}
                Err(e) if e.kind == ErrorKind::NotFound && self.slot(id).is_err() => {} // closed meanwhile
                Err(e) => {
                    tracing::warn!("save {id}: {e}");
                    first_err.get_or_insert(e);
                }
            }
        }
        first_err.map_or(Ok(()), Err)
    }

    /// Full snapshot for resync after `OutOfSync`.
    pub fn snapshot(&self, doc: DocId) -> IdeResult<DocumentInfo> {
        self.with_doc(doc, |st| Ok(Self::info(doc, st)))
    }

    /// Text, version and language only (cheaper than [`Documents::snapshot`]).
    pub fn text_snapshot(&self, doc: DocId) -> IdeResult<TextSnapshot> {
        self.with_doc(doc, |st| {
            Ok(TextSnapshot {
                version: st.doc.version(),
                language: st.language.clone(),
                large: st.large,
                text: st.doc.text(),
            })
        })
    }

    pub fn by_path(&self, path: &Path) -> Option<DocId> {
        Self::lookup(&self.registry.lock(), path)
    }

    /// Current text of an open document; `None` if not open (callers read disk).
    pub fn text_of(&self, path: &Path) -> Option<String> {
        let id = self.by_path(path)?;
        self.with_doc(id, |st| Ok(st.doc.text())).ok()
    }

    /// Search overlays include closed properties files when their disk spelling
    /// differs from the text that opening the document would display.
    pub fn search_text_of(&self, path: &Path) -> Option<String> {
        self.text_of(path).or_else(|| {
            if !self.native_to_ascii_for(path) {
                return None;
            }
            let loaded = self.load_file(path).ok()?;
            (!loaded.binary && !loaded.too_large).then(|| ide_text::normalize_line_endings(&loaded.text).into_owned())
        })
    }

    /// Toggle Read-only Attribute: sets the file's writable bit and, when the
    /// file is open, whether its document accepts edits. Returns the resulting
    /// read-only state.
    pub fn set_writable(&self, path: &Path, writable: bool) -> IdeResult<bool> {
        let open = self.by_path(path);
        if let Some(id) = open
            && self.with_doc(id, |st| Ok(st.uri.is_some()))?
        {
            return Err(IdeError::invalid("library documents are always read-only"));
        }
        ide_vfs::set_writable(path, writable)?;
        match open {
            Some(id) => self.with_doc(id, |st| {
                st.read_only = !st.observed || !writable;
                Ok(st.read_only)
            }),
            None => Ok(!writable),
        }
    }

    /// Whether the document has unsaved changes.
    pub fn is_dirty(&self, doc: DocId) -> IdeResult<bool> {
        self.with_doc(doc, |st| Ok(st.dirty))
    }

    /// Path and version for navigation queries, without copying document text.
    pub fn identity(&self, doc: DocId) -> IdeResult<(PathBuf, u32)> {
        self.with_doc(doc, |st| Ok((st.path.clone(), st.doc.version())))
    }

    /// Current generation without copying the document text.
    pub fn version(&self, doc: DocId) -> IdeResult<u32> {
        self.with_doc(doc, |st| Ok(st.doc.version()))
    }

    /// Language of an open document, without copying its text.
    pub fn language(&self, doc: DocId) -> IdeResult<LanguageId> {
        self.with_doc(doc, |st| Ok(st.language.clone()))
    }

    /// One line of an open document, without copying its text.
    pub fn line(&self, doc: DocId, line: u32) -> IdeResult<Option<String>> {
        self.with_doc(doc, |st| Ok(st.doc.line(line)))
    }

    /// Ids of all open documents.
    pub fn open_documents(&self) -> Vec<DocId> {
        self.registry.lock().docs.keys().copied().collect()
    }

    /// Detects the language and UI mode of every open file again (file type
    /// associations changed, a framework's root marker appeared or went). A
    /// document whose language or mode changes is reported as
    /// [`IdeEvent::DocLanguage`]; one whose language changes is also reopened
    /// for the observers, so it moves to the matching language servers and
    /// syntax tree. Returns the changed documents.
    pub fn redetect_languages(&self) -> Vec<DocId> {
        let _operation = self.operations.lock();
        let slots: Vec<(DocId, Slot)> = self.registry.lock().docs.iter().map(|(id, e)| (*id, e.slot.clone())).collect();
        let mut changed = Vec::new();
        for (id, slot) in slots {
            let mut st = slot.lock();
            if st.closed || st.uri.is_some() {
                continue;
            }
            let text = st.doc.text();
            let language = (self.detect_language)(&st.path, text.lines().next());
            let ui_mode = (self.detect_ui_mode)(&st.path, &language);
            if language == st.language && ui_mode == st.ui_mode {
                continue;
            }
            st.ui_mode = ui_mode;
            if language != st.language {
                st.language = language.clone();
                if st.observed {
                    let info = Self::info_with_text(id, &st, text);
                    for o in self.observers() {
                        o.closed(id, &st.path);
                        o.opened(&info);
                    }
                }
            }
            self.sink.emit(IdeEvent::DocLanguage { doc: id, language, ui_mode: st.ui_mode.clone() });
            changed.push(id);
        }
        changed
    }

    /// Changes the line ending used on save; marks the document dirty.
    pub fn set_line_ending(&self, doc: DocId, le: LineEnding) -> IdeResult<()> {
        self.with_doc(doc, |st| {
            if st.doc.line_ending() == le {
                return Ok(());
            }
            if st.read_only {
                return Err(read_only_error(&st.path));
            }
            st.doc.set_line_ending(le);
            st.clean_text = None;
            self.set_dirty(doc, st, true);
            Ok(())
        })
    }

    /// Changes the document's encoding. `reload`: re-decode the file on disk with
    /// it (refused while there are unsaved changes); otherwise convert: the text
    /// is kept and the next save writes it in the new encoding.
    pub fn set_encoding(&self, doc: DocId, encoding: &str, reload: bool) -> IdeResult<DocumentEncoding> {
        self.with_doc(doc, |st| {
            if st.uri.is_some() && !is_untitled(&st.path) {
                return Err(read_only_error(&st.path));
            }
            if reload && st.uri.is_some() {
                return Err(IdeError::invalid("save the file before reloading it with another encoding"));
            }
            ide_vfs::encode("", encoding, false)?;
            if reload {
                if st.dirty {
                    return Err(IdeError::invalid("save or revert the unsaved changes before reloading"));
                }
                let enabled = self.file_defaults().native_to_ascii_for(&st.path);
                let before = Self::encoding_state(st);
                let loaded = Self::load_for_explicit_reload(st, encoding, enabled)?;
                st.native_to_ascii = enabled;
                st.encoding = loaded.encoding.clone();
                st.encoding_chosen = true;
                st.has_bom = loaded.has_bom;
                self.take_disk_text(doc, st, &loaded, before)?;
                return Ok(DocumentEncoding { encoding: st.encoding.clone(), has_bom: st.has_bom });
            }
            if st.read_only {
                return Err(read_only_error(&st.path));
            }
            let utf16 = encoding.starts_with("utf-16");
            let has_bom = utf16 || (st.has_bom && encoding == "utf-8");
            // Fails (with the offending character) when the text is not representable.
            if !st.native_to_ascii {
                ide_vfs::encode(&st.doc.text_for_save(), encoding, has_bom)?;
            }
            st.encoding = encoding.to_owned();
            st.encoding_chosen = true;
            st.has_bom = has_bom;
            st.clean_text = None;
            self.set_dirty(doc, st, true);
            Ok(DocumentEncoding { encoding: st.encoding.clone(), has_bom: st.has_bom })
        })
    }

    /// Whether the encoding the user chose for `doc` is still to reach its file: the text was
    /// converted and not saved. It is then reported by [`Documents::take_saved_encodings`]
    /// once a save has written it.
    pub fn keep_encoding_when_saved(&self, doc: DocId) -> IdeResult<bool> {
        self.with_doc(doc, |st| {
            st.encoding_unsaved = st.dirty;
            Ok(st.dirty)
        })
    }

    /// The files saved in the encoding their text was converted to since
    /// [`Documents::keep_encoding_when_saved`], with that encoding. Each is reported once.
    pub fn take_saved_encodings(&self) -> Vec<(PathBuf, String)> {
        let ids: Vec<DocId> = self.registry.lock().docs.keys().copied().collect();
        let saved = |id| {
            self.with_doc(id, |st| {
                let saved = st.encoding_unsaved && !st.dirty;
                st.encoding_unsaved &= st.dirty;
                Ok(saved.then(|| (st.path.clone(), st.encoding.clone())))
            })
        };
        ids.into_iter().filter_map(|id| saved(id).ok().flatten()).collect()
    }

    /// The encoding, BOM and line ending the editor shows for a document.
    fn encoding_state(st: &DocState) -> (String, bool, LineEnding) {
        (st.encoding.clone(), st.has_bom, st.doc.line_ending())
    }

    /// The editor reads these at open; no reply carries a change made by a reload back, so
    /// tell it when `before` no longer holds.
    fn announce_encoding(&self, doc: DocId, st: &DocState, before: (String, bool, LineEnding)) {
        if before != Self::encoding_state(st) {
            self.sink.emit(IdeEvent::DocEncoding {
                doc,
                encoding: st.encoding.clone(),
                has_bom: st.has_bom,
                line_ending: Some(st.doc.line_ending().name().to_owned()),
            });
        }
    }

    /// Another program can make the file read-only or writable without touching its text or
    /// stamp (`chmod`, a VCS sync). Binary, too large and archive documents stay read-only.
    fn follow_read_only(&self, doc: DocId, st: &mut DocState, meta: &std::fs::Metadata) {
        let read_only = !st.observed || meta.permissions().readonly();
        if read_only != st.read_only {
            st.read_only = read_only;
            self.sink.emit(IdeEvent::DocReadOnly { doc, read_only });
        }
    }

    /// The buffer takes its file's text, just read from disk again, with the line separator found
    /// in it (`.editorconfig`'s when it sets one) and the file's read-only state. `before`: what
    /// the editor shows, for `announce_encoding`.
    fn take_disk_text(
        &self,
        doc: DocId,
        st: &mut DocState,
        loaded: &ide_vfs::LoadedText,
        before: (String, bool, LineEnding),
    ) -> IdeResult<()> {
        let ec_eol = st.editorconfig.as_ref().and_then(|ec| ec.end_of_line);
        // Text without a line break has no separator to find: the buffer keeps its own, which for
        // an empty file came from the settings.
        let found = loaded.text.contains(['\n', '\r']).then(|| LineEnding::detect(&loaded.text));
        if let Some(le) = ec_eol.or(found) {
            st.doc.set_line_ending(le);
        }
        self.replace_locked(doc, st, &loaded.text)?;
        st.synced_from_load(loaded);
        // Reloading is not an edit: the buffer matches the file again.
        self.set_dirty(doc, st, false);
        self.announce_encoding(doc, st, before);
        if let Ok(meta) = std::fs::metadata(&st.path) {
            self.follow_read_only(doc, st, &meta);
        }
        Ok(())
    }

    /// Load Changes from Disk: drops the buffer's unsaved changes and reads its file again in
    /// the buffer's encoding, after the file changed on disk (`IdeEvent::DocDiskConflict`).
    pub fn discard_and_reload(&self, doc: DocId) -> IdeResult<()> {
        self.with_doc(doc, |st| {
            if st.uri.is_some() || st.binary {
                return Err(IdeError::invalid("only a file's text can be reloaded from disk"));
            }
            let loaded = Self::load_for_explicit_reload(st, &st.encoding, st.native_to_ascii)?;
            if let Some(stamp) = st.changed_on_disk() {
                st.adopt_external(stamp);
            }
            let before = Self::encoding_state(st);
            st.has_bom = loaded.has_bom;
            st.encoding_unsaved = false;
            self.take_disk_text(doc, st, &loaded, before)
        })
    }

    /// The URI of a virtual document, or `None` for a file-backed one.
    pub fn virtual_uri(&self, doc: DocId) -> IdeResult<Option<String>> {
        self.with_doc(doc, |st| Ok(st.uri.clone()))
    }

    /// Whether this is an untitled (new-file) buffer: editable, no file behind
    /// it until [`Documents::save_as`].
    pub fn is_untitled(&self, doc: DocId) -> IdeResult<bool> {
        self.with_doc(doc, |st| Ok(is_untitled(&st.path)))
    }

    /// The open untitled buffers: `(key, text, dirty)` — they belong to the
    /// window rather than a project, and [`Documents::restore_untitled_buffer`]
    /// carries them into a project's fresh document registry.
    pub fn untitled_buffers(&self) -> Vec<(String, String, bool)> {
        let slots: Vec<Slot> = self.registry.lock().docs.values().map(|e| e.slot.clone()).collect();
        let mut out = Vec::new();
        for slot in slots {
            let st = slot.lock();
            if !st.closed && is_untitled(&st.path) {
                out.push((st.path.to_string_lossy().into_owned(), st.doc.text(), st.dirty));
            }
        }
        out
    }

    /// Recreates an untitled buffer carried over from the window's previous
    /// project: same key, same text, same dirty flag.
    pub fn restore_untitled_buffer(&self, key: &str, text: &str, dirty: bool) -> IdeResult<()> {
        let info = self.open_untitled(Some(key))?;
        if info.text != text {
            self.replace_all(info.id, text)?;
        }
        // `replace_all` marks the buffer dirty; the carried flag is authoritative.
        self.with_doc(info.id, |st| {
            self.set_dirty(info.id, st, dirty);
            Ok(())
        })?;
        Ok(())
    }

    /// Re-decoded content of a virtual document ("Reload with Encoding"):
    /// replaces the text and the encoding label, keeping the document
    /// read-only and clean. The caller re-reads the origin (archive entry,
    /// language server, Git blob) with the chosen encoding first.
    pub fn replace_virtual(
        &self,
        doc: DocId,
        text: &str,
        encoding: &str,
        has_bom: bool,
    ) -> IdeResult<DocumentEncoding> {
        self.with_doc(doc, |st| {
            if st.uri.is_none() {
                return Err(IdeError::invalid("not a virtual document"));
            }
            ide_vfs::encode("", encoding, false)?;
            st.doc.set_line_ending(LineEnding::detect(text));
            self.replace_locked(doc, st, text)?;
            st.encoding = encoding.to_owned();
            st.has_bom = has_bom;
            // Reloading is not an edit: the buffer matches its source again.
            self.set_dirty(doc, st, false);
            Ok(DocumentEncoding { encoding: st.encoding.clone(), has_bom: st.has_bom })
        })
    }

    /// Adds or removes the BOM on a UTF-8 document; the change is written on save.
    pub fn set_bom(&self, doc: DocId, has_bom: bool) -> IdeResult<DocumentEncoding> {
        self.with_doc(doc, |st| {
            if st.read_only || (st.uri.is_some() && !is_untitled(&st.path)) {
                return Err(read_only_error(&st.path));
            }
            if st.encoding != "utf-8" || st.native_to_ascii {
                return Err(IdeError::invalid("the BOM can only be changed for UTF-8 documents"));
            }
            if st.has_bom != has_bom {
                st.has_bom = has_bom;
                st.clean_text = None;
                self.set_dirty(doc, st, true);
            }
            Ok(DocumentEncoding { encoding: st.encoding.clone(), has_bom: st.has_bom })
        })
    }

    /// Re-checks open file buffers, including files outside the watched roots.
    /// Call from a blocking worker; unchanged files only need their metadata.
    pub fn sync_from_disk(&self) {
        self.sync_open_documents(false, |_| true);
    }

    /// Refreshes clean buffers after an IDE operation rewrites files. Such an
    /// operation can preserve both file length and the timestamp's millisecond.
    /// The open document's selected codec is retained.
    pub fn sync_after_disk_change(&self) {
        self.sync_open_documents(true, |_| true);
    }

    /// Whether any open disk-backed text document is outside `is_watched`.
    /// In-memory check only: locks the registry, never individual document slots or disk.
    pub fn has_unwatched_documents(&self, is_watched: impl Fn(&Path) -> bool) -> bool {
        self.registry
            .lock()
            .docs
            .values()
            .filter_map(|entry| entry.syncable_path.as_deref())
            .any(|path| !is_watched(path))
    }

    /// Checks only open files not covered by a document watcher, for example
    /// dependency sources or generated files in excluded build folders.
    pub fn sync_unwatched_from_disk(&self, is_watched: impl Fn(&Path) -> bool) {
        self.sync_open_documents(false, |path| !is_watched(path));
    }

    fn sync_open_documents(&self, force_clean: bool, include: impl Fn(&Path) -> bool) {
        let slots: Vec<Slot> = self.registry.lock().docs.values().map(|e| e.slot.clone()).collect();
        let paths: Vec<PathBuf> = slots
            .iter()
            .filter_map(|slot| {
                let st = slot.lock();
                (!st.closed && st.uri.is_none() && !st.binary && !ide_vfs::is_archive_path(&st.path))
                    .then(|| st.path.clone())
            })
            .filter(|path| include(path))
            .collect();
        self.reload_from_disk(&paths, force_clean, true);
    }

    /// Re-reads the document from disk and replaces its text (minimal diff).
    /// `codec` re-reads in that encoding (the document's selected one, or the UTF-8
    /// Paste and Restore wrote) instead of re-detecting it. `false`: the file is no longer text
    /// (binary), and the buffer, its baseline and its conflict were left as they were.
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
        if st.binary {
            // A binary placeholder holds no text: only its disk state follows the file.
            st.disk_mtime = loaded.mtime_ms;
            st.disk_len = disk_len(&st.path);
            st.disk_hash = loaded.content_hash;
            return Ok(true);
        }
        if loaded.binary
            || st.utf16_reload_issue(&loaded).is_some()
            || utf16_binary(st, &loaded)
            || turned_binary(st, &loaded)?
        {
            // The text buffer cannot show this file: keep it, its baseline and its conflict, so
            // nothing treats the buffer as matching the disk and autosave writes over it.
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

    /// Re-reads from disk after an external change. Clean documents reload
    /// silently; dirty ones are left alone and reported via `IdeEvent::DocDiskConflict`.
    /// Changes matching our own last save are ignored.
    pub fn on_disk_changed(&self, paths: &[PathBuf]) {
        self.reload_from_disk(paths, false, false);
    }

    /// `dedup`: blind scans skip files whose `(mtime, length)` stamp still matches.
    fn reload_from_disk(&self, paths: &[PathBuf], force_clean: bool, dedup: bool) {
        for path in paths {
            let Some(id) = self.by_path(path) else { continue };
            let result = self.with_doc(id, |st| {
                if st.uri.is_some() || st.binary || ide_vfs::is_archive_path(&st.path) {
                    return Ok(());
                }
                let Ok(meta) = std::fs::metadata(&st.path) else { return Ok(()) };
                // Before the stamp checks below: a permission change alone does not move it.
                self.follow_read_only(id, st, &meta);
                let mtime = ide_vfs::mtime_ms(&meta);
                let unchanged = mtime == st.disk_mtime && meta.len() == st.disk_len;
                // Blind scans trust the stamp. OS events are authoritative, but they also
                // echo our own saves: a clean document whose stamp matches is re-checked by
                // bytes — an external write that preserved both length and mtime differs
                // from what saving this buffer would write, our own save's echo does not.
                // Native-to-ascii properties documents keep the stamp dedup: their disk bytes
                // legitimately differ from the buffer text. Dirty documents compare the file's
                // bytes with the ones they are based on, and warn once per disk state.
                if unchanged
                    && (!force_clean || st.dirty)
                    && (dedup
                        || st.native_to_ascii
                        || ide_vfs::encode(&st.doc.text_for_save(), &st.encoding, st.has_bom)
                            .map(|bytes| bytes == std::fs::read(&st.path).unwrap_or_default())
                            .unwrap_or(true))
                {
                    return Ok(());
                }
                if st.dirty {
                    // The disk state the buffer is based on stays: autosave must not overwrite this.
                    self.check_disk_conflict(id, st);
                    return Ok(());
                }
                // Keep the text, and report the change so autosave leaves the binary file alone.
                if !self.reload_locked(id, st, force_clean.then(|| st.encoding.clone()))? {
                    self.report_disk_change(id, st);
                }
                Ok(())
            });
            if let Err(e) = result {
                tracing::warn!("reload {}: {e}", path.display());
            }
        }
    }
}

/// The first line of a file, read no further than a hashbang needs; `None` when it can't be read.
fn first_line_on_disk(path: &Path) -> Option<String> {
    use std::io::{BufRead, Read};
    let mut line = String::new();
    std::io::BufReader::new(std::fs::File::open(path).ok()?.take(1024)).read_line(&mut line).ok()?;
    Some(line)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// The baseline is the hash of the bytes the buffer was decoded from, not of a second
    /// read: this kernel file holds different bytes on every read.
    #[test]
    fn open_hashes_the_bytes_it_decoded() {
        let docs = Documents::new(Arc::new(|_| {}), Box::new(|_, _| LanguageId::plain_text()));
        let path = Path::new("/proc/sys/kernel/random/uuid");
        let id = docs.open(path).unwrap().id;
        docs.with_doc(id, |st| {
            assert_eq!(st.disk_hash, Some(blake3::hash(st.doc.text().as_bytes())));
            Ok(())
        })
        .unwrap();
    }
}
