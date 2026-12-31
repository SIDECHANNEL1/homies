//! Gateway registration, deep-link import, and partial-failure-safe endpoint editing.

use std::collections::HashSet;
use std::sync::Arc;

use homies_hermes::{parse_conduit_connect_uri_with_mode, AgentEndpoint, GatewayAuthMode};

use crate::auto_import_parsers::ensure_unique_id;
use crate::dto::{CoreEvent, GatewaySaveOutcome};
use crate::engine::{gateway_cf_secret_account, gateway_secret_account, HomiesEngine};
use crate::engine_gateways::is_loopback_url;
use crate::error::{CoreError, CoreResult};
use crate::gateway_credentials::{
    apply_keystore_pair, build_credentials, resolve_add_credentials, resolve_edit_credentials,
    restore_keystore_pair,
};
use crate::state::GatewayRuntimeState;

impl HomiesEngine {
    pub(crate) fn emit_gateway_saved(
        &self,
        gateway_id: impl Into<String>,
        connection_attempted: bool,
        connected: bool,
        connection_error: Option<String>,
    ) {
        self.emit(CoreEvent::GatewaySaved {
            outcome: GatewaySaveOutcome {
                gateway_id: gateway_id.into(),
                saved: true,
                connection_attempted,
                connected,
                connection_error,
            },
        });
    }

    pub(crate) fn read_stored_secret(&self, account: &str) -> CoreResult<Option<String>> {
        Ok(self
            .keystore
            .get_secret(account)?
            .map(|z| z.to_string())
            .filter(|s| !s.is_empty()))
    }

    pub(crate) async fn register_gateway(
        self: &Arc<Self>,
        raw_endpoint: AgentEndpoint,
        secret: &str,
        cf_access_client_secret: Option<&str>,
    ) -> CoreResult<()> {
        let (endpoint, next_secret, next_cf, creds) =
            resolve_add_credentials(raw_endpoint, secret, cf_access_client_secret)?;
        let id = endpoint.id.clone();

        if self.fleet.lock().expect("fleet lock").find(&id).is_some() {
            return Err(CoreError::InvalidCommand(format!(
                "gateway '{id}' already exists"
            )));
        }

        let has_new_secrets = next_secret.is_some() || next_cf.is_some();
        let established = if endpoint.enabled || has_new_secrets {
            Some(self.establish_live_gateway(&endpoint, creds).await?)
        } else {
            None
        };

        let prev_sec = self.read_stored_secret(&gateway_secret_account(&id))?;
        let prev_cf = self.read_stored_secret(&gateway_cf_secret_account(&id))?;

        if let Err(err) = apply_keystore_pair(
            self.keystore.as_ref(),
            &id,
            prev_sec.as_deref(),
            next_secret.as_deref(),
            next_cf.as_deref(),
        ) {
            if let Some(conn) = established {
                conn.close_quietly().await;
            }
            return Err(err);
        }

        let save_result = self
            .store
            .lock()
            .expect("store lock")
            .save_agent_endpoint(&endpoint);
        if let Err(err) = save_result {
            restore_keystore_pair(
                self.keystore.as_ref(),
                &id,
                prev_sec.as_deref(),
                prev_cf.as_deref(),
            );
            if let Some(conn) = established {
                conn.close_quietly().await;
            }
            return Err(err);
        }

        let add_result = self.fleet.lock().expect("fleet lock").add(endpoint.clone());
        if let Err(err) = add_result {
            let _ = self
                .store
                .lock()
                .expect("store lock")
                .delete_agent_endpoint(&id);
            restore_keystore_pair(
                self.keystore.as_ref(),
                &id,
                prev_sec.as_deref(),
                prev_cf.as_deref(),
            );
            if let Some(conn) = established {
                conn.close_quietly().await;
            }
            return Err(CoreError::Hermes(err));
        }

        let has_secret = next_secret.is_some();
        let has_cf_secret = next_cf.is_some();

        match (endpoint.enabled, established) {
            (true, Some(conn)) => {
                self.install_established_gateway(&id, &endpoint, conn, has_secret, has_cf_secret)
                    .await;
                self.emit_gateway_saved(id, true, true, None);
            }
            (_, maybe_conn) => {
                if let Some(conn) = maybe_conn {
                    conn.close_quietly().await;
                }
                self.state.write().await.gateways.insert(
                    id.clone(),
                    GatewayRuntimeState {
                        endpoint_id: id.clone(),
                        loopback: is_loopback_url(&endpoint.base_http_url),
                        has_stored_secret: has_secret,
                        has_cf_access_secret: has_cf_secret,
                        ..Default::default()
                    },
                );
                self.emit_gateway_saved(id, false, false, None);
            }
        }
        Ok(())
    }

    pub(crate) async fn import_conduit_uri(
        self: &Arc<Self>,
        uri: &str,
        gateway_id: Option<&str>,
        display_name: Option<&str>,
    ) -> CoreResult<()> {
        let (parsed, mode_hint) = parse_conduit_connect_uri_with_mode(uri)?;
        let derived_base = derive_gateway_slug(&parsed.base_http_url);

        let id = match gateway_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(explicit) => explicit.to_string(),
            None => {
                let mut existing: HashSet<String> = self
                    .fleet
                    .lock()
                    .expect("fleet lock")
                    .list()
                    .iter()
                    .map(|ep| ep.id.clone())
                    .collect();
                ensure_unique_id(&derived_base, &mut existing)
            }
        };

        let label = display_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| id.clone());

        let mut ep = AgentEndpoint::new(id, label, parsed.base_http_url);
        if let Some(u) = parsed.username {
            ep = ep
                .with_auth_mode(GatewayAuthMode::Password)
                .with_username(u);
        } else if let Some(mode) = mode_hint {
            ep = ep.with_auth_mode(mode);
        }
        let secret = parsed.password.unwrap_or_default();
        self.register_gateway(ep, &secret, None).await
    }

    pub(crate) async fn update_gateway(
        self: &Arc<Self>,
        raw_endpoint: AgentEndpoint,
        secret: Option<&str>,
        cf_access_client_secret: Option<&str>,
        clear_secret: bool,
        clear_cf_secret: bool,
    ) -> CoreResult<()> {
        let target_id = raw_endpoint.id.trim().to_string();
        let prev_endpoint = self
            .fleet
            .lock()
            .expect("fleet lock")
            .find(&target_id)
            .cloned()
            .ok_or_else(|| CoreError::NotFound(format!("gateway '{target_id}' not found")))?;

        let prev_sec = self.read_stored_secret(&gateway_secret_account(&target_id))?;
        let prev_cf = self.read_stored_secret(&gateway_cf_secret_account(&target_id))?;

        let resolved = resolve_edit_credentials(
            &prev_endpoint,
            raw_endpoint,
            prev_sec.clone(),
            prev_cf.clone(),
            secret,
            cf_access_client_secret,
            clear_secret,
            clear_cf_secret,
        )?;
        let endpoint = resolved.endpoint;
        let has_secret = resolved.next_secret.is_some();
        let has_cf_secret = resolved.next_cf_secret.is_some();
        let new_credentials_supplied = resolved.is_new_secret || resolved.is_new_cf_secret;

        // Verify new secrets via live handshake BEFORE mutating keystore or SQLite store.
        let verified_conn = if new_credentials_supplied {
            let creds = build_credentials(
                &endpoint,
                resolved.next_secret.as_deref(),
                resolved.next_cf_secret.as_deref(),
            );
            Some(self.establish_live_gateway(&endpoint, creds).await?)
        } else {
            None
        };

        if let Err(err) = apply_keystore_pair(
            self.keystore.as_ref(),
            &target_id,
            prev_sec.as_deref(),
            resolved.next_secret.as_deref(),
            resolved.next_cf_secret.as_deref(),
        ) {
            if let Some(conn) = verified_conn {
                conn.close_quietly().await;
            }
            return Err(err);
        }

        let save_result = self
            .store
            .lock()
            .expect("store lock")
            .save_agent_endpoint(&endpoint);
        if let Err(err) = save_result {
            restore_keystore_pair(
                self.keystore.as_ref(),
                &target_id,
                prev_sec.as_deref(),
                prev_cf.as_deref(),
            );
            if let Some(conn) = verified_conn {
                conn.close_quietly().await;
            }
            return Err(err);
        }

        let update_result = self
            .fleet
            .lock()
            .expect("fleet lock")
            .update(endpoint.clone());
        if let Err(err) = update_result {
            let _ = self
                .store
                .lock()
                .expect("store lock")
                .save_agent_endpoint(&prev_endpoint);
            restore_keystore_pair(
                self.keystore.as_ref(),
                &target_id,
                prev_sec.as_deref(),
                prev_cf.as_deref(),
            );
            if let Some(conn) = verified_conn {
                conn.close_quietly().await;
            }
            return Err(CoreError::Hermes(err));
        }

        if !resolved.same_destination {
            self.teardown_active_connection(&target_id).await;
            let _ = self
                .store
                .lock()
                .expect("store lock")
                .delete_gateway_identity(&target_id);
            let fleet_snap = self.fleet.lock().expect("fleet lock").clone();
            let mut st = self.state.write().await;
            st.release_gateway_chats(&target_id);
            if let Some(gw) = st.gateways.get_mut(&target_id) {
                gw.clear_remote_metadata();
            }
            st.recompute_unified_rooms(&fleet_snap);
        }

        {
            let mut st = self.state.write().await;
            let gw = st.gateways.entry(target_id.clone()).or_default();
            gw.endpoint_id = target_id.clone();
            gw.awaiting_import_credentials = false;
            gw.loopback = is_loopback_url(&endpoint.base_http_url);
            gw.has_stored_secret = has_secret;
            gw.has_cf_access_secret = has_cf_secret;
        }

        if let Some(conn) = verified_conn {
            if endpoint.enabled {
                self.install_established_gateway(
                    &target_id,
                    &endpoint,
                    conn,
                    has_secret,
                    has_cf_secret,
                )
                .await;
                self.emit_gateway_saved(target_id, true, true, None);
            } else {
                conn.close_quietly().await;
                self.teardown_active_connection(&target_id).await;
                if let Some(gw) = self.state.write().await.gateways.get_mut(&target_id) {
                    gw.last_error = None;
                }
                self.emit_gateway_saved(target_id, false, false, None);
            }
            return Ok(());
        }

        if !endpoint.enabled {
            self.teardown_active_connection(&target_id).await;
            if let Some(gw) = self.state.write().await.gateways.get_mut(&target_id) {
                gw.last_error = None;
            }
            self.emit_gateway_saved(target_id, false, false, None);
            return Ok(());
        }

        let transport_changed = !resolved.same_destination
            || prev_endpoint.auth_mode != endpoint.auth_mode
            || prev_endpoint.username != endpoint.username
            || prev_endpoint.cf_access_client_id != endpoint.cf_access_client_id
            || clear_secret
            || clear_cf_secret;
        let currently_connected = self
            .connections
            .lock()
            .await
            .get(&target_id)
            .is_some_and(|c| c.ws.is_connected());

        if currently_connected && !transport_changed {
            if let Some(conn) = self.connections.lock().await.get_mut(&target_id) {
                conn.display_name = endpoint.display_name.clone();
            }
            let fleet_snap = self.fleet.lock().expect("fleet lock").clone();
            self.state
                .write()
                .await
                .recompute_unified_rooms(&fleet_snap);
            self.emit_gateway_saved(target_id, false, true, None);
            return Ok(());
        }

        self.teardown_active_connection(&target_id).await;
        match self.connect_gateway(&target_id).await {
            Ok(()) => self.emit_gateway_saved(target_id, true, true, None),
            Err(err) => {
                self.emit_gateway_saved(target_id, true, false, Some(err.to_string()));
            }
        }
        Ok(())
    }
}

fn derive_gateway_slug(base_http_url: &str) -> String {
    let host = base_http_url
        .split("://")
        .nth(1)
        .unwrap_or("gateway")
        .split('/')
        .next()
        .unwrap_or("gateway")
        .split(':')
        .next()
        .unwrap_or("gateway");
    let raw: String = host
        .split('.')
        .next()
        .unwrap_or("gateway")
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = raw.trim_matches('-');
    if trimmed.is_empty() {
        "gateway".to_string()
    } else {
        trimmed.to_string()
    }
}
