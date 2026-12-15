//! Gateway enable/disable toggling, secret re-authentication, non-persisting connection test,
//! and confirmed endpoint removal.

use std::sync::Arc;
use std::time::Instant;

use homies_hermes::AgentEndpoint;

use crate::dto::{CoreCommand, CoreEvent, GatewayTestResult};
use crate::engine::{gateway_cf_secret_account, gateway_secret_account, HomiesEngine};
use crate::error::{CoreError, CoreResult};
use crate::gateway_credentials::{
    apply_keystore_pair, build_credentials, resolve_test_credentials, restore_keystore_pair,
};

impl HomiesEngine {
    pub(crate) async fn dispatch_gateway_command(
        self: &Arc<Self>,
        command: CoreCommand,
    ) -> CoreResult<Option<CoreEvent>> {
        // The public scan method takes this same lock, including when called outside IPC.
        if matches!(command, CoreCommand::AutoImportLocal) {
            self.auto_import_local_sources().await?;
            return Ok(None);
        }
        // Serialize settings mutations across windows, including verification and rollback.
        let _command = self.gateway_commands.lock().await;
        match command {
            CoreCommand::RegisterGateway {
                endpoint,
                secret,
                cf_access_client_secret,
            } => {
                self.register_gateway(endpoint, &secret, cf_access_client_secret.as_deref())
                    .await?;
            }
            CoreCommand::ImportConduitUri {
                uri,
                gateway_id,
                display_name,
            } => {
                self.import_conduit_uri(&uri, gateway_id.as_deref(), display_name.as_deref())
                    .await?;
            }
            CoreCommand::UpdateGateway {
                endpoint,
                secret,
                cf_access_client_secret,
                clear_secret,
                clear_cf_access_secret,
            } => {
                self.update_gateway(
                    endpoint,
                    secret.as_deref(),
                    cf_access_client_secret.as_deref(),
                    clear_secret,
                    clear_cf_access_secret,
                )
                .await?;
            }
            CoreCommand::SetGatewayEnabled {
                gateway_id,
                enabled,
            } => {
                self.set_gateway_enabled(&gateway_id, enabled).await?;
            }
            CoreCommand::TestGateway {
                endpoint,
                existing_gateway_id,
                secret,
                cf_access_client_secret,
            } => {
                let result = self
                    .test_gateway(
                        endpoint,
                        existing_gateway_id.as_deref(),
                        &secret,
                        cf_access_client_secret.as_deref(),
                    )
                    .await?;
                return Ok(Some(
                    self.publish_event(CoreEvent::GatewayTested { result }),
                ));
            }
            CoreCommand::UpdateGatewaySecret {
                gateway_id,
                secret,
                cf_access_client_secret,
            } => {
                self.update_gateway_secret(
                    &gateway_id,
                    &secret,
                    cf_access_client_secret.as_deref(),
                )
                .await?;
            }
            CoreCommand::RemoveGateway { gateway_id } => self.remove_gateway(&gateway_id).await?,
            CoreCommand::ConnectGateway { gateway_id } => self.connect_gateway(&gateway_id).await?,
            CoreCommand::DisconnectGateway { gateway_id } => {
                self.disconnect_gateway(&gateway_id).await?;
            }
            CoreCommand::RefreshAll => self.refresh_all_gateways().await?,
            _ => unreachable!("non-gateway command routed to dispatch_gateway_command"),
        }
        Ok(None)
    }

    pub(crate) async fn set_gateway_enabled(
        self: &Arc<Self>,
        gateway_id: &str,
        enabled: bool,
    ) -> CoreResult<()> {
        let mut endpoint = self
            .fleet
            .lock()
            .expect("fleet lock")
            .find(gateway_id)
            .cloned()
            .ok_or_else(|| CoreError::NotFound(format!("gateway '{gateway_id}' not found")))?;

        let prev_endpoint = endpoint.clone();
        endpoint.enabled = enabled;
        self.store
            .lock()
            .expect("store lock")
            .save_agent_endpoint(&endpoint)?;
        if let Err(err) = self
            .fleet
            .lock()
            .expect("fleet lock")
            .update(endpoint.clone())
        {
            let _ = self
                .store
                .lock()
                .expect("store lock")
                .save_agent_endpoint(&prev_endpoint);
            return Err(CoreError::Hermes(err));
        }

        if let Some(gw) = self.state.write().await.gateways.get_mut(gateway_id) {
            gw.awaiting_import_credentials = false;
        }
        if !enabled {
            self.teardown_active_connection(gateway_id).await;
            if let Some(gw) = self.state.write().await.gateways.get_mut(gateway_id) {
                gw.last_error = None;
            }
            self.emit_gateway_saved(gateway_id, false, false, None);
            return Ok(());
        }

        self.teardown_active_connection(gateway_id).await;
        match self.connect_gateway(gateway_id).await {
            Ok(()) => self.emit_gateway_saved(gateway_id, true, true, None),
            Err(err) => {
                self.emit_gateway_saved(gateway_id, true, false, Some(err.to_string()));
            }
        }
        Ok(())
    }

    pub(crate) async fn update_gateway_secret(
        self: &Arc<Self>,
        gateway_id: &str,
        secret: &str,
        cf_access_client_secret: Option<&str>,
    ) -> CoreResult<()> {
        let trimmed = secret.trim();
        if trimmed.is_empty() {
            return Err(CoreError::InvalidCommand(
                "password or token cannot be empty".to_string(),
            ));
        }
        let endpoint = self
            .fleet
            .lock()
            .expect("fleet lock")
            .find(gateway_id)
            .cloned()
            .ok_or_else(|| CoreError::NotFound(format!("gateway '{gateway_id}' not found")))?;

        let prev_sec = self.read_stored_secret(&gateway_secret_account(gateway_id))?;
        let prev_cf = self.read_stored_secret(&gateway_cf_secret_account(gateway_id))?;
        let first_import_auth = !endpoint.enabled
            && prev_sec.is_none()
            && self
                .state
                .read()
                .await
                .gateways
                .get(gateway_id)
                .is_some_and(|gw| gw.awaiting_import_credentials);
        if first_import_auth {
            return self
                .update_gateway(
                    endpoint.with_enabled(true),
                    Some(trimmed),
                    cf_access_client_secret,
                    false,
                    false,
                )
                .await;
        }
        let supplied_cf = cf_access_client_secret
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let next_cf = match endpoint.cf_access_client_id.as_ref() {
            None => {
                if supplied_cf.is_some() {
                    return Err(CoreError::InvalidCommand(
                        "Cloudflare Access Client ID is not configured on this gateway".to_string(),
                    ));
                }
                None
            }
            Some(_) => {
                let candidate = supplied_cf.or_else(|| prev_cf.clone());
                if candidate.is_none() {
                    return Err(CoreError::InvalidCommand(
                        "Cloudflare Access Client Secret is required when Client ID is set"
                            .to_string(),
                    ));
                }
                candidate
            }
        };

        let creds = build_credentials(&endpoint, Some(trimmed), next_cf.as_deref());
        let established = self.establish_live_gateway(&endpoint, creds).await?;

        if let Err(err) = apply_keystore_pair(
            self.keystore.as_ref(),
            gateway_id,
            prev_sec.as_deref(),
            Some(trimmed),
            next_cf.as_deref(),
        ) {
            established.close_quietly().await;
            return Err(err);
        }

        let has_cf_secret = next_cf.is_some();
        if endpoint.enabled {
            self.install_established_gateway(
                gateway_id,
                &endpoint,
                established,
                true,
                has_cf_secret,
            )
            .await;
            self.emit_gateway_saved(gateway_id, true, true, None);
        } else {
            // Manually disabled gateways stay disabled: verify handshake, save secret, close socket.
            established.close_quietly().await;
            let mut st = self.state.write().await;
            let gw = st.gateways.entry(gateway_id.to_string()).or_default();
            gw.endpoint_id = gateway_id.to_string();
            gw.has_stored_secret = true;
            gw.has_cf_access_secret = has_cf_secret;
            gw.last_error = None;
            drop(st);
            self.emit_gateway_saved(gateway_id, false, false, None);
        }
        Ok(())
    }

    pub(crate) async fn test_gateway(
        &self,
        raw_endpoint: AgentEndpoint,
        existing_gateway_id: Option<&str>,
        secret: &str,
        cf_access_client_secret: Option<&str>,
    ) -> CoreResult<GatewayTestResult> {
        let existing_id = existing_gateway_id.map(str::trim).filter(|s| !s.is_empty());
        let existing_ep = match existing_id {
            Some(gid) => Some(
                self.fleet
                    .lock()
                    .expect("fleet lock")
                    .find(gid)
                    .cloned()
                    .ok_or_else(|| CoreError::NotFound(format!("gateway '{gid}' not found")))?,
            ),
            None => None,
        };
        let (stored_sec, stored_cf) = match existing_id {
            Some(gid) => (
                self.read_stored_secret(&gateway_secret_account(gid))?,
                self.read_stored_secret(&gateway_cf_secret_account(gid))?,
            ),
            None => (None, None),
        };

        let (endpoint, creds) = resolve_test_credentials(
            existing_ep.as_ref(),
            raw_endpoint,
            stored_sec,
            stored_cf,
            secret,
            cf_access_client_secret,
        )?;

        let started = Instant::now();
        let established = self.establish_live_gateway(&endpoint, creds).await?;
        let conduit_plugin_available = established.http.get_capabilities().await.is_ok();
        let latency_ms = started.elapsed().as_millis() as u64;
        let server_version = established.info.server_version.clone();
        let authenticated_user = established
            .info
            .user_id
            .clone()
            .or_else(|| established.info.display_name.clone());
        let instance_id = established
            .described
            .as_ref()
            .and_then(|d| d.instance().map(str::to_string));

        established.close_quietly().await;

        let mut detail_parts = vec![format!("Verified in {latency_ms} ms")];
        if let Some(ref ver) = server_version {
            detail_parts.push(format!("Hermes {ver}"));
        }
        if let Some(ref user) = authenticated_user {
            detail_parts.push(format!("as {user}"));
        }

        Ok(GatewayTestResult {
            endpoint_id: endpoint.id,
            base_http_url: endpoint.base_http_url,
            ok: true,
            server_version,
            authenticated_user,
            conduit_plugin_available,
            instance_id,
            latency_ms,
            message: detail_parts.join(" · "),
        })
    }

    pub(crate) async fn remove_gateway(&self, gateway_id: &str) -> CoreResult<()> {
        if self
            .fleet
            .lock()
            .expect("fleet lock")
            .find(gateway_id)
            .is_none()
        {
            return Err(CoreError::NotFound(format!(
                "gateway '{gateway_id}' not found"
            )));
        }
        let prev_sec = self.read_stored_secret(&gateway_secret_account(gateway_id))?;
        let prev_cf = self.read_stored_secret(&gateway_cf_secret_account(gateway_id))?;
        apply_keystore_pair(
            self.keystore.as_ref(),
            gateway_id,
            prev_sec.as_deref(),
            None,
            None,
        )?;
        let deleted = self
            .store
            .lock()
            .expect("store lock")
            .delete_gateway(gateway_id);
        if let Err(err) = deleted {
            restore_keystore_pair(
                self.keystore.as_ref(),
                gateway_id,
                prev_sec.as_deref(),
                prev_cf.as_deref(),
            );
            return Err(err);
        }
        self.fleet.lock().expect("fleet lock").remove(gateway_id);
        self.teardown_active_connection(gateway_id).await;
        let mut st = self.state.write().await;
        st.release_gateway_chats(gateway_id);
        st.gateways.remove(gateway_id);
        let fleet = self.fleet.lock().expect("fleet lock").clone();
        st.recompute_unified_rooms(&fleet);
        Ok(())
    }
}
