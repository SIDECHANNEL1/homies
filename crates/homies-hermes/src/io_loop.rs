//! Background WebSocket I/O loop, handshake reader, and frame dispatcher.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::sync::{broadcast, mpsc, oneshot, Mutex};
use tokio::time::{interval, timeout, MissedTickBehavior};
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, warn};

use crate::error::{HermesError, Result};
use crate::protocol::{
    notification_to_event, parse_ndjson_frames, server_request_to_event, GatewayEvent,
    GatewayReadyPayload, IncomingFrame, RpcErrorObject,
};

#[derive(Debug, Clone)]
pub(crate) enum RpcOutcomeError {
    Remote(RpcErrorObject),
    Transport(HermesError),
}

impl RpcOutcomeError {
    pub(crate) fn into_hermes_error(self) -> HermesError {
        match self {
            Self::Remote(err) => HermesError::RpcError {
                code: err.code,
                message: err.message,
            },
            Self::Transport(err) => err,
        }
    }
}

pub(crate) type PendingMap =
    Arc<Mutex<HashMap<String, oneshot::Sender<std::result::Result<Value, RpcOutcomeError>>>>>;

pub(crate) enum OutboundCommand {
    SendText {
        payload: String,
        ack: oneshot::Sender<Result<()>>,
    },
    Close {
        ack: oneshot::Sender<Result<()>>,
    },
}

pub(crate) struct IoLoopContext {
    pub pending: PendingMap,
    pub events_tx: broadcast::Sender<GatewayEvent>,
    pub connected: Arc<AtomicBool>,
    pub send_timeout: Duration,
    pub heartbeat_interval: Duration,
}

/// Read incoming WebSocket frames until `gateway.ready` arrives (direct or `event`-wrapped).
pub(crate) async fn wait_for_gateway_ready<S, R>(
    ws_sink: &mut S,
    ws_reader: &mut R,
) -> Result<(GatewayReadyPayload, Vec<IncomingFrame>)>
where
    S: SinkExt<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
    R: StreamExt<Item = std::result::Result<Message, tokio_tungstenite::tungstenite::Error>>
        + Unpin,
{
    let mut deferred = Vec::new();
    while let Some(item) = ws_reader.next().await {
        let msg = item.map_err(|err| HermesError::WebSocket(err.to_string()))?;
        match msg {
            Message::Text(text) => {
                let frames = parse_ndjson_frames(&text)?;
                let mut iter = frames.into_iter();
                while let Some(frame) = iter.next() {
                    if let IncomingFrame::Notification(notif) = frame {
                        if is_gateway_ready_notif(&notif) {
                            if let GatewayEvent::Ready(payload) = notification_to_event(notif)? {
                                deferred.extend(iter);
                                return Ok((payload, deferred));
                            }
                        } else {
                            deferred.push(IncomingFrame::Notification(notif));
                        }
                    } else {
                        deferred.push(frame);
                    }
                }
            }
            Message::Ping(payload) => {
                ws_sink
                    .send(Message::Pong(payload))
                    .await
                    .map_err(|err| HermesError::WebSocket(err.to_string()))?;
            }
            Message::Pong(_) => {}
            Message::Close(_) => return Err(HermesError::Closed),
            Message::Binary(_) | Message::Frame(_) => {
                return Err(HermesError::Protocol(
                    "unexpected binary frame before gateway.ready".to_string(),
                ));
            }
        }
    }
    Err(HermesError::Closed)
}

fn is_gateway_ready_notif(notif: &crate::protocol::RpcNotification) -> bool {
    if notif.method == "gateway.ready" {
        return true;
    }
    if notif.method == "event" {
        if let Some(params) = &notif.params {
            return params.get("type").and_then(Value::as_str) == Some("gateway.ready");
        }
    }
    false
}

/// Drive WebSocket reads, outbound writes, and periodic Ping heartbeats.
pub(crate) async fn run_io_loop<S, R>(
    mut ws_sink: S,
    mut ws_reader: R,
    mut outbound_rx: mpsc::Receiver<OutboundCommand>,
    initial_frames: Vec<IncomingFrame>,
    ctx: IoLoopContext,
) where
    S: SinkExt<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
    R: StreamExt<Item = std::result::Result<Message, tokio_tungstenite::tungstenite::Error>>
        + Unpin,
{
    for frame in initial_frames {
        dispatch_incoming_frame(frame, &ctx.pending, &ctx.events_tx).await;
    }

    let mut heartbeat = interval(ctx.heartbeat_interval);
    heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    heartbeat.tick().await;

    loop {
        tokio::select! {
            incoming = ws_reader.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => match parse_ndjson_frames(&text) {
                        Ok(frames) => {
                            for frame in frames {
                                dispatch_incoming_frame(frame, &ctx.pending, &ctx.events_tx).await;
                            }
                        }
                        Err(err) => warn!("ignoring malformed NDJSON frame: {err}"),
                    },
                    Some(Ok(Message::Ping(payload))) => {
                        if timeout(ctx.send_timeout, ws_sink.send(Message::Pong(payload))).await.is_err() {
                            warn!("timed out sending WebSocket pong");
                            break;
                        }
                    }
                    Some(Ok(Message::Pong(_))) => debug!("received WebSocket pong"),
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(Message::Binary(_) | Message::Frame(_))) => {
                        warn!("ignoring unexpected non-text WebSocket frame");
                    }
                    Some(Err(err)) => {
                        warn!("WebSocket receive error: {err}");
                        break;
                    }
                }
            }
            cmd = outbound_rx.recv() => {
                match cmd {
                    Some(OutboundCommand::SendText { payload, ack }) => {
                        let send_res = match timeout(
                            ctx.send_timeout,
                            ws_sink.send(Message::Text(payload.into())),
                        )
                        .await
                        {
                            Ok(Ok(())) => Ok(()),
                            Ok(Err(err)) => Err(HermesError::WebSocket(err.to_string())),
                            Err(_) => Err(HermesError::Timeout),
                        };
                        let failed = send_res.is_err();
                        let _ = ack.send(send_res);
                        if failed {
                            break;
                        }
                    }
                    Some(OutboundCommand::Close { ack }) => {
                        let _ = timeout(Duration::from_secs(3), ws_sink.send(Message::Close(None))).await;
                        let _ = ack.send(Ok(()));
                        break;
                    }
                    None => break,
                }
            }
            _ = heartbeat.tick() => {
                match timeout(ctx.send_timeout, ws_sink.send(Message::Ping(Default::default()))).await {
                    Ok(Ok(())) => debug!("sent WebSocket heartbeat ping"),
                    Ok(Err(err)) => {
                        warn!("heartbeat ping failed: {err}");
                        break;
                    }
                    Err(_) => {
                        warn!("heartbeat ping timed out");
                        break;
                    }
                }
            }
        }
    }

    ctx.connected.store(false, Ordering::SeqCst);
    let mut pending = ctx.pending.lock().await;
    for (_, waiter) in pending.drain() {
        let _ = waiter.send(Err(RpcOutcomeError::Transport(HermesError::Closed)));
    }
}

async fn dispatch_incoming_frame(
    frame: IncomingFrame,
    pending: &PendingMap,
    events_tx: &broadcast::Sender<GatewayEvent>,
) {
    match frame {
        IncomingFrame::Response(resp) => {
            let key = resp.id.to_key();
            if let Some(waiter) = pending.lock().await.remove(&key) {
                let outcome = match resp.error {
                    Some(err) => Err(RpcOutcomeError::Remote(err)),
                    None => Ok(resp.result.unwrap_or(Value::Null)),
                };
                let _ = waiter.send(outcome);
            } else {
                debug!("received JSON-RPC response for unknown id '{key}'");
            }
        }
        IncomingFrame::ServerRequest(req) => {
            let _ = events_tx.send(server_request_to_event(req));
        }
        IncomingFrame::Notification(notif) => match notification_to_event(notif) {
            Ok(event) => {
                let _ = events_tx.send(event);
            }
            Err(err) => warn!("failed converting gateway notification: {err}"),
        },
    }
}
