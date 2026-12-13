//! Transport-level tests for missing receipts after ambiguous delivery.
use super::*;

const CID: &str = "dm:inst-1:s-1";
fn running_chat() -> DirectChatRecord {
    let mut chat = DirectChatRecord::new(CID, "gw", "s-1", "Chat");
    chat.runtime_session_id = Some("rt-1".into());
    chat.replay_epoch = Some("ep-1".into());
    chat
}
fn idle_snapshot() -> Value {
    json!({"session_id":"rt-1","replay_epoch":"ep-1", "info":{"stored_session_id":"s-1","running":false},"messages":[
 {"role":"user","text":"hi","submission_id":"wire-1","row_id":10},
 {"role":"assistant","text":"recovered","row_id":11}]})
}
async fn send(engine: &Arc<HomiesEngine>) {
    engine
        .dispatch(CoreCommand::SendMessage {
            conversation_id: CID.into(),
            text: "hi".into(),
            thread_id: None,
            model: None,
            reasoning_effort: None,
            attachments: vec![],
            intent_id: Some("wire-1".into()),
        })
        .await
        .unwrap();
}
#[tokio::test]
async fn dropped_submit_then_idle_resume_recovers_once() {
    let engine = setup_engine(250).await;
    let mut resumes = 0;
    let (url, log) = spawn_reconcile_gateway(true, move |method, _| match method {
        "session.resume" => {
            resumes += 1;
            if resumes == 1 {
                Ok(json!({"session_id":"rt-1","replay_epoch":"ep-1","running":true}))
            } else {
                Ok(idle_snapshot())
            }
        }
        "session.events.since" => Ok(json!({"events":[]})),
        _ => Err((-32601, "unavailable".into())),
    })
    .await;
    attach_gw(&engine, "gw", &url).await;
    engine
        .state
        .write()
        .await
        .direct_chats
        .insert(CID.into(), running_chat());
    send(&engine).await;
    {
        let st = engine.state.read().await;
        let chat = &st.direct_chats[CID];
        assert!(chat.running);
        assert!(chat.active_admission_id.is_none());
        assert!(st.open_intents["wire-1"].payload.admission_id.is_none());
        assert_ne!(chat.messages[0].delivery_status.as_deref(), Some("failed"));
    }
    let ws = engine.clone_ws("gw").await.unwrap();
    for _ in 0..2 {
        engine.reconcile_chat_with_ws(CID, &ws).await.unwrap();
    }
    let st = engine.state.read().await;
    let chat = &st.direct_chats[CID];
    assert!(!chat.running);
    assert!(chat.active_admission_id.is_none());
    assert!(!st.open_intents.contains_key("wire-1"));
    assert_eq!(
        chat.messages
            .iter()
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>(),
        ["hi", "recovered"]
    );
    let calls = log.lock().unwrap();
    assert_eq!(
        calls.iter().filter(|(m, _)| m == "prompt.submit").count(),
        1
    );
    assert!(calls.iter().any(|(m, _)| m == "prompt.receipt"));
}
#[tokio::test]
async fn missing_receipt_closes_only_fresh_matching_idle_turn() {
    for (delta, close) in [
        (json!({"running":false}), true),
        (json!({"execution_generation":1}), false),
        (json!({"last_seq":1}), false),
        (json!({"session_id":"unrelated"}), false),
        (json!({"profile":"other"}), false),
        (json!({"info":{}}), false),
    ] {
        let engine = setup_engine(2000).await;
        let mut snapshot = idle_snapshot();
        snapshot
            .as_object_mut()
            .unwrap()
            .extend(delta.as_object().unwrap().clone());
        let (url, log) = spawn_reconcile_gateway(false, move |method, _| match method {
            "session.resume" => Ok(snapshot.clone()),
            "session.events.since" => Ok(json!({"events":[]})),
            "prompt.receipt" => Ok(json!({})),
            _ => Err((-32601, "unsupported".into())),
        })
        .await;
        attach_gw(&engine, "gw", &url).await;
        let mut chat = running_chat();
        chat.running = true;
        chat.active_admission_id = Some("adm-real".into());
        chat.last_event_seq = 4;
        chat.execution_generation = 2;
        chat.streaming_text = "partial".into();
        engine
            .state
            .write()
            .await
            .direct_chats
            .insert(CID.into(), chat);
        engine.reconcile_gateway_sessions("gw").await.unwrap();
        let st = engine.state.read().await;
        let chat = &st.direct_chats[CID];
        assert_eq!(chat.running, !close, "{delta}");
        assert_eq!(chat.active_admission_id.is_none(), close, "{delta}");
        if close {
            assert_eq!(chat.messages.len(), 2);
            assert_eq!(chat.messages[1].text, "recovered");
        } else {
            assert_eq!(chat.streaming_text, "partial");
            assert!(chat.messages.is_empty());
        }
        assert!(!log
            .lock()
            .unwrap()
            .iter()
            .any(|(m, _)| m == "prompt.submit"));
    }
}
#[tokio::test]
async fn receipt_service_error_keeps_unknown_delivery_pending() {
    let engine = setup_engine(250).await;
    let (url, log) =
        spawn_reconcile_gateway(true, |_, _| Err((-32000, "service offline".into()))).await;
    attach_gw(&engine, "gw", &url).await;
    engine
        .state
        .write()
        .await
        .direct_chats
        .insert(CID.into(), running_chat());
    send(&engine).await;
    let st = engine.state.read().await;
    let chat = &st.direct_chats[CID];
    assert!(chat.running);
    assert!(chat.active_admission_id.is_none());
    assert_eq!(
        st.open_intents["wire-1"].payload.status,
        OutboundIntentStatus::Submitting
    );
    assert_eq!(
        log.lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == "prompt.submit")
            .count(),
        1
    );
}
