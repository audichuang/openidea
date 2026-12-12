//! Fork-owned updater source and Windows automatic proxy policy.

/// The fork's endpoint list, which replaces upstream's (`_upstream`: the update channel,
/// the source picker and the CNB mirror): `OPENIDEA_UPDATE_ENDPOINT` when set, else the
/// configured endpoints, which a fork release points at the fork's own manifest.
pub(crate) fn endpoints(config: &tauri::Config, _upstream: Vec<String>) -> Vec<String> {
    resolve(std::env::var("OPENIDEA_UPDATE_ENDPOINT").ok().as_deref(), config.plugins.0.get("updater"))
}

fn resolve(override_url: Option<&str>, updater: Option<&serde_json::Value>) -> Vec<String> {
    match override_url.filter(|url| !url.trim().is_empty()) {
        Some(url) => vec![url.to_owned()],
        None => updater
            .and_then(|updater| updater.get("endpoints"))
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_owned)
            .collect(),
    }
}

/// The endpoint a PAC decision is made for: only a single one, since the updater shares one
/// proxy decision across every endpoint and the artifact download.
#[cfg_attr(not(windows), allow(dead_code))]
fn auto_proxy_target<T>(endpoints: &[T]) -> Option<&T> {
    match endpoints {
        [endpoint] => Some(endpoint),
        _ => None,
    }
}

/// How long the automatic proxy configuration (PAC download, WPAD) may hold up an update check.
#[cfg(windows)]
const AUTO_PROXY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Windows: where the PAC / WPAD sends `url` in Auto proxy mode. reqwest's system proxy misses
/// both, which company networks hand out alone, so the updater went direct and was blocked
/// (#523). Upstream reads a PAC on macOS only.
#[cfg(windows)]
async fn auto_proxy(url: &str) -> Option<ide_http::system_proxy::AutoProxy> {
    if ide_core::proxy_settings::proxy().mode != ide_core::proxy_settings::ProxyMode::Auto {
        return None;
    }
    let route = tokio::time::timeout(AUTO_PROXY_TIMEOUT, ide_http::system_proxy::auto_proxy_for(url)).await;
    if route.is_err() {
        tracing::warn!("updates: automatic proxy configuration timed out; using the system proxy");
    }
    let route = route.ok().flatten();
    if let Some(route) = &route {
        tracing::info!(?route, "updates: route from the automatic proxy configuration");
    }
    route
}

/// The update check through the automatic proxy configuration's route.
#[cfg(windows)]
pub(crate) async fn with_auto_proxy(
    builder: tauri_plugin_updater::UpdaterBuilder,
    endpoints: &[tauri::Url],
) -> ide_core::IdeResult<tauri_plugin_updater::UpdaterBuilder> {
    use ide_http::system_proxy::AutoProxy;
    let Some(endpoint) = auto_proxy_target(endpoints) else { return Ok(builder) };
    Ok(match auto_proxy(endpoint.as_str()).await {
        Some(AutoProxy::Via(via)) => {
            builder.proxy(via.parse().map_err(|e| ide_core::IdeError::invalid(format!("proxy {via}: {e}")))?)
        }
        Some(AutoProxy::Direct) => builder.no_proxy(),
        None => builder,
    })
}

/// The client upstream's resumable download fetches `update` with: the route its check took
/// (`Update::proxy` / `no_proxy`, which only [`with_auto_proxy`] sets, on Windows), so the
/// download cannot drift from it to the shared client, which reads no PAC there.
pub(crate) fn download_client(update: &tauri_plugin_updater::Update) -> ide_core::IdeResult<reqwest::Client> {
    if update.proxy.is_none() && !update.no_proxy {
        return ide_http::client::shared();
    }
    let fail = |e: reqwest::Error| ide_core::IdeError::internal(format!("update download client: {e}"));
    let builder = reqwest::Client::builder()
        .tls_backend_preconfigured(ide_http::client::tls_config()?)
        .connect_timeout(std::time::Duration::from_secs(30));
    let builder = match &update.proxy {
        Some(via) => builder.proxy(reqwest::Proxy::all(via.as_str()).map_err(fail)?),
        None => builder.no_proxy(),
    };
    builder.build().map_err(fail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn multiple_endpoints_do_not_share_an_automatic_proxy_decision() {
        let config = json!({"endpoints": ["https://internal.example/update", "https://external.example/update"]});
        assert_eq!(auto_proxy_target(&resolve(None, Some(&config))), None);
    }

    #[test]
    fn fork_release_uses_only_its_configured_source() {
        let workflow = include_str!("../../.github/workflows/fork-release.yml");
        let endpoint = workflow
            .lines()
            .find_map(|line| line.trim().strip_prefix("UPDATER_ENDPOINT: "))
            .expect("fork release updater endpoint");
        let urls = resolve(None, Some(&json!({"endpoints": [endpoint]})));
        assert_eq!(urls, ["https://github.com/audichuang/openidea/releases/latest/download/latest.json"]);
        assert_eq!(auto_proxy_target(&urls).map(String::as_str), Some(endpoint));
    }

    #[test]
    fn environment_override_replaces_all_configured_endpoints() {
        let config = json!({"endpoints": ["https://first.example/update", "https://second.example/update"]});
        assert_eq!(
            resolve(Some("https://override.example/update"), Some(&config)),
            ["https://override.example/update"]
        );
    }

    #[test]
    fn blank_override_preserves_configured_endpoints_in_order() {
        let config = json!({"endpoints": ["https://first.example/update", "https://second.example/update"]});
        assert_eq!(
            resolve(Some("  "), Some(&config)),
            ["https://first.example/update", "https://second.example/update"]
        );
    }

    #[test]
    fn empty_configuration_has_no_source() {
        for config in [None, Some(json!({"endpoints": []}))] {
            assert!(resolve(None, config.as_ref()).is_empty());
        }
    }
}
