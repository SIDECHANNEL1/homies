//! Engine initialization and background gateway synchronization.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use homies_hermes::{FleetRegistry, GatewayClient};
use homies_security::{KeyStore, MasterKey};
use tokio::sync::{broadcast, Mutex as AsyncMutex, RwLock};
use tokio::time::{interval, MissedTickBehavior};

use super::{gateway_cf_secret_account, gateway_secret_account, ConnectedGateway, HomiesEngine};
use crate::dto::{AppStateSnapshot, CoreEvent};
use crate::engine_gateways::is_loopback_url;
use crate::error::CoreResult;
use crate::state::{AppState, GatewayRuntimeState};
use crate::store::LocalIndexStore;
use crate::store_intents::OutboundIntent;
use crate::waiting_answers::WaitingAnswers;

const EVENT_CHANNEL_CAPACITY: usize = 512;
/// How often the open direct chat is reconciled with its server transcript.
const DIRECT_REFRESH_INTERVAL: Duration = Duration::from_secs(3);

impl Drop for ConnectedGateway {
    fn drop(&mut self) {
        self.ws_task.abort();
    }
}

impl Drop for HomiesEngine {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.sync_task.lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
        if let Ok(mut guard) = self.reconnect_tasks.lock() {
            for (_, handle) in guard.drain() {
                handle.abort();
            }
        }
    }
}

impl HomiesEngine {
    /// Initializes a new `HomiesEngine`, hydrating persisted gateways, prefs, drafts, and open intents.
    pub fn new(
        keystore: Arc<dyn KeyStore>,
        store: LocalIndexStore,
        master_key: MasterKey,
    ) -> CoreResult<Self> {
        let gateway_client = GatewayClient::new()?;
        let (events_tx, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);

        let mut initial_state = AppState::new(store.salvaged_from_corruption());
        initial_state.prefs = store.load_conversation_prefs()?;
        initial_state.drafts_text = store.load_all_drafts()?;
        for intent in store.load_open_intents()? {
            initial_state
                .open_intents
                .insert(intent.intent_id.clone(), intent);
        }

        let mut fleet = FleetRegistry::new();
        let known_identities = store.load_gateway_identities()?;
        for endpoint in store.load_agent_endpoints()? {
            let id = endpoint.id.clone();
            let loopback = is_loopback_url(&endpoint.base_http_url);
            let has_stored_secret = keystore
                .get_secret(&gateway_secret_account(&id))
                .ok()
                .flatten()
                .is_some_and(|s| !s.trim().is_empty());
            let has_cf_access_secret = endpoint.cf_access_client_id.is_some()
                && keystore
                    .get_secret(&gateway_cf_secret_account(&id))
                    .ok()
                    .flatten()
                    .is_some_and(|s| !s.trim().is_empty());
            fleet.upsert(endpoint)?;
            initial_state.gateways.insert(
                id.clone(),
                GatewayRuntimeState {
                    last_known_instance_id: known_identities.get(&id).cloned(),
                    endpoint_id: id,
                    loopback,
                    has_stored_secret,
                    has_cf_access_secret,
                    ..Default::default()
                },
            );
        }

        let salvaged_event = if store.salvaged_from_corruption() {
            Some(CoreEvent::IndexSalvaged {
                path: store.path().display().to_string(),
                reason: "SQLite local index rebuilt after PRAGMA quick_check failure".to_string(),
            })
        } else {
            None
        };

        let persisted_passcode_wrap = store.load_passcode_wrap()?;
        let state = Arc::new(RwLock::new(initial_state));

        let engine = Self {
            gateway_client,
            fleet: Mutex::new(fleet),
            gateway_commands: AsyncMutex::new(()),
            connections: AsyncMutex::new(HashMap::new()),
            keystore,
            store: Mutex::new(store),
            state,
            events_tx,
            passcode_wrap: Mutex::new(persisted_passcode_wrap),
            master_key,
            direct_refresh: Default::default(),
            waiting_answers: Mutex::new(WaitingAnswers::default()),
            in_flight_intents: Mutex::new(HashSet::new()),
            sync_task: Mutex::new(None),
            reconnect_tasks: Mutex::new(HashMap::new()),
        };

        if let Some(ev) = salvaged_event {
            engine.emit(ev);
        }
        Ok(engine)
    }

    /// Subscribe to engine broadcast events.
    pub fn subscribe(&self) -> broadcast::Receiver<CoreEvent> {
        self.events_tx.subscribe()
    }

    /// Return a consistent UI snapshot of the current engine state.
    pub async fn snapshot(&self) -> AppStateSnapshot {
        let fleet = self.fleet.lock().expect("fleet lock").clone();
        self.state.read().await.snapshot(&fleet)
    }

    /// Configure whether session discovery includes hidden sessions from `session.list`.
    pub async fn set_include_hidden_sessions(&self, include_hidden: bool) {
        self.state.write().await.include_hidden_sessions = include_hidden;
    }

    /// Return all currently hydrated open outbound intents.
    pub async fn open_intents(&self) -> Vec<OutboundIntent> {
        self.state
            .read()
            .await
            .open_intents
            .values()
            .cloned()
            .collect()
    }

    pub(crate) fn emit(&self, event: CoreEvent) {
        let _ = self.events_tx.send(event);
    }

    pub(crate) fn publish_event(&self, event: CoreEvent) -> CoreEvent {
        self.emit(event.clone());
        event
    }

    pub(crate) async fn emit_state(&self) {
        let snap = self.snapshot().await;
        self.emit(CoreEvent::StateUpdated {
            snapshot: Box::new(snap),
        });
    }

    /// Return the number of registered gateways in the fleet.
    pub fn gateway_count(&self) -> usize {
        self.fleet.lock().expect("fleet lock").list().len()
    }

    /// Starts the background loop: 2s active-room poll, 10s fleet sync, and a 3s refresh of
    /// the open direct chat. One task runs all three, so they never overlap each other.
    pub fn start_background_sync(self: &Arc<Self>) {
        let mut guard = self.sync_task.lock().expect("sync_task lock");
        if guard.is_some() {
            return;
        }
        let weak = Arc::downgrade(self);
        let handle = tokio::spawn(async move {
            let mut ticker = interval(Duration::from_secs(2));
            let mut direct_ticker = interval(DIRECT_REFRESH_INTERVAL);
            direct_ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
            ticker.tick().await;
            direct_ticker.tick().await;
            let mut tick_count: u64 = 0;
            loop {
                let direct_due = tokio::select! {
                    _ = ticker.tick() => false,
                    _ = direct_ticker.tick() => true,
                };
                let Some(engine) = weak.upgrade() else {
                    break;
                };
                if engine.state.read().await.locked {
                    continue;
                }
                if direct_due {
                    let _ = engine.refresh_open_direct_if_needed().await;
                    continue;
                }
                tick_count = tick_count.wrapping_add(1);
                if tick_count.is_multiple_of(5) {
                    let _ = engine.refresh_all_gateways().await;
                } else {
                    let _ = engine.sync_open_group_if_needed().await;
                }
            }
        });
        *guard = Some(handle);
    }

    /// Auto-connect all enabled gateways on startup in parallel.
    pub async fn auto_connect_gateways(self: &Arc<Self>) {
        if self.state.read().await.locked {
            return;
        }
        let ids: Vec<String> = {
            let fleet = self.fleet.lock().expect("fleet lock");
            fleet
                .enabled_endpoints()
                .into_iter()
                .map(|ep| ep.id.clone())
                .collect()
        };
        let mut tasks = Vec::new();
        for id in ids {
            let eng = Arc::clone(self);
            tasks.push(tokio::spawn(async move {
                if let Err(err) = eng.connect_gateway(&id).await {
                    let clean = homies_hermes::redact_sensitive_error(&err.to_string(), &[]);
                    tracing::warn!(gateway = %id, error = %clean, "startup auto-connect failed");
                }
            }));
        }
        for t in tasks {
            let _ = t.await;
        }
    }
}
