//! Unit and fallback tests for direct-chat history loading and `session.transcript`.

use futures_util::{SinkExt, StreamExt};
use homies_hermes::{
    parse_ndjson_frames, AgentEndpoint, GatewayCredentials, IncomingFrame, RpcResponse, WsAuth,
};
use homies_security::{MasterKey, MemoryKeyStore};
use serde_json::json;
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::engine::ConnectedGateway;
use crate::message_merge::build_optimistic_message;
use crate::state::GatewayRuntimeState;
use crate::store::LocalIndexStore;

#[test]
fn resume_snapshot_merges_rows_and_keeps_pending_send() {
    let mut chat = DirectChatRecord::new("dm:inst:s1", "local", "s1", "Chat");
    chat.messages.push(build_optimistic_message(
        "dm:inst:s1",
        "still sending",
        "sub-1",
        1,
        100,
        Vec::new(),
    ));
    let snap = json!({
        "session_id": "live-1",
        "execution_generation": 3,
        "message_count": 2,
        "messages": [
            {"role": "user", "text": "hi", "row_id": 10, "timestamp": 50.0},
            {"role": "assistant", "text": "hello", "row_id": 11, "timestamp": 51.0}
        ]
    });
    assert!(apply_resume_snapshot(&mut chat, &snap));
    assert_eq!(chat.runtime_session_id.as_deref(), Some("live-1"));
    assert_eq!(chat.execution_generation, 3);
    assert!(!chat.has_more);
    let ids: Vec<&str> = chat.messages.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["row:10", "row:11", "client:sub-1"]);
    assert_eq!(chat.messages[2].delivery_status.as_deref(), Some("pending"));

    // Reopening merges the same rows again without duplicating anything.
    assert!(apply_resume_snapshot(&mut chat, &snap));
    assert_eq!(chat.messages.len(), 3);
}

#[test]
fn resume_snapshot_without_rows_reports_nothing_merged() {
    let mut chat = DirectChatRecord::new("dm:inst:s1", "local", "s1", "Chat");
    assert!(!apply_resume_snapshot(
        &mut chat,
        &json!({"session_id": "live-1", "messages": []})
    ));
    assert_eq!(chat.runtime_session_id.as_deref(), Some("live-1"));
}

#[tokio::test]
async fn ws_session_transcript_fallback_loads_history_when_http_unavailable() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let mut ws = accept_hdr_async(stream, |req: &Request, mut resp: Response| {
                if let Some(proto) = req.headers().get("sec-websocket-protocol") {
                    if let Ok(val) = proto.to_str() {
                        if let Some(first) = val
                            .split(',')
                            .next()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            if let Ok(hv) = first.parse() {
                                resp.headers_mut().insert("sec-websocket-protocol", hv);
                            }
                        }
                    }
                }
                Ok(resp)
            })
            .await
            .unwrap();
            let ready = json!({
                "jsonrpc": "2.0",
                "method": "gateway.ready",
                "params": {"session_authority": true}
            });
            let _ = ws.send(Message::Text(format!("{ready}\n").into())).await;
            while let Some(Ok(Message::Text(txt))) = ws.next().await {
                for frame in parse_ndjson_frames(&txt).unwrap() {
                    if let IncomingFrame::ServerRequest(req) = frame {
                        let resp = match req.method.as_str() {
                            "session.resume" => RpcResponse::ok(
                                req.id,
                                json!({"session_id": "rt-1", "messages": []}),
                            ),
                            "session.transcript" => RpcResponse::ok(
                                req.id,
                                json!({
                                    "items": [
                                        {"row_id": 1, "role": "user", "text": "hello"},
                                        {"row_id": 2, "role": "assistant", "text": "world"}
                                    ],
                                    "next_cursor": "cur-2",
                                    "has_more": true
                                }),
                            ),
                            _ => RpcResponse::err(req.id, -32601, "unused", None),
                        };
                        let _ = ws
                            .send(Message::Text(resp.to_ndjson_line().unwrap().into()))
                            .await;
                    }
                }
            }
        }
    });

    let dir = tempdir().unwrap();
    let store =
        LocalIndexStore::open_at(dir.path().join("index.sqlite3"), MasterKey::generate()).unwrap();
    let engine = Arc::new(
        HomiesEngine::new(
            Arc::new(MemoryKeyStore::new()),
            store,
            MasterKey::generate(),
        )
        .unwrap(),
    );
    let ep_ws = AgentEndpoint::new("gw", "GW", format!("http://{addr}"));
    let http_ws = GatewayHttpClient::new(ep_ws, GatewayCredentials::default()).unwrap();
    let ws = engine
        .gateway_client
        .connect_with_http(&http_ws, &WsAuth::Token(String::new()))
        .await
        .unwrap();
    // Any attempted Conduit request is observable, including failed ones.
    let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ep = AgentEndpoint::new(
        "gw",
        "GW",
        format!("http://{}", probe.local_addr().unwrap()),
    );
    let http = GatewayHttpClient::new(ep, GatewayCredentials::default()).unwrap();
    engine.state.write().await.gateways.insert(
        "gw".into(),
        GatewayRuntimeState {
            endpoint_id: "gw".into(),
            connected: true,
            instance_id: Some("inst-1".into()),
            ..Default::default()
        },
    );
    engine.state.write().await.direct_chats.insert(
        "dm:inst-1:s1".into(),
        DirectChatRecord::new("dm:inst-1:s1", "gw", "s1", ""),
    );
    engine.connections.lock().await.insert(
        "gw".into(),
        ConnectedGateway {
            http,
            ws,
            ws_task: tokio::spawn(async {}),
            sync_lock: Default::default(),
            display_name: "GW".into(),
        },
    );

    engine
        .load_direct_history("dm:inst-1:s1", false)
        .await
        .unwrap();
    let st = engine.state.read().await;
    let chat = &st.direct_chats["dm:inst-1:s1"];
    assert_eq!(chat.messages.len(), 2);
    assert_eq!(chat.messages[0].text, "hello");
    assert_eq!(chat.messages[1].text, "world");
    assert_eq!(chat.transcript_cursor.as_deref(), Some("cur-2"));
    assert!(chat.has_more);
    drop(st);
    {
        let mut st = engine.state.write().await;
        st.open_conversation_id = Some("dm:inst-1:s1".into());
        st.locked = false;
        st.direct_chats
            .get_mut("dm:inst-1:s1")
            .unwrap()
            .messages
            .clear();
    }
    let lock = engine.connections.lock().await["gw"].sync_lock.clone();
    let held = lock.lock().await;
    let refresh = engine.refresh_open_direct_if_needed();
    tokio::pin!(refresh);
    tokio::select! {biased; result=&mut refresh=>panic!("dropped refresh: {result:?}"), ()=tokio::task::yield_now()=>{}}
    drop(held);
    tokio::time::timeout(std::time::Duration::from_secs(2), refresh)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        engine.state.read().await.direct_chats["dm:inst-1:s1"]
            .messages
            .len(),
        2
    );
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), probe.accept())
            .await
            .is_err()
    );
}

#[test]
fn nested_resume_info_hydrates_identity_without_closing_active_stream() {
    let mut chat = DirectChatRecord::new("dm:inst:original", "gw", "original", "Old");
    let snap = json!({"session_id":"live","info":{"stored_session_id":"stored","title":"Restored","model":"model-a","provider":"provider-a","reasoning_effort":"high","running":true}});
    assert!(!apply_resume_snapshot(&mut chat, &snap));
    assert_eq!(chat.conversation_id, "dm:inst:original");
    assert_eq!(chat.session_id, "stored");
    assert_eq!(chat.runtime_session_id.as_deref(), Some("live"));
    assert_eq!(chat.title, "Restored");
    assert_eq!(chat.model.as_deref(), Some("model-a"));
    assert_eq!(chat.provider.as_deref(), Some("provider-a"));
    assert_eq!(chat.reasoning_effort.as_deref(), Some("high"));
    assert!(chat.running);
    chat.streaming_text = "partial".into();
    apply_resume_snapshot(&mut chat, &json!({"info":{"model":" ","running":false}}));
    assert!(chat.running);
    assert_eq!(chat.streaming_text, "partial");
    assert_eq!(chat.model.as_deref(), Some("model-a"));
}
