//! Java project queries and class-file navigation for servers other than jdtls.

use crate::jdtls::{JavaClasspath, SERVER as JDTLS};
use crate::library_source;
use crate::server::Server;
use crate::types::LibrarySourceOrigin;
use crate::{ErrorKind, LspManager, Target, uri};
use ide_core::{CancellationToken, IdeError, IdeResult, LanguageId, Location, Pos};
use serde_json::{Value, json};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// `{ uri, scope: "runtime" | "test" }` → `{ projectRoot, classPaths, modulePaths, jdkHome }`.
const CLASSPATH: &str = "java-analyzer/projectClasspath";
const CLASS_FILE: &str = "java-analyzer/classFile";
pub(crate) const SOURCE_ORIGIN: &str = "java-analyzer/sourceOrigin";
const ATTACH_SOURCES: &str = "java-analyzer/attachSources";
/// Asked when opening or listing cached library files.
const ORIGIN_TIMEOUT: Duration = Duration::from_secs(5);
const ATTACH_TIMEOUT: Duration = Duration::from_secs(30);
/// Waiting for the server to start and import the project.
const READY_TIMEOUT: Duration = Duration::from_secs(120);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Classpath and JDK of a module, as a Java language server other than jdtls computes them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ServerClasspath {
    pub classpath: JavaClasspath,
    pub jdk_home: Option<PathBuf>,
}

/// Result of attempting to attach sources for a materialized java-analyzer stub.
pub struct JavaAttachOutcome {
    pub location: IdeResult<Option<Location>>,
    /// Whether at least one `java-analyzer/attachSources` request was dispatched to a server.
    /// Once dispatched, open documents must be synced from disk even on cancel, error, or unverified origin.
    pub attach_sent: bool,
}

impl LspManager {
    /// Whether `java-analyzer/attachSources` supports attaching a sources archive for `origin`.
    /// JDK archives (`rt.jar`, `lib/modules`, `ct.sym`, `src.zip`) are managed separately by the
    /// server and do not support `attachSources`.
    pub fn can_attach_java_origin(origin: &LibrarySourceOrigin) -> bool {
        origin.decompiled
            && !is_jdk_archive(&origin.archive)
            && !origin.binary_archive.as_deref().is_some_and(is_jdk_archive)
    }
    /// Whether jdtls serves the Java files of `path`. Without it, launches build with the
    /// build tool and take the classpath from [`Self::java_server_classpath`] or the build model.
    pub fn java_served_by_jdtls(&self, path: &Path) -> bool {
        self.servers_for(&LanguageId::new("java"), path).iter().any(|s| s.name == JDTLS && !s.gave_up())
    }

    /// The java-analyzer executable among the Java servers of `path`, whatever the server is
    /// named in settings: its `dap` subcommand debugs modules jdtls doesn't serve.
    pub fn java_analyzer_binary(&self, path: &Path) -> Option<PathBuf> {
        self.servers_for(&LanguageId::new("java"), path).into_iter().find_map(|s| {
            let binary = binary(&s);
            is_java_analyzer(&binary).then_some(binary)
        })
    }

    /// Resolve a compiled class to the document that the project's Java server opens.
    /// The internal name is only read for disk classes handled by a server other than jdtls.
    pub async fn java_class_file(
        &self,
        path: &Path,
        archive: Option<(PathBuf, String)>,
        internal_name: impl Future<Output = IdeResult<String>>,
    ) -> IdeResult<String> {
        if self.java_served_by_jdtls(&self.project_root) {
            let result = self.jdtls_class_file(path, archive.clone()).await;
            // Starting jdtls can expose a configured fallback.
            if result.is_ok() || self.java_served_by_jdtls(&self.project_root) {
                return result;
            }
        }
        // Use the workspace's server for archives, which can live outside the project.
        let route = if archive.is_some() { &self.project_root } else { path };
        let servers: Vec<_> = self
            .servers_for(&LanguageId::new("java"), route)
            .into_iter()
            .filter(|s| s.name != JDTLS && !s.gave_up())
            .collect();
        if servers.is_empty() {
            return self.jdtls_class_file(path, archive).await;
        }
        for server in &servers {
            self.ensure_started(server);
            let Some(run) = server.wait_ready(READY_TIMEOUT).await else { continue };
            if run.caps.read().raw["experimental"][CLASS_FILE] != true {
                continue;
            }
            let params = match archive {
                Some((jar, entry)) => json!({ "archive": uri::path_to_uri_string(&jar), "entry": entry }),
                None => disk_class_params(path, &internal_name.await?),
            };
            let target = Target::new(server.clone(), run);
            let result: Option<ClassFileDocument> =
                self.call(&target, CLASS_FILE, params, None, REQUEST_TIMEOUT).await?;
            let doc = result
                .ok_or_else(|| IdeError::not_found(format!("{} could not resolve {}", server.name, path.display())))?;
            // Go-to-definition also opens these materialized file URIs as ordinary editor paths.
            return uri::uri_to_path(&doc.uri)
                .map(|path| path.to_string_lossy().into_owned())
                .ok_or_else(|| IdeError::new(ErrorKind::Protocol, format!("{CLASS_FILE}: expected a file URI")));
        }
        Err(crate::unsupported(&servers, "Java class-file resolution"))
    }

    /// The archive entry behind a library file that a running java-analyzer materialized in its
    /// cache. `None` when no running server advertises the request or the file isn't in its cache.
    pub async fn java_source_origin(&self, path: &Path) -> IdeResult<Option<LibrarySourceOrigin>> {
        self.java_source_origin_cancellable(path, None).await
    }

    async fn java_source_origin_cancellable(
        &self,
        path: &Path,
        cancel: Option<&CancellationToken>,
    ) -> IdeResult<Option<LibrarySourceOrigin>> {
        // The cache lies outside every server's root: ask the running instances that advertise
        // the request, without routing (which may create an instance for the path).
        let running: Vec<_> = self
            .servers
            .lock()
            .iter()
            .filter_map(|s| s.running().map(|run| (s.clone(), run)))
            .filter(|(_, run)| run.caps.read().raw["experimental"][SOURCE_ORIGIN] == true)
            .collect();
        for (server, run) in running {
            if cancel.is_some_and(CancellationToken::is_cancelled) {
                return Err(IdeError::cancelled());
            }
            let target = Target::new(server, run);
            match self.java_source_origin_on(&target, path, cancel).await {
                Ok(Some(origin)) => return Ok(Some(origin)),
                Ok(None) => continue,
                Err(_) if cancel.is_some_and(CancellationToken::is_cancelled) => return Err(IdeError::cancelled()),
                Err(e) => {
                    tracing::debug!(server = target.server.name, "{SOURCE_ORIGIN}: {e}");
                    continue;
                }
            }
        }
        Ok(None)
    }

    pub(crate) async fn java_source_origin_on(
        &self,
        target: &Target,
        path: &Path,
        cancel: Option<&CancellationToken>,
    ) -> IdeResult<Option<LibrarySourceOrigin>> {
        let params = json!({ "uri": uri::path_to_uri_string(path) });
        let Some(origin) =
            self.call::<_, Option<RawSourceOrigin>>(target, SOURCE_ORIGIN, params, cancel, ORIGIN_TIMEOUT).await?
        else {
            return Ok(None);
        };
        let file = |u: &str| {
            uri::uri_to_path(u).map(|p| p.to_string_lossy().into_owned()).ok_or_else(|| {
                IdeError::new(ErrorKind::Protocol, format!("{SOURCE_ORIGIN}: expected a file URI, got {u}"))
            })
        };
        Ok(Some(LibrarySourceOrigin {
            archive: file(&origin.archive)?,
            entry: origin.entry,
            binary_archive: origin.binary_archive.as_deref().map(file).transpose()?,
            decompiled: origin.decompiled,
        }))
    }

    /// Whether any running Java server advertises `java-analyzer/attachSources`.
    pub fn java_can_attach_sources(&self) -> bool {
        self.servers
            .lock()
            .iter()
            .filter_map(|s| s.running())
            .any(|run| run.caps.read().raw["experimental"][ATTACH_SOURCES] == true)
    }

    /// Attaches a sources archive to `archive` on running servers advertising `java-analyzer/attachSources`.
    /// Replaces materialized stubs for `archive` in place on disk.
    pub async fn java_attach_sources(
        &self,
        archive: &Path,
        sources: Option<&Path>,
        cancel: &CancellationToken,
    ) -> IdeResult<Option<PathBuf>> {
        let mut attach_sent = false;
        self.java_attach_sources_tracked(archive, sources, cancel, &mut attach_sent).await
    }

    async fn java_attach_sources_tracked(
        &self,
        archive: &Path,
        sources: Option<&Path>,
        cancel: &CancellationToken,
        attach_sent: &mut bool,
    ) -> IdeResult<Option<PathBuf>> {
        let running: Vec<_> = self
            .servers
            .lock()
            .iter()
            .filter_map(|s| s.running().map(|run| (s.clone(), run)))
            .filter(|(_, run)| run.caps.read().raw["experimental"][ATTACH_SOURCES] == true)
            .collect();
        if running.is_empty() {
            return Err(IdeError::unavailable("Java language server does not support attaching library sources"));
        }
        let mut attached_sources: Option<PathBuf> = None;
        for (server, run) in running {
            if cancel.is_cancelled() {
                return Err(IdeError::cancelled());
            }
            let target = Target::new(server, run);
            let mut params = json!({ "archive": uri::path_to_uri_string(archive) });
            if let Some(sources) = sources {
                params["sources"] = json!(uri::path_to_uri_string(sources));
            }
            *attach_sent = true;
            let result: RawAttachSourcesResult =
                self.call(&target, ATTACH_SOURCES, params, Some(cancel), ATTACH_TIMEOUT).await?;
            if result.attached {
                let path =
                    result.sources.as_deref().and_then(uri::uri_to_path).or_else(|| sources.map(Path::to_path_buf));
                if attached_sources.is_none() {
                    attached_sources = path;
                }
            }
        }
        Ok(attached_sources)
    }

    /// Attaches `sources` to the binary `archive` behind a materialized stub at `path` and locates
    /// the declaration under `pos` in the replaced file.
    ///
    /// Verifies that `sources` contains a readable `.java` entry for `entry` before calling
    /// `java-analyzer/attachSources` (avoiding mutating the JAR's attachment on a wrong archive),
    /// and requires `java-analyzer/sourceOrigin` to confirm `decompiled == false` before reporting
    /// success. Returns [`JavaAttachOutcome::attach_sent`] so callers can resync open documents
    /// from disk whenever `attachSources` was dispatched, even after cancellation or failure.
    pub async fn java_attach_sources_location(
        &self,
        path: &Path,
        archive: &Path,
        entry: &str,
        sources: PathBuf,
        pos: Pos,
        cancel: &CancellationToken,
    ) -> JavaAttachOutcome {
        let name = tokio::fs::read_to_string(path).await.ok().and_then(|text| {
            text.lines()
                .nth(pos.line as usize)
                .and_then(|line| library_source::identifier_at(line, pos.col))
                .map(str::to_owned)
        });
        if cancel.is_cancelled() {
            return JavaAttachOutcome { location: Err(IdeError::cancelled()), attach_sent: false };
        }
        let sources_check = sources.clone();
        let entry_check = entry.to_owned();
        let has_source = match tokio::task::spawn_blocking(move || {
            library_source::has_java_source_in_archive(&sources_check, &entry_check)
        })
        .await
        {
            Ok(has) => has,
            Err(e) => {
                return JavaAttachOutcome { location: Err(IdeError::internal(e.to_string())), attach_sent: false };
            }
        };
        if cancel.is_cancelled() {
            return JavaAttachOutcome { location: Err(IdeError::cancelled()), attach_sent: false };
        }
        if !has_source {
            return JavaAttachOutcome { location: Ok(None), attach_sent: false };
        }
        let mut attach_sent = false;
        let attached = match self.java_attach_sources_tracked(archive, Some(&sources), cancel, &mut attach_sent).await {
            Ok(attached) => attached,
            Err(e) => return JavaAttachOutcome { location: Err(e), attach_sent },
        };
        if attached.is_none() {
            return JavaAttachOutcome { location: Ok(None), attach_sent };
        }
        if cancel.is_cancelled() {
            return JavaAttachOutcome { location: Err(IdeError::cancelled()), attach_sent };
        }
        // Require positive confirmation that the stub was replaced (`decompiled == false`);
        // a timed-out / null origin or `decompiled == true` must not be reported as success.
        match self.java_source_origin_cancellable(path, Some(cancel)).await {
            Ok(Some(origin)) if !origin.decompiled => {}
            Ok(_) => return JavaAttachOutcome { location: Ok(None), attach_sent },
            Err(e) => return JavaAttachOutcome { location: Err(e), attach_sent },
        }
        let text = tokio::fs::read_to_string(path).await.unwrap_or_default();
        let range = name.as_deref().map(|n| library_source::declaration_range(&text, n)).unwrap_or_default();
        JavaAttachOutcome {
            location: Ok(Some(Location { path: path.to_path_buf().into(), uri: None, range })),
            attach_sent,
        }
    }

    /// Runtime (`test == false`) or test classpath of the module at `path` from the first
    /// Java server other than jdtls. `None` when there is none or it doesn't support the query.
    pub async fn java_server_classpath(
        &self,
        path: &Path,
        test: bool,
        cancel: &CancellationToken,
    ) -> IdeResult<Option<ServerClasspath>> {
        let Some(server) =
            self.servers_for(&LanguageId::new("java"), path).into_iter().find(|s| s.name != JDTLS && !s.gave_up())
        else {
            return Ok(None);
        };
        self.ensure_started(&server);
        let Some(run) = crate::jdtls::cancellable_wait(cancel, server.wait_ready(READY_TIMEOUT)).await? else {
            tracing::debug!(server = server.name, "Java server not ready; no classpath from it");
            return Ok(None);
        };
        let params = json!({
            "uri": crate::uri::path_to_uri_string(path),
            "scope": if test { "test" } else { "runtime" },
        });
        let request = run.peer.request::<Value, Value>(CLASSPATH, params, Some(cancel.clone()));
        match tokio::time::timeout(REQUEST_TIMEOUT, request).await {
            Ok(Ok(v)) => Ok(parse(&v)),
            Ok(Err(ide_jsonrpc::RpcError::Server { code: ide_jsonrpc::codes::METHOD_NOT_FOUND, .. })) => Ok(None),
            Ok(Err(e)) if cancel.is_cancelled() => {
                tracing::debug!("{CLASSPATH}: {e}");
                Err(IdeError::cancelled())
            }
            Ok(Err(e)) => Err(crate::rpc_err(&server.name, CLASSPATH, e)),
            Err(_) => Err(IdeError::unavailable(format!(
                "{}: {CLASSPATH} timed out after {} s",
                server.name,
                REQUEST_TIMEOUT.as_secs()
            ))),
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSourceOrigin {
    archive: String,
    entry: String,
    binary_archive: Option<String>,
    #[serde(default)]
    decompiled: bool,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawAttachSourcesResult {
    attached: bool,
    sources: Option<String>,
}

#[derive(serde::Deserialize)]
struct ClassFileDocument {
    uri: String,
}

fn disk_class_params(path: &Path, name: &str) -> Value {
    let entry = format!("{name}.class");
    // Supplying the output directory disambiguates classes with the same name in different modules.
    if path.ends_with(&entry)
        && let Some(output) = path.ancestors().nth(Path::new(&entry).components().count())
        && !output.as_os_str().is_empty()
    {
        json!({ "archive": uri::path_to_uri_string(output), "entry": entry })
    } else {
        json!({ "binaryName": name.replace('/', ".") })
    }
}

/// `None` for a `null` answer (the server has no module for the path).
fn parse(v: &Value) -> Option<ServerClasspath> {
    if v.is_null() {
        return None;
    }
    let strings = |key: &str| -> Vec<String> {
        v.get(key)
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default()
    };
    let path = |key: &str| v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(PathBuf::from);
    Some(ServerClasspath {
        classpath: JavaClasspath {
            project_root: path("projectRoot").map(Into::into),
            class_paths: strings("classPaths"),
            module_paths: strings("modulePaths"),
        },
        jdk_home: path("jdkHome"),
    })
}

fn binary(server: &Server) -> PathBuf {
    server.resolved_binary.read().clone().unwrap_or_else(|| server.effective_config().command.into())
}

/// Whether the server tells when it imported the project. java-analyzer, which a user may
/// configure under jdtls' name, does not.
pub(crate) fn reports_import(server: &Server) -> bool {
    server.name == JDTLS && !is_java_analyzer(&binary(server))
}

/// `java-analyzer` or `java-analyzer.exe`, wherever it is installed.
fn is_java_analyzer(binary: &Path) -> bool {
    binary.file_stem().is_some_and(|stem| stem == "java-analyzer")
}

/// Whether `path` names a JDK archive (`rt.jar`, `lib/modules`, `ct.sym`, `src.zip`).
/// `java-analyzer/attachSources` only updates library dependencies, not JDK sources.
fn is_jdk_archive(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    let lower = normalized.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(lower.as_str());
    matches!(name, "rt.jar" | "ct.sym" | "src.zip") || lower == "lib/modules" || lower.ends_with("/lib/modules")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::Conn;
    use ide_core::event::ServerStatus;
    use ide_language::LanguageRegistry;
    use std::sync::Arc;

    #[test]
    fn missing_jdtls_leaves_java_analyzer_to_serve_the_module() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let manager =
            LspManager::new(root.to_path_buf(), Arc::new(LanguageRegistry::load(None).unwrap()), Arc::new(|_| {}));
        assert!(manager.java_served_by_jdtls(root));
        assert!(manager.java_analyzer_binary(root).is_none());

        let jdtls = manager.servers_for(&LanguageId::new("java"), root).into_iter().find(|s| s.name == JDTLS).unwrap();
        let generation = jdtls.begin_start().unwrap();
        assert!(jdtls.fail_start(generation, Conn::Missing, manager.sink(), ServerStatus::Missing, None));

        assert!(!manager.java_served_by_jdtls(root));
        assert_eq!(manager.java_analyzer_binary(root).as_deref(), Some(Path::new("java-analyzer")));
    }

    #[test]
    fn recognises_java_analyzer_by_its_executable() {
        assert!(is_java_analyzer(Path::new("/src/java-analyzer/target/release/java-analyzer")));
        assert!(is_java_analyzer(Path::new("java-analyzer")));
        assert!(is_java_analyzer(Path::new("/tools/java-analyzer.exe")));
        assert!(!is_java_analyzer(Path::new("/opt/jdtls/bin/jdtls")));
        assert!(!is_java_analyzer(Path::new("/opt/java-analyzer/bin/start.sh")));
    }

    /// Nothing waits for the import of a server that never reports it.
    #[test]
    fn java_analyzer_under_jdtls_name_is_not_waited_for() {
        let server = |name: &str, command: &str| {
            let config = toml::from_str(&format!("name = \"{name}\"\ncommand = \"{command}\"")).unwrap();
            Server::new(config, PathBuf::from("/p"), LanguageId::new("java"))
        };
        assert!(reports_import(&server("jdtls", "jdtls")));
        assert!(!reports_import(&server("jdtls", "/tools/java-analyzer")));
        assert!(!reports_import(&server("java-analyzer", "java-analyzer")));
    }

    #[test]
    fn parses_a_classpath_answer() {
        let v = json!({
            "projectRoot": "/p/app",
            "classPaths": ["/p/app/target/classes", "/m2/a.jar"],
            "modulePaths": [],
            "outputDirs": ["/p/app/target/classes"],
            "jdkHome": "/jdk",
            "languageLevel": 17,
        });
        let cp = parse(&v).unwrap();
        assert_eq!(cp.classpath.class_paths, ["/p/app/target/classes", "/m2/a.jar"]);
        assert!(cp.classpath.module_paths.is_empty());
        assert_eq!(cp.classpath.project_root, Some(PathBuf::from("/p/app").into()));
        assert_eq!(cp.jdk_home, Some(PathBuf::from("/jdk")));
    }

    #[test]
    fn a_null_answer_has_no_classpath() {
        assert_eq!(parse(&Value::Null), None);
        assert_eq!(parse(&json!({ "classPaths": [], "jdkHome": "" })).unwrap().jdk_home, None);
    }

    #[test]
    fn rejects_jdk_archives_for_source_attachment() {
        let stub = |archive: &str, binary_archive: Option<&str>, decompiled: bool| LibrarySourceOrigin {
            archive: archive.into(),
            entry: "java/lang/String.class".into(),
            binary_archive: binary_archive.map(Into::into),
            decompiled,
        };
        assert!(LspManager::can_attach_java_origin(&stub("/m2/demo-1.0.jar", None, true)));
        assert!(LspManager::can_attach_java_origin(&stub("/libs/classes", None, true)));
        assert!(!LspManager::can_attach_java_origin(&stub("/m2/demo-1.0.jar", None, false)));
        for jdk in [
            "/jdk8/jre/lib/rt.jar",
            r"C:\Program Files\Java\jdk8\jre\lib\rt.jar",
            "/jdk21/lib/modules",
            r"C:\jdk21\lib\modules",
            "/jdk21/lib/ct.sym",
            "/jdk8/src.zip",
            "/jdk21/lib/src.zip",
        ] {
            assert!(!LspManager::can_attach_java_origin(&stub(jdk, None, true)), "{jdk}");
            assert!(!LspManager::can_attach_java_origin(&stub("/m2/wrapper.jar", Some(jdk), true)), "binary {jdk}");
        }
    }

    #[test]
    fn deserializes_library_source_origin_without_decompiled_as_false() {
        let parsed: LibrarySourceOrigin = serde_json::from_value(json!({
            "archive": "/m2/demo-1.0-sources.jar",
            "entry": "org/demo/Util.java",
            "binaryArchive": "/m2/demo-1.0.jar",
        }))
        .unwrap();
        assert!(!parsed.decompiled);
    }
}
