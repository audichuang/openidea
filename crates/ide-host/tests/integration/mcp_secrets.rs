//! Values of the user's MCP servers' environment variables and HTTP headers live in the
//! credential store; `settings.toml` keeps only their names. A project's own servers keep
//! their values in the project's file, where the project shares them; Local History keeps
//! that file's revisions like any other project file's.

use crate::common;

use ide_agent::{McpKeyValue, McpScope, McpServer, McpServerInput};
use ide_core::settings::McpTransport;
use ide_core::{IdeEvent, SharedSink};
use ide_host::{Host, HostConfig};
use ide_ssh::secrets::testing::{files_containing, use_memory_store};
use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const VALUE: &str = "mcp-value-0f3c9a";

type Events = Arc<Mutex<Vec<IdeEvent>>>;

fn host(dir: &Path) -> Arc<Host> {
    host_with_events(dir).0
}

/// A host and every event it has emitted since it started.
fn host_with_events(dir: &Path) -> (Arc<Host>, Events) {
    let events = Events::default();
    let seen = events.clone();
    let sink: SharedSink = Arc::new(move |e| seen.lock().push(e));
    let host = Host::new(HostConfig { sink_for: Box::new(move |_| sink.clone()), ..common::host_config(dir) });
    (Arc::new(host), events)
}

fn project(tmp: &tempfile::TempDir) -> PathBuf {
    let root = ide_core::canonicalize(tmp.path()).unwrap().join("project");
    std::fs::create_dir_all(root.join(".openidea")).unwrap();
    root
}

fn open(host: &Host, root: &Path) {
    host.trust.decide(root, true, false).unwrap();
    host.open_project("main", root).unwrap();
}

fn header(servers: &[McpServer], id: &str) -> String {
    let server = servers.iter().find(|s| s.id == id).unwrap_or_else(|| panic!("{id} in {servers:?}"));
    server.headers.iter().find(|h| h.name == "Authorization").map(|h| h.value.clone()).unwrap_or_default()
}

fn input(name: &str, scope: McpScope) -> McpServerInput {
    McpServerInput {
        id: None,
        name: name.into(),
        scope,
        transport: McpTransport::Http,
        enabled: true,
        command: None,
        args: vec![],
        env: vec![],
        url: Some("https://mcp.example/v1".into()),
        headers: vec![McpKeyValue { name: "Authorization".into(), value: format!("Bearer {VALUE}") }],
        agents: vec![],
        registry_name: None,
        registry_url: None,
    }
}

/// fork (#307): Local History never records the project's settings file, so no revision may hold
/// its values. Waits for the watcher to report `file` among the events after the first `skip`,
/// then for Local History to record a marker written after that, and checks the settings file
/// has no revisions; returns them (none). The watcher thread emits `FsChanged` and then hands
/// the same batch to Local History, one batch at a time, so the marker's batch is recorded only
/// after the settings file's batch was offered in full.
async fn recorded_revisions(host: &Host, events: &Events, skip: usize, file: &Path) -> Vec<String> {
    let history = host.project("main").unwrap().history.clone();
    let reported = || {
        events.lock().iter().skip(skip).any(|e| {
            matches!(e, IdeEvent::FsChanged { created, modified, .. }
                if created.iter().chain(modified).any(|p| p.0 == file))
        })
    };
    tokio::time::timeout(Duration::from_secs(30), async {
        while !reported() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the watcher reports the project's settings file");
    let marker = file.parent().unwrap().parent().unwrap().join("recorded-after.txt");
    std::fs::write(&marker, "marker\n").unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        while history.list(&marker).unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Local History records a file written after the project's settings file");
    let entries = history.list(file).unwrap();
    assert!(entries.is_empty(), "Local History recorded the project's settings file: {entries:?}");
    Vec::new()
}

/// The files under `dir`, which has the app's config and data and the project, that hold the
/// value, other than the Local History blobs in `revisions`.
fn files_with_value(dir: &Path, revisions: &[String]) -> Vec<PathBuf> {
    let is_revision = |path: &Path| {
        path.starts_with(dir.join("data/history"))
            && revisions.iter().any(|id| path.file_name().unwrap() == id.as_str())
    };
    files_containing(dir, VALUE).into_iter().filter(|path| !is_revision(path)).collect()
}

const SERVER_WITH_VALUE: &str = r#"
[agents.mcpServers.remote]
transport = "http"
enabled = true
url = "https://mcp.example/v1"
headers = { Authorization = "Bearer mcp-value-0f3c9a" }
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn user_server_values_stay_out_of_the_user_settings() {
    use_memory_store();
    let tmp = tempfile::tempdir().unwrap();
    let root = project(&tmp);
    let (host, events) = host_with_events(tmp.path());
    open(&host, &root);
    for (name, scope) in [("user-server", McpScope::User), ("repo-server", McpScope::Workspace)] {
        ide_host::ops::agent::agent_mcp_save(&host, "main", input(name, scope)).await.unwrap();
    }
    let revisions = recorded_revisions(&host, &events, 0, &root.join(".openidea/settings.toml")).await;
    host.close_project("main");

    // Only the project's own file and its Local History hold a value; nothing else in the
    // user's config or data does.
    let found = files_with_value(tmp.path(), &revisions);
    assert!(found.len() == 1 && found[0].ends_with(Path::new(".openidea/settings.toml")), "{found:?}");

    let host = self::host(tmp.path());
    open(&host, &root);
    let servers = ide_host::ops::agent::agent_mcp_list(&host, "main").await.unwrap();
    assert_eq!(header(&servers, "user::user-server"), format!("Bearer {VALUE}"));
    assert_eq!(header(&servers, "workspace::repo-server"), format!("Bearer {VALUE}"));
    host.close_project("main");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn values_in_user_settings_move_to_the_credential_store() {
    use_memory_store();
    let tmp = tempfile::tempdir().unwrap();
    let root = project(&tmp);
    std::fs::create_dir_all(tmp.path().join("config")).unwrap();
    let saved = SERVER_WITH_VALUE.replace("Authorization =", "X-Saved = \"\", Authorization =");
    std::fs::write(tmp.path().join("config/settings.toml"), saved).unwrap();
    ide_host::agent_secrets::AgentSecrets::new(&tmp.path().join("data"))
        .set("mcp/user/remote/header/X-Saved", "saved-earlier")
        .unwrap();
    let host = host(tmp.path());
    assert_eq!(files_containing(tmp.path(), VALUE), Vec::<PathBuf>::new());
    open(&host, &root);
    let servers = ide_host::ops::agent::agent_mcp_list(&host, "main").await.unwrap();
    assert_eq!(header(&servers, "user::remote"), format!("Bearer {VALUE}"));
    let remote = servers.iter().find(|s| s.id == "user::remote").unwrap();
    assert!(remote.headers.iter().any(|h| h.name == "X-Saved" && h.value == "saved-earlier"), "{remote:?}");
    host.close_project("main");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_projects_own_values_stay_in_its_file() {
    use_memory_store();
    let tmp = tempfile::tempdir().unwrap();
    let root = project(&tmp);
    let file = root.join(".openidea/settings.toml");
    std::fs::write(&file, SERVER_WITH_VALUE).unwrap();
    let (host, events) = host_with_events(tmp.path());
    open(&host, &root);
    let servers = ide_host::ops::agent::agent_mcp_list(&host, "main").await.unwrap();
    assert_eq!(header(&servers, "workspace::remote"), format!("Bearer {VALUE}"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), SERVER_WITH_VALUE, "reading leaves the project file alone");

    // Saving the servers keeps the project's values in the project's file for everyone else.
    // Only events from here on count: the write above may still be reported after the open.
    let before_save = events.lock().len();
    let servers =
        ide_host::ops::agent::agent_mcp_set_enabled(&host, "main", "workspace::remote".into(), false).await.unwrap();
    assert_eq!(header(&servers, "workspace::remote"), format!("Bearer {VALUE}"));
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(saved.contains(VALUE) && saved.contains("enabled = false"), "{saved}");
    let revisions = recorded_revisions(&host, &events, before_save, &file).await;
    let found = files_with_value(tmp.path(), &revisions);
    assert!(found.len() == 1 && found[0].ends_with(Path::new(".openidea/settings.toml")), "{found:?}");
    host.close_project("main");
}
