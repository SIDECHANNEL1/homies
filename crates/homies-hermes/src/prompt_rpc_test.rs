//! Unit and loopback WebSocket tests for `prompt.submit` and `prompt.receipt`.

use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::auth::{GatewayCredentials, GatewayHttpClient, WsAuth};
use crate::client::GatewayClient;
use crate::protocol::{IncomingFrame, RpcResponse};
use crate::registry::AgentEndpoint;

fn request<'a>(attachments: &'a [PromptAttachment]) -> PromptSubmitRequest<'a> {
    PromptSubmitRequest {
        session_id: "s-1",
        text: "hello",
        submission_id: Some("sub-1"),
        profile: Some(" yumeko "),
        attachments,
        queued: false,
        model_override: None,
    }
}

#[test]
fn canonical_params_carry_idempotency_keys_profile_and_attachments() {
    let files = [PromptAttachment {
        path: "/cache/a.png".into(),
        mime: "image/png".into(),
    }];
    let params = build_prompt_submit_params(true, &request(&files)).unwrap();
    assert_eq!(
        params,
        json!({
            "session_id": "s-1",
            "text": "hello",
            "profile": "yumeko",
            "surface": "desktop",
            "submission_id": "sub-1",
            "input_id": "sub-1",
            "attachments": [{"path": "/cache/a.png", "mime": "image/png"}],
        })
    );
}

#[test]
fn canonical_params_include_queued_and_model_override_object_when_set() {
    let req = PromptSubmitRequest {
        queued: true,
        model_override: Some(" gpt-5 "),
        ..request(&[])
    };
    let params = build_prompt_submit_params(true, &req).unwrap();
    assert_eq!(
        params,
        json!({
            "session_id": "s-1",
            "text": "hello",
            "profile": "yumeko",
            "surface": "desktop",
            "submission_id": "sub-1",
            "input_id": "sub-1",
            "queued": true,
            "model_override": {"model": "gpt-5"},
        })
    );
}

#[test]
fn standalone_params_preserve_queued_and_refuse_attachments_or_model_override() {
    let queued_req = PromptSubmitRequest {
        queued: true,
        model_override: None,
        ..request(&[])
    };
    let params = build_prompt_submit_params(false, &queued_req).unwrap();
    assert_eq!(
        params,
        json!({
            "session_id": "s-1",
            "text": "hello",
            "profile": "yumeko",
            "queued": true,
        })
    );

    let override_req = PromptSubmitRequest {
        model_override: Some("gpt-5"),
        ..request(&[])
    };
    assert!(build_prompt_submit_params(false, &override_req).is_err());

    let files = [PromptAttachment {
        path: "/cache/a.png".into(),
        mime: "image/png".into(),
    }];
    assert!(build_prompt_submit_params(false, &request(&files)).is_err());
}

#[test]
fn admission_parses_canonical_and_legacy_receipts() {
    let canonical = PromptAdmission::from_value(&json!({
        "admission_id": "adm-9",
        "ref": {"profile_id": "default", "session_id": "stored-1"},
        "sequence": 4,
        "status": "queued",
        "outcome": null,
        "authority_epoch": 2,
        "execution_generation": 7
    }));
    assert_eq!(canonical.admission_id.as_deref(), Some("adm-9"));
    assert_eq!(canonical.session_id.as_deref(), Some("stored-1"));
    assert_eq!(canonical.sequence, Some(4));
    assert_eq!(canonical.execution_generation, Some(7));
    assert!(canonical.is_acknowledged());

    let legacy = PromptAdmission::from_value(&json!({"status": "streaming", "user_row_id": 31}));
    assert_eq!(legacy.user_row_id, Some(31));
    assert!(legacy.is_acknowledged());
    assert!(!PromptAdmission::from_value(&json!({"voice_stopped": true})).is_acknowledged());
}

#[test]
fn turn_receipt_reads_persisted_turn_and_envelope() {
    let payload = json!({
        "text": "done",
        "persisted_turn": {
            "row_ids": [40, 41, 42],
            "complete": true,
            "user_row_id": 40,
            "final_assistant_row_id": 42,
            "submission_id": "sub-1"
        }
    });
    let envelope = json!({"type": "message.complete", "seq": 88, "admission_id": "adm-9"});
    let receipt = TurnReceipt::from_event(&payload, Some(&envelope));
    assert_eq!(receipt.event_seq, Some(88));
    assert_eq!(receipt.admission_id.as_deref(), Some("adm-9"));
    assert_eq!(receipt.submission_id.as_deref(), Some("sub-1"));
    assert_eq!(receipt.user_row_id, Some(40));
    assert_eq!(receipt.assistant_row_id, Some(42));
    assert_eq!(receipt.message_id, None);

    let bare = TurnReceipt::from_event(&json!({"text": "x", "id": 5}), None);
    assert_eq!(bare.message_id.as_deref(), Some("5"));
    assert_eq!(bare.event_seq, None);
}

#[test]
fn prompt_receipt_parses_all_outcomes() {
    let queued = PromptReceipt::from_value(&json!({
        "admission_id": "adm-1",
        "status": "queued",
        "ref": {"session_id": "s-1"},
        "submission_id": "sub-1",
        "execution_generation": 2
    }));
    assert_eq!(queued.outcome, PromptOutcome::Queued);
    assert!(!queued.is_terminal());
    assert_eq!(queued.session_id.as_deref(), Some("s-1"));
    assert_eq!(queued.submission_id.as_deref(), Some("sub-1"));
    assert_eq!(queued.execution_generation, Some(2));

    let running = PromptReceipt::from_value(&json!({
        "admission_id": "adm-2",
        "status": "running",
        "result": null
    }));
    assert_eq!(running.outcome, PromptOutcome::Running);
    assert!(!running.is_terminal());

    let completed = PromptReceipt::from_value(&json!({
        "admission_id": "adm-3",
        "status": "completed",
        "result": {
            "outcome": "completed",
            "persisted_turn": {
                "user_row_id": 10,
                "final_assistant_row_id": 11,
                "submission_id": "sub-3"
            }
        }
    }));
    assert_eq!(completed.outcome, PromptOutcome::Completed);
    assert!(completed.is_terminal());
    assert_eq!(completed.user_row_id, Some(10));
    assert_eq!(completed.assistant_row_id, Some(11));
    assert_eq!(completed.submission_id.as_deref(), Some("sub-3"));

    let unprocessed_failed = PromptReceipt::from_value(&json!({
        "admission_id": "adm-4",
        "status": "failed",
        "result": {
            "outcome": "failed",
            "failure_reason": "rate_limit",
            "failure_code": "429",
            "failure_retryable": true,
            "partial_side_effects": false,
            "user_row_id": 12
        }
    }));
    assert_eq!(unprocessed_failed.outcome, PromptOutcome::Failed);
    assert!(unprocessed_failed.is_terminal());
    assert!(!unprocessed_failed.is_partial_failure());
    assert_eq!(
        unprocessed_failed.failure_reason.as_deref(),
        Some("rate_limit")
    );
    assert_eq!(unprocessed_failed.failure_code.as_deref(), Some("429"));
    assert_eq!(unprocessed_failed.failure_retryable, Some(true));
    assert_eq!(unprocessed_failed.user_row_id, Some(12));
    assert_eq!(unprocessed_failed.assistant_row_id, None);

    let partial_failed = PromptReceipt::from_value(&json!({
        "admission_id": "adm-5",
        "status": "failed",
        "failure_reason": "tool failed midway",
        "failure_retryable": false,
        "partial_side_effects": true,
        "user_row_id": 20,
        "assistant_row_id": 21
    }));
    assert_eq!(partial_failed.outcome, PromptOutcome::Failed);
    assert!(partial_failed.is_partial_failure());
    assert_eq!(partial_failed.failure_retryable, Some(false));
    assert_eq!(partial_failed.user_row_id, Some(20));
    assert_eq!(partial_failed.assistant_row_id, Some(21));

    let interrupted = PromptReceipt::from_value(&json!({
        "admission_id": "adm-6",
        "status": "cancelled",
        "result": {
            "outcome": "interrupted",
            "user_row_id": 30
        }
    }));
    assert_eq!(interrupted.outcome, PromptOutcome::Interrupted);
    assert!(interrupted.is_terminal());
    assert_eq!(interrupted.user_row_id, Some(30));
}

#[tokio::test]
async fn prompt_receipt_rpc_round_trips_over_ws() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        // Echo the client's requested subprotocol, as a real Hermes gateway does.
        let mut ws = tokio_tungstenite::accept_hdr_async(
            stream,
            |req: &tokio_tungstenite::tungstenite::handshake::server::Request,
             mut resp: tokio_tungstenite::tungstenite::handshake::server::Response| {
                if let Some(proto) = req.headers().get("sec-websocket-protocol") {
                    if let Ok(value) = proto.to_str() {
                        let first = value.split(',').next().unwrap_or("").trim();
                        if !first.is_empty() {
                            if let Ok(hv) = first.parse() {
                                resp.headers_mut().insert("sec-websocket-protocol", hv);
                            }
                        }
                    }
                }
                Ok(resp)
            },
        )
        .await
        .unwrap();
        let ready = json!({
            "jsonrpc": "2.0",
            "method": "gateway.ready",
            "params": {"session_authority": true}
        });
        ws.send(Message::Text(format!("{ready}\n").into()))
            .await
            .unwrap();

        while let Some(Ok(Message::Text(txt))) = ws.next().await {
            for frame in crate::protocol::parse_ndjson_frames(&txt).unwrap() {
                if let IncomingFrame::ServerRequest(req) = frame {
                    assert_eq!(req.method, "prompt.receipt");
                    assert_eq!(
                        req.params,
                        Some(json!({"admission_id": "adm-99", "include_result": true}))
                    );
                    let resp = RpcResponse::ok(
                        req.id,
                        json!({
                            "admission_id": "adm-99",
                            "status": "failed",
                            "result": {
                                "outcome": "failed",
                                "failure_reason": "upstream error",
                                "failure_retryable": true,
                                "user_row_id": 55,
                                "assistant_row_id": null
                            }
                        }),
                    )
                    .to_ndjson_line()
                    .unwrap();
                    ws.send(Message::Text(resp.into())).await.unwrap();
                    return;
                }
            }
        }
    });

    let ep = AgentEndpoint::new("gw", "GW", format!("http://{addr}"));
    let http = GatewayHttpClient::new(ep, GatewayCredentials::default()).unwrap();
    let client = GatewayClient::new().unwrap();
    let conn = client
        .connect_with_http(&http, &WsAuth::Token(String::new()))
        .await
        .unwrap();

    let receipt = conn.prompt_receipt("adm-99", true).await.unwrap();
    assert_eq!(receipt.admission_id.as_deref(), Some("adm-99"));
    assert_eq!(receipt.outcome, PromptOutcome::Failed);
    assert_eq!(receipt.failure_reason.as_deref(), Some("upstream error"));
    assert_eq!(receipt.failure_retryable, Some(true));
    assert_eq!(receipt.user_row_id, Some(55));
    assert_eq!(receipt.assistant_row_id, None);

    conn.close().await.unwrap();
    server.await.unwrap();
}
