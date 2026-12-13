//! Gateway transport handshake, active WebSocket lifecycle, teardown, and loopback helpers.

use std::sync::Arc;

use homies_hermes::{
    redact_sensitive_error, AgentEndpoint, AuthSessionInfo, GatewayConnection, GatewayCredentials,
    GatewayEvent, GatewayHttpClient, RuntimeDescription,
};
use tokio::sync::broadcast;

use crate::engine::{
    gateway_cf_secret_account, gateway_secret_account, ConnectedGateway, HomiesEngine,
};
use crate::error::{CoreError, CoreResult};
use crate::gateway_credentials::{build_credentials, sanitize_hermes_err};

pub(crate) struct EstablishedGateway {
    pub http: GatewayHttpClient,
    pub ws: GatewayConnection,
    pub info: AuthSessionInfo,
    pub described: Option<RuntimeDescription>,
    pub session_authority: bool,
    pub replay_epoch: Option<String>,
}

impl EstablishedGateway {
    pub async fn close_quietly(self) {
        let _ = self.ws.close().await;
    }
}

impl HomiesEngine {
    /// Authenticate over HTTP and complete the `hermes-gateway-v1` WebSocket handshake
    /// entirely in memory without mutating keystore, SQLite, fleet, or runtime state.
    pub(crate) async fn establish_live_gateway(
        &self,
        endpoint: &AgentEndpoint,
        creds: GatewayCredentials,
    ) -> CoreResult<EstablishedGateway> {
        let mut http = GatewayHttpClient::new(endpoint.clone(), creds.clone())
            .map_err(|err| sanitize_hermes_err(err, &creds))?;
        let (ws_auth, info) = http
            .authenticate_and_mint_ws_auth()
            .await
            .map_err(|err| sanitize_hermes_err(err, &creds))?;
        let ws = self
            .gateway_client
            .connect_with_http(&http, &ws_auth)
            .await
            .map_err(|err| sanitize_hermes_err(err, &creds))?;

        // Best-effort owner identity; gateways that predate `runtime.describe` return an error.
        let described = ws.runtime_describe().await.ok();
        let session_authority = ws.is_session_authority();
        let replay_epoch = ws.ready_payload().replay_epoch.clone();

        Ok(EstablishedGateway {
            http,
            ws,
            info,
            described,
            session_authority,
            replay_epoch,
        })
    }

    /// Cancel any active reconnect loop, abort the old reader task, and close any open socket
    /// for `gateway_id` before switching configurations or disconnecting.
    pub(crate) async fn teardown_active_connection(&self, gateway_id: &str) {
        self.cancel_reconnect_loop(gateway_id);
        let removed = self.connections.lock().await.remove(gateway_id);
        if let Some(conn) = removed {
            conn.ws_task.abort();
            let _ = conn.ws.close().await;
        }
        self.mark_gateway_disconnected(gateway_id).await;
    }

    /// Install an already-authenticated [`EstablishedGateway`] into the active connection table,
    /// cleaning up any prior connection first and running an initial fleet sync.
    pub(crate) async fn install_established_gateway(
        self: &Arc<Self>,
        gateway_id: &str,
        endpoint: &AgentEndpoint,
        established: EstablishedGateway,
        has_secret: bool,
        has_cf_secret: bool,
    ) {
        self.teardown_active_connection(gateway_id).await;

        let EstablishedGateway {
            http,
            ws,
            info,
            described,
            session_authority,
            replay_epoch,
        } = established;
        let mut rx = ws.subscribe();

        {
            let mut st = self.state.write().await;
            let entry = st.gateways.entry(gateway_id.to_string()).or_default();
            entry.endpoint_id = gateway_id.to_string();
            entry.server_version = info.server_version;
            entry.authenticated_user = info.user_id.or(info.display_name);
            entry.session_authority = session_authority;
            entry.loopback = is_loopback_url(&endpoint.base_http_url);
            entry.has_stored_secret = has_secret;
            entry.has_cf_access_secret = has_cf_secret;
            entry.replay_epoch = replay_epoch;
            if let Some(desc) = &described {
                entry.apply_runtime_description(desc);
            }
        }

        let _ = self
            .reconcile_gateway_sessions_with_ws(gateway_id, &ws)
            .await;

        let eng = Arc::clone(self);
        let gid = gateway_id.to_string();
        let ws_task = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => eng.handle_ws_event(&gid, ev).await,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        eng.handle_ws_event(
                            &gid,
                            GatewayEvent::ReplayGap {
                                replay_epoch: None,
                                latest_seq: None,
                            },
                        )
                        .await;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            eng.on_gateway_ws_dropped(&gid).await;
        });

        {
            let mut conns = self.connections.lock().await;
            conns.insert(
                gateway_id.to_string(),
                ConnectedGateway {
                    http,
                    ws,
                    ws_task,
                    sync_lock: Default::default(),
                    display_name: endpoint.display_name.clone(),
                },
            );
        }

        {
            let mut st = self.state.write().await;
            let entry = st.gateways.entry(gateway_id.to_string()).or_default();
            entry.connected = true;
            entry.connecting = false;
            entry.last_error = None;
        }
        self.remember_gateway_identity(gateway_id).await;
        let _ = self.sync_one_gateway(gateway_id).await;
    }

    pub(crate) async fn connect_gateway(self: &Arc<Self>, gateway_id: &str) -> CoreResult<()> {
        self.cancel_reconnect_loop(gateway_id);
        self.connect_gateway_once(gateway_id).await
    }

    pub(crate) async fn connect_gateway_once(self: &Arc<Self>, gateway_id: &str) -> CoreResult<()> {
        let endpoint = self
            .fleet
            .lock()
            .expect("fleet lock")
            .find(gateway_id)
            .cloned()
            .ok_or_else(|| CoreError::NotFound(format!("gateway '{gateway_id}' not found")))?;

        if !endpoint.enabled {
            self.cancel_reconnect_loop(gateway_id);
            return Err(CoreError::InvalidCommand(format!(
                "gateway '{gateway_id}' is disabled; enable it before connecting"
            )));
        }

        self.teardown_active_connection(gateway_id).await;

        {
            let mut st = self.state.write().await;
            let entry = st.gateways.entry(gateway_id.to_string()).or_default();
            entry.endpoint_id = gateway_id.to_string();
            entry.loopback = is_loopback_url(&endpoint.base_http_url);
            entry.connecting = true;
            entry.last_error = None;
        }
        self.emit_state().await;

        let secret_key = gateway_secret_account(gateway_id);
        let sec_opt = match self.keystore.get_secret(&secret_key) {
            Ok(val) => val.map(|z| z.to_string()).filter(|s| !s.is_empty()),
            Err(err) => {
                let msg = redact_sensitive_error(&err.to_string(), &[]);
                self.record_gateway_error(gateway_id, &msg).await;
                self.emit_state().await;
                return Err(CoreError::Security(err));
            }
        };
        let cf_key = gateway_cf_secret_account(gateway_id);
        let cf_opt = match self.keystore.get_secret(&cf_key) {
            Ok(val) => val.map(|z| z.to_string()).filter(|s| !s.is_empty()),
            Err(err) => {
                let msg = redact_sensitive_error(&err.to_string(), &[]);
                self.record_gateway_error(gateway_id, &msg).await;
                self.emit_state().await;
                return Err(CoreError::Security(err));
            }
        };

        let has_secret = sec_opt.is_some();
        let has_cf_secret = endpoint.cf_access_client_id.is_some() && cf_opt.is_some();
        let creds = build_credentials(&endpoint, sec_opt.as_deref(), cf_opt.as_deref());

        let established = match self.establish_live_gateway(&endpoint, creds).await {
            Ok(conn) => conn,
            Err(err) => {
                self.record_gateway_error(gateway_id, &err.to_string())
                    .await;
                self.emit_state().await;
                return Err(err);
            }
        };

        self.install_established_gateway(
            gateway_id,
            &endpoint,
            established,
            has_secret,
            has_cf_secret,
        )
        .await;
        self.emit_state().await;
        Ok(())
    }

    pub(crate) async fn disconnect_gateway(&self, gateway_id: &str) -> CoreResult<()> {
        self.teardown_active_connection(gateway_id).await;
        Ok(())
    }

    pub(crate) async fn record_gateway_error(&self, gateway_id: &str, message: &str) {
        let clean = redact_sensitive_error(message, &[]);
        let mut st = self.state.write().await;
        let entry = st.gateways.entry(gateway_id.to_string()).or_default();
        entry.endpoint_id = gateway_id.to_string();
        entry.connected = false;
        entry.connecting = false;
        entry.last_error = Some(clean);
    }

    pub(crate) async fn mark_gateway_disconnected(&self, gateway_id: &str) {
        let mut st = self.state.write().await;
        if let Some(entry) = st.gateways.get_mut(gateway_id) {
            entry.connected = false;
            entry.connecting = false;
            entry.live_server_requests.clear();
        }
        for chat in st.direct_chats.values_mut() {
            if chat.gateway_id == gateway_id {
                chat.runtime_session_id = None;
                chat.needs_resubscribe = true;
            }
        }
    }

    pub(crate) async fn clone_http(&self, gateway_id: &str) -> CoreResult<GatewayHttpClient> {
        let guard = self.connections.lock().await;
        guard
            .get(gateway_id)
            .map(|c| c.http.clone())
            .ok_or_else(|| CoreError::NotFound(format!("gateway '{gateway_id}' is not connected")))
    }

    pub(crate) async fn clone_http_and_label(
        &self,
        gateway_id: &str,
    ) -> CoreResult<(GatewayHttpClient, String)> {
        let guard = self.connections.lock().await;
        guard
            .get(gateway_id)
            .map(|c| (c.http.clone(), c.display_name.clone()))
            .ok_or_else(|| CoreError::NotFound(format!("gateway '{gateway_id}' is not connected")))
    }

    pub(crate) async fn clone_ws(&self, gateway_id: &str) -> CoreResult<GatewayConnection> {
        let guard = self.connections.lock().await;
        guard
            .get(gateway_id)
            .map(|c| c.ws.clone())
            .ok_or_else(|| CoreError::NotFound(format!("gateway '{gateway_id}' is not connected")))
    }
}

/// True when the endpoint URL points at this machine.
pub(crate) fn is_loopback_url(base_http_url: &str) -> bool {
    let rest = base_http_url
        .split_once("://")
        .map_or(base_http_url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority.rsplit('@').next().unwrap_or_default();
    let host = match host_port.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => host_port.split(':').next().unwrap_or_default(),
    };
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::is_loopback_url;

    #[test]
    fn loopback_urls_are_recognized() {
        for url in [
            "http://127.0.0.1:9119",
            "http://localhost:9119/base",
            "http://[::1]:9119",
            "https://user@LOCALHOST",
        ] {
            assert!(is_loopback_url(url), "{url}");
        }
        for url in [
            "https://remote.example",
            "http://192.168.1.20:9119",
            "http://localhost.evil.example",
        ] {
            assert!(!is_loopback_url(url), "{url}");
        }
    }
}
