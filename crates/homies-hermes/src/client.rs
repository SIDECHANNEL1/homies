//! Async WebSocket JSON-RPC 2.0 client for Hermes Agent `hermes-gateway-v1`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::sync::{broadcast, mpsc, oneshot, Mutex};
use tokio::time::timeout;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::HeaderValue;
use tokio_tungstenite::tungstenite::Message;

use crate::auth::{GatewayHttpClient, WsAuth};
use crate::endpoint_url::redact_sensitive_error;
use crate::error::{HermesError, Result};
use crate::io_loop::{
    run_io_loop, wait_for_gateway_ready, IoLoopContext, OutboundCommand, PendingMap,
    RpcOutcomeError,
};
use crate::protocol::{
    ClientCapabilities, GatewayEvent, GatewayReadyPayload, RpcId, RpcNotification, RpcRequest,
    GATEWAY_SUBPROTOCOL, GATEWAY_TICKET_SUBPROTOCOL_PREFIX,
};
use crate::registry::AgentEndpoint;
use crate::rpc_compat::SessionDialect;
use crate::runtime_rpc::RuntimeDescription;
use crate::ticket::{
    build_http_client, classify_ws_connect_error, ensure_rustls_provider, mint_gateway_ticket,
};

const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(25);
const DEFAULT_EVENT_CHANNEL_CAPACITY: usize = 256;
const OUTBOUND_QUEUE_CAPACITY: usize = 128;
const SEC_WEBSOCKET_PROTOCOL_HEADER: &str = "Sec-WebSocket-Protocol";

/// Tunable timeouts and channel sizes for `GatewayClient`.
#[derive(Debug, Clone)]
pub struct GatewayConfig {
    pub handshake_timeout: Duration,
    pub request_timeout: Duration,
    pub heartbeat_interval: Duration,
    pub event_channel_capacity: usize,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            heartbeat_interval: DEFAULT_HEARTBEAT_INTERVAL,
            event_channel_capacity: DEFAULT_EVENT_CHANNEL_CAPACITY,
        }
    }
}

/// Reusable factory that establishes `hermes-gateway-v1` WebSocket connections.
#[derive(Debug, Clone)]
pub struct GatewayClient {
    http: reqwest::Client,
    config: GatewayConfig,
}

impl GatewayClient {
    pub fn new() -> Result<Self> {
        Self::with_config(GatewayConfig::default())
    }

    pub fn with_config(config: GatewayConfig) -> Result<Self> {
        let http = build_http_client()?;
        Ok(Self { http, config })
    }

    pub fn with_http_client(http: reqwest::Client, config: GatewayConfig) -> Self {
        ensure_rustls_provider();
        Self { http, config }
    }

    pub fn config(&self) -> &GatewayConfig {
        &self.config
    }

    /// Connect using an authenticated `GatewayHttpClient` and its minted `WsAuth`.
    pub async fn connect_with_http(
        &self,
        http_client: &GatewayHttpClient,
        ws_auth: &WsAuth,
    ) -> Result<GatewayConnection> {
        ensure_rustls_provider();
        let endpoint = http_client.endpoint();
        endpoint.validate()?;

        let (ws_url, subprotocols) = match ws_auth {
            WsAuth::Ticket(ticket) => {
                let clean = ticket.trim();
                if clean.is_empty() {
                    return Err(HermesError::Protocol(
                        "gateway ticket must not be empty".to_string(),
                    ));
                }
                (
                    endpoint.ws_url_with_query("ticket", clean)?,
                    format!("{GATEWAY_SUBPROTOCOL}, {GATEWAY_TICKET_SUBPROTOCOL_PREFIX}{clean}"),
                )
            }
            WsAuth::Token(token) => {
                let clean = token.trim();
                let url = if clean.is_empty() {
                    endpoint.ws_url()?
                } else {
                    endpoint.ws_url_with_query("token", clean)?
                };
                (url, GATEWAY_SUBPROTOCOL.to_string())
            }
        };

        let mut request = ws_url.as_str().into_client_request().map_err(|err| {
            HermesError::InvalidEndpoint(redact_sensitive_error(&err.to_string(), &[]))
        })?;

        let header_value = HeaderValue::from_str(&subprotocols).map_err(|_| {
            HermesError::Protocol("invalid Sec-WebSocket-Protocol header".to_string())
        })?;
        request
            .headers_mut()
            .insert(SEC_WEBSOCKET_PROTOCOL_HEADER, header_value);
        http_client.apply_ws_headers(request.headers_mut());

        self.finish_ws_handshake(endpoint, request, false).await
    }

    /// Mint a single-use socket ticket over HTTP with `X-Hermes-Session-Token`, then connect.
    pub async fn connect(
        &self,
        endpoint: &AgentEndpoint,
        session_token: &str,
    ) -> Result<GatewayConnection> {
        let minted = mint_gateway_ticket(&self.http, endpoint, session_token).await?;
        self.connect_with_ticket(endpoint, &minted.ticket).await
    }

    /// Connect to an endpoint using an already-minted single-use gateway ticket.
    pub async fn connect_with_ticket(
        &self,
        endpoint: &AgentEndpoint,
        ticket: &str,
    ) -> Result<GatewayConnection> {
        ensure_rustls_provider();
        endpoint.validate()?;

        let clean_ticket = ticket.trim();
        if clean_ticket.is_empty() {
            return Err(HermesError::Protocol(
                "gateway ticket must not be empty".to_string(),
            ));
        }

        let ws_url = endpoint.ws_url_with_query("ticket", clean_ticket)?;
        let mut request = ws_url.as_str().into_client_request().map_err(|err| {
            HermesError::InvalidEndpoint(redact_sensitive_error(&err.to_string(), &[]))
        })?;

        let subprotocols =
            format!("{GATEWAY_SUBPROTOCOL}, {GATEWAY_TICKET_SUBPROTOCOL_PREFIX}{clean_ticket}");
        let header_value = HeaderValue::from_str(&subprotocols).map_err(|_| {
            HermesError::Protocol("invalid Sec-WebSocket-Protocol header".to_string())
        })?;
        request
            .headers_mut()
            .insert(SEC_WEBSOCKET_PROTOCOL_HEADER, header_value);

        self.finish_ws_handshake(endpoint, request, true).await
    }

    async fn finish_ws_handshake(
        &self,
        endpoint: &AgentEndpoint,
        request: tokio_tungstenite::tungstenite::http::Request<()>,
        require_subprotocol_echo: bool,
    ) -> Result<GatewayConnection> {
        let (ws_stream, http_response) =
            timeout(self.config.handshake_timeout, connect_async(request))
                .await
                .map_err(|_| HermesError::Timeout)?
                .map_err(classify_ws_connect_error)?;

        if let Some(selected) = http_response.headers().get(SEC_WEBSOCKET_PROTOCOL_HEADER) {
            let negotiated = selected.to_str().map_err(|err| {
                HermesError::Protocol(format!("invalid negotiated subprotocol header: {err}"))
            })?;
            if negotiated != GATEWAY_SUBPROTOCOL {
                return Err(HermesError::Protocol(format!(
                    "unexpected negotiated subprotocol '{negotiated}'; expected '{GATEWAY_SUBPROTOCOL}'"
                )));
            }
        } else if require_subprotocol_echo {
            return Err(HermesError::Protocol(format!(
                "missing negotiated '{SEC_WEBSOCKET_PROTOCOL_HEADER}' header; expected '{GATEWAY_SUBPROTOCOL}'"
            )));
        }

        let (mut ws_sink, mut ws_reader) = ws_stream.split();
        let (ready_payload, trailing_frames) = timeout(
            self.config.handshake_timeout,
            wait_for_gateway_ready(&mut ws_sink, &mut ws_reader),
        )
        .await
        .map_err(|_| HermesError::Timeout)??;

        let caps = ClientCapabilities {
            server_requests: true,
        };
        let caps_params = serde_json::to_value(caps).map_err(|err| {
            HermesError::Protocol(format!("failed to encode client.capabilities: {err}"))
        })?;
        let caps_line =
            RpcNotification::new("client.capabilities", Some(caps_params)).to_ndjson_line()?;
        timeout(
            self.config.request_timeout,
            ws_sink.send(Message::Text(caps_line.into())),
        )
        .await
        .map_err(|_| HermesError::Timeout)?
        .map_err(|err| HermesError::WebSocket(format!("failed sending capabilities: {err}")))?;

        let (events_tx, _) = broadcast::channel(self.config.event_channel_capacity.max(16));
        let (outbound_tx, outbound_rx) = mpsc::channel(OUTBOUND_QUEUE_CAPACITY);
        let pending = Arc::new(Mutex::new(HashMap::new()));
        let connected = Arc::new(AtomicBool::new(true));

        let io_ctx = IoLoopContext {
            pending: Arc::clone(&pending),
            events_tx: events_tx.clone(),
            connected: Arc::clone(&connected),
            send_timeout: self.config.request_timeout,
            heartbeat_interval: self.config.heartbeat_interval,
        };
        tokio::spawn(run_io_loop(
            ws_sink,
            ws_reader,
            outbound_rx,
            trailing_frames,
            io_ctx,
        ));

        Ok(GatewayConnection {
            inner: Arc::new(ConnectionInner {
                endpoint_id: endpoint.id.clone(),
                ready: ready_payload,
                outbound_tx,
                pending,
                events_tx,
                next_req_id: AtomicU64::new(1),
                request_timeout: self.config.request_timeout,
                connected,
                runtime_description: std::sync::RwLock::new(None),
                learned_dialect: std::sync::RwLock::new(None),
            }),
        })
    }
}

/// Active `hermes-gateway-v1` WebSocket JSON-RPC connection.
#[derive(Debug, Clone)]
pub struct GatewayConnection {
    inner: Arc<ConnectionInner>,
}

#[derive(Debug)]
struct ConnectionInner {
    endpoint_id: String,
    ready: GatewayReadyPayload,
    outbound_tx: mpsc::Sender<OutboundCommand>,
    pending: PendingMap,
    events_tx: broadcast::Sender<GatewayEvent>,
    next_req_id: AtomicU64,
    request_timeout: Duration,
    connected: Arc<AtomicBool>,
    runtime_description: std::sync::RwLock<Option<RuntimeDescription>>,
    learned_dialect: std::sync::RwLock<Option<SessionDialect>>,
}

impl GatewayConnection {
    pub fn endpoint_id(&self) -> &str {
        &self.inner.endpoint_id
    }

    pub fn ready_payload(&self) -> &GatewayReadyPayload {
        &self.inner.ready
    }

    /// Return the cached `runtime.describe` payload for this connection, if fetched.
    pub fn runtime_description(&self) -> Option<RuntimeDescription> {
        self.inner
            .runtime_description
            .read()
            .expect("runtime_description read lock")
            .clone()
    }

    /// Cache a `runtime.describe` payload on this connection.
    pub fn set_runtime_description(&self, desc: RuntimeDescription) {
        *self
            .inner
            .runtime_description
            .write()
            .expect("runtime_description write lock") = Some(desc);
    }

    pub(crate) fn learned_dialect(&self) -> Option<SessionDialect> {
        *self
            .inner
            .learned_dialect
            .read()
            .expect("learned_dialect read lock")
    }

    pub(crate) fn set_learned_dialect(&self, dialect: SessionDialect) {
        *self
            .inner
            .learned_dialect
            .write()
            .expect("learned_dialect write lock") = Some(dialect);
    }

    /// Resolve this connection's session validator dialect: learned wire validation first,
    /// then explicit `runtime.describe` capability, then initial `gateway.ready` hint.
    pub(crate) fn effective_dialect(&self) -> SessionDialect {
        if let Some(learned) = self.learned_dialect() {
            return learned;
        }
        if let Some(explicit) = self
            .runtime_description()
            .and_then(|rt| rt.explicit_session_dialect())
        {
            return explicit;
        }
        if self.inner.ready.session_authority {
            SessionDialect::Canonical
        } else {
            SessionDialect::Standalone
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<GatewayEvent> {
        self.inner.events_tx.subscribe()
    }

    pub fn is_connected(&self) -> bool {
        self.inner.connected.load(Ordering::SeqCst)
    }

    pub async fn call_rpc(&self, method: &str, params: Option<Value>) -> Result<Value> {
        self.call_rpc_detailed(method, params)
            .await
            .map_err(RpcOutcomeError::into_hermes_error)
    }

    pub(crate) async fn call_rpc_detailed(
        &self,
        method: &str,
        params: Option<Value>,
    ) -> std::result::Result<Value, RpcOutcomeError> {
        if !self.is_connected() {
            return Err(RpcOutcomeError::Transport(HermesError::Disconnected));
        }
        let id = RpcId::from(self.inner.next_req_id.fetch_add(1, Ordering::Relaxed));
        let key = id.to_key();
        let line = RpcRequest::new(id, method, params)
            .to_ndjson_line()
            .map_err(RpcOutcomeError::Transport)?;

        let (resp_tx, resp_rx) = oneshot::channel();
        self.inner.pending.lock().await.insert(key.clone(), resp_tx);

        if let Err(err) = self.send_raw_text(line).await {
            self.inner.pending.lock().await.remove(&key);
            return Err(RpcOutcomeError::Transport(err));
        }

        match timeout(self.inner.request_timeout, resp_rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(RpcOutcomeError::Transport(HermesError::Closed)),
            Err(_) => {
                self.inner.pending.lock().await.remove(&key);
                Err(RpcOutcomeError::Transport(HermesError::Timeout))
            }
        }
    }

    pub async fn close(&self) -> Result<()> {
        if !self.is_connected() {
            return Ok(());
        }
        let (ack_tx, ack_rx) = oneshot::channel();
        if self
            .inner
            .outbound_tx
            .send(OutboundCommand::Close { ack: ack_tx })
            .await
            .is_err()
        {
            self.inner.connected.store(false, Ordering::SeqCst);
            return Ok(());
        }
        let _ = timeout(Duration::from_secs(5), ack_rx).await;
        self.inner.connected.store(false, Ordering::SeqCst);
        Ok(())
    }

    pub(crate) async fn send_raw_text(&self, payload: String) -> Result<()> {
        let (ack_tx, ack_rx) = oneshot::channel();
        timeout(
            self.inner.request_timeout,
            self.inner.outbound_tx.send(OutboundCommand::SendText {
                payload,
                ack: ack_tx,
            }),
        )
        .await
        .map_err(|_| HermesError::Timeout)?
        .map_err(|_| HermesError::Disconnected)?;

        match timeout(self.inner.request_timeout, ack_rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(HermesError::Closed),
            Err(_) => Err(HermesError::Timeout),
        }
    }
}
