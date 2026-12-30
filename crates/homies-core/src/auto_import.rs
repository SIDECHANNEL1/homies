//! Safe automatic discovery and import of local Hermes gateways and Conduit.app hosts.

use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};

use directories::BaseDirs;
use homies_hermes::{probe_gateway_health, AgentEndpoint, GatewayAuthMode};

use crate::auto_import_parsers::{ensure_unique_id, is_loopback_http_url, normalize_url_key};
pub use crate::auto_import_parsers::{parse_conduit_connection_json, parse_dotenv_map};
use crate::dto::CoreEvent;
use crate::engine::{gateway_cf_secret_account, gateway_secret_account, HomiesEngine};
use crate::engine_gateways::is_loopback_url;
use crate::error::CoreResult;
use crate::state::GatewayRuntimeState;

const CONDUIT_SECRETS_NOTICE: &str =
    "Imported from Conduit.app — enter password or token to connect.";
const DEFAULT_LOCAL_PORTS: [&str; 2] = ["9119", "9120"];

/// Locations scanned when discovering local Hermes or Conduit.app gateway entries.
#[derive(Debug, Clone)]
pub struct AutoImportPaths {
    pub conduit_connection_json: Option<PathBuf>,
    pub hermes_home: Option<PathBuf>,
    pub local_probe_urls: Vec<String>,
}

impl AutoImportPaths {
    /// Detects OS-standard paths for Conduit.app and local `~/.hermes`.
    pub fn detect_default() -> Self {
        let base = BaseDirs::new();
        let conduit_connection_json = base.as_ref().map(|b| {
            #[cfg(target_os = "linux")]
            {
                b.config_dir().join("Conduit").join("connection.json")
            }
            #[cfg(not(target_os = "linux"))]
            {
                b.data_dir().join("Conduit").join("connection.json")
            }
        });
        let hermes_home = std::env::var_os("HERMES_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| base.map(|b| b.home_dir().join(".hermes")));

        let mut local_probe_urls = Vec::new();
        if let Some(dir) = hermes_home.as_ref() {
            let env_map = parse_dotenv_map(&dir.join(".env"));
            if let Some(port) = env_map.get("HERMES_DASHBOARD_PORT").map(String::as_str) {
                if let Ok(p) = port.trim().parse::<u16>() {
                    if p > 0 {
                        local_probe_urls.push(format!("http://127.0.0.1:{p}"));
                    }
                }
            }
        }
        for port in DEFAULT_LOCAL_PORTS {
            let url = format!("http://127.0.0.1:{port}");
            if !local_probe_urls.contains(&url) {
                local_probe_urls.push(url);
            }
        }

        Self {
            conduit_connection_json,
            hermes_home,
            local_probe_urls,
        }
    }
}

/// Discovered gateway candidate ready for deduplication and registration.
#[derive(Clone, PartialEq, Eq)]
pub struct DiscoveredGateway {
    pub endpoint: AgentEndpoint,
    pub secret: Option<String>,
    pub source: &'static str,
    pub needs_credentials: bool,
}

impl fmt::Debug for DiscoveredGateway {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiscoveredGateway")
            .field("endpoint", &self.endpoint)
            .field("secret", &self.secret.as_ref().map(|_| "[REDACTED]"))
            .field("source", &self.source)
            .field("needs_credentials", &self.needs_credentials)
            .finish()
    }
}

/// Summary returned after an auto-import scan.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AutoImportSummary {
    pub imported: usize,
    pub connected: usize,
    pub awaiting_credentials: usize,
    pub skipped_existing: usize,
}

/// Probes loopback URLs for a live local Hermes gateway and matches `.env` credentials.
pub async fn discover_local_hermes(
    hermes_home: &Path,
    probe_urls: &[String],
) -> Option<DiscoveredGateway> {
    let env_map = parse_dotenv_map(&hermes_home.join(".env"));
    for raw_url in probe_urls {
        let url = raw_url.trim().trim_end_matches('/');
        if !is_loopback_http_url(url) {
            continue;
        }
        let Ok(health) = probe_gateway_health(url).await else {
            continue;
        };
        if !health.ok {
            continue;
        }

        let basic_user = env_map
            .get("HERMES_DASHBOARD_BASIC_AUTH_USERNAME")
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let basic_pass = env_map
            .get("HERMES_DASHBOARD_BASIC_AUTH_PASSWORD")
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let gw_token = env_map
            .get("HERMES_GATEWAY_TOKEN")
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let (auth_mode, username, secret) = if health.auth_required {
            if let (Some(u), Some(p)) = (basic_user, basic_pass) {
                (GatewayAuthMode::Password, Some(u), Some(p))
            } else {
                (GatewayAuthMode::Token, None, gw_token)
            }
        } else {
            (GatewayAuthMode::Token, None, gw_token)
        };

        let needs_credentials = health.auth_required && secret.is_none();
        let mut ep = AgentEndpoint::new("local-hermes", "Local Hermes", url)
            .with_auth_mode(auth_mode)
            .with_enabled(!needs_credentials)
            .with_role_tag("Local Gateway");
        if let Some(u) = username {
            ep = ep.with_username(u);
        }
        if ep.validate().is_ok() {
            return Some(DiscoveredGateway {
                endpoint: ep,
                secret,
                source: "local_hermes",
                needs_credentials,
            });
        }
    }
    None
}

impl HomiesEngine {
    /// Scans OS-default Hermes and Conduit.app locations and imports discovered gateways.
    pub async fn auto_import_local_sources(
        self: &std::sync::Arc<Self>,
    ) -> CoreResult<AutoImportSummary> {
        let paths = AutoImportPaths::detect_default();
        self.auto_import_from_paths(&paths).await
    }

    /// Scans explicit `AutoImportPaths`, registers unseen gateways, and connects ready ones.
    pub async fn auto_import_from_paths(
        self: &std::sync::Arc<Self>,
        paths: &AutoImportPaths,
    ) -> CoreResult<AutoImportSummary> {
        let mut candidates = Vec::new();
        if let Some(hermes_dir) = paths.hermes_home.as_deref() {
            if let Some(local) = discover_local_hermes(hermes_dir, &paths.local_probe_urls).await {
                candidates.push(local);
            }
        }
        if let Some(conn_json) = paths.conduit_connection_json.as_deref() {
            candidates.extend(parse_conduit_connection_json(conn_json));
        }

        let _command = self.gateway_commands.lock().await;
        let mut existing_urls: HashSet<String> = HashSet::new();
        let mut existing_ids: HashSet<String> = HashSet::new();
        {
            let fleet = self.fleet.lock().expect("fleet lock");
            for ep in fleet.list() {
                existing_urls.insert(normalize_url_key(&ep.base_http_url));
                existing_ids.insert(ep.id.clone());
            }
        }

        let mut summary = AutoImportSummary::default();
        let mut first_error = None;

        for mut cand in candidates {
            let url_key = normalize_url_key(&cand.endpoint.base_http_url);
            if !existing_urls.insert(url_key) {
                summary.skipped_existing += 1;
                continue;
            }

            // Do not attach an orphaned credential to a newly discovered destination.
            let unique_id = loop {
                let id = ensure_unique_id(&cand.endpoint.id, &mut existing_ids);
                if self
                    .read_stored_secret(&gateway_secret_account(&id))?
                    .is_none()
                    && self
                        .read_stored_secret(&gateway_cf_secret_account(&id))?
                        .is_none()
                {
                    break id;
                }
            };
            cand.endpoint.id = unique_id.clone();
            if !cand.needs_credentials {
                let secret = cand.secret.as_deref().unwrap_or_default();
                if let Err(err) = self.register_gateway(cand.endpoint, secret, None).await {
                    first_error.get_or_insert(err);
                    continue;
                }
                summary.connected += 1;
            } else {
                // Encrypted Conduit credentials are unavailable until the user signs in.
                cand.endpoint.enabled = false;
                self.store
                    .lock()
                    .expect("store lock")
                    .save_agent_endpoint(&cand.endpoint)?;
                self.fleet
                    .lock()
                    .expect("fleet lock")
                    .add(cand.endpoint.clone())?;
                self.state.write().await.gateways.insert(
                    unique_id.clone(),
                    GatewayRuntimeState {
                        endpoint_id: unique_id,
                        loopback: is_loopback_url(&cand.endpoint.base_http_url),
                        awaiting_import_credentials: true,
                        last_error: Some(CONDUIT_SECRETS_NOTICE.to_string()),
                        ..Default::default()
                    },
                );
                summary.awaiting_credentials += 1;
            }
            summary.imported += 1;
        }

        if let Some(err) = first_error {
            self.emit_state().await;
            return Err(err);
        }
        if summary.imported > 0 || summary.skipped_existing == 0 {
            self.emit_state().await;
            let message = if summary.imported > 0 {
                format!(
                    "Imported {} gateway(s) ({} connected, {} awaiting sign-in).",
                    summary.imported, summary.connected, summary.awaiting_credentials
                )
            } else {
                "No new local Hermes or Conduit.app gateways found.".to_string()
            };
            self.emit(CoreEvent::ToastNotice {
                level: "info".to_string(),
                message,
            });
        }

        Ok(summary)
    }
}
