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

async fn send_turn(engine: &Arc<HomiesEngine>, wire_id: &str, text: &str) {
    engine
        .dispatch(CoreCommand::SendMessage {
            conversation_id: CID.into(),
            text: text.into(),
            thread_id: None,
            model: None,
            reasoning_effort: None,
            attachments: vec![],
            intent_id: Some(wire_id.into()),
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn admitted_wire1_finishing_keeps_newer_unadmitted_wire2_and_pending_row() {
    let engine = setup_engine(120).await;
    let phase = Arc::new(Mutex::new(0u8));
    let phase_gw = Arc::clone(&phase);
    let (url, _) = spawn_reconcile_gateway(true, move |method, _| {
        let stage = *phase_gw.lock().unwrap();
        match (stage, method) {
            (0, "prompt.receipt") => Ok(json!({
                "admission_id": "adm-1",
                "submission_id": "wire-1",
                "status": "running",
                "outcome": "running"
            })),
            (0 | 1, "session.resume") => {
                Ok(json!({"session_id": "rt-1", "replay_epoch": "ep-1", "running": true}))
            }
            (2, "session.resume") => Ok(idle_snapshot()),
            (_, "session.events.since") => Ok(json!({"events": []})),
            _ => Err((-32601, "unavailable".into())),
        }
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
        assert_eq!(
            st.direct_chats[CID].active_admission_id.as_deref(),
            Some("adm-1")
        );
        assert_eq!(
            st.open_intents["wire-1"].payload.status,
            OutboundIntentStatus::Admitted
        );
    }

    *phase.lock().unwrap() = 1;
    send_turn(&engine, "wire-2", "follow up").await;
    {
        let mut st = engine.state.write().await;
        let next_ts = st.open_intents["wire-1"].updated_at + 1;
        let wire2 = st.open_intents.get_mut("wire-2").unwrap();
        wire2.updated_at = wire2.updated_at.max(next_ts);
        assert_eq!(wire2.payload.status, OutboundIntentStatus::Submitting);
        assert!(wire2.payload.admission_id.is_none());
    }

    *phase.lock().unwrap() = 2;
    engine.reconcile_gateway_sessions("gw").await.unwrap();
    let ws = engine.clone_ws("gw").await.unwrap();
    engine.reconcile_chat_with_ws(CID, &ws).await.unwrap();

    let st = engine.state.read().await;
    let chat = &st.direct_chats[CID];
    assert!(st.open_intents.contains_key("wire-2"));
    assert_eq!(
        st.open_intents["wire-2"].payload.status,
        OutboundIntentStatus::Submitting
    );
    assert!(st.open_intents["wire-2"].payload.admission_id.is_none());
    let pending = chat
        .messages
        .iter()
        .find(|m| m.submission_id.as_deref() == Some("wire-2"))
        .expect("wire-2 pending row must be kept");
    assert_eq!(pending.delivery_status.as_deref(), Some("pending"));
}

#[tokio::test]
async fn missing_local_row_does_not_let_previous_reply_complete_wire2() {
    let engine = setup_engine(120).await;
    let idle = Arc::new(Mutex::new(false));
    let idle_gw = Arc::clone(&idle);
    let (url, _) = spawn_reconcile_gateway(true, move |method, _| match method {
        "session.resume" => {
            if *idle_gw.lock().unwrap() {
                Ok(idle_snapshot())
            } else {
                Ok(json!({"session_id": "rt-1", "replay_epoch": "ep-1", "running": true}))
            }
        }
        "session.events.since" => Ok(json!({"events": []})),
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

    send_turn(&engine, "wire-2", "follow up").await;
    engine
        .state
        .write()
        .await
        .direct_chats
        .get_mut(CID)
        .unwrap()
        .messages
        .retain(|m| m.submission_id.as_deref() != Some("wire-2"));

    *idle.lock().unwrap() = true;
    let ws = engine.clone_ws("gw").await.unwrap();
    for _ in 0..2 {
        let state = engine.reconcile_chat_with_ws(CID, &ws).await.unwrap();
        assert!(!matches!(state, AuthoritativeTurnState::Completed { .. }));
    }

    let st = engine.state.read().await;
    assert!(st.open_intents.contains_key("wire-2"));
    assert_eq!(
        st.open_intents["wire-2"].payload.status,
        OutboundIntentStatus::Submitting
    );
    assert!(st.open_intents["wire-2"].payload.admission_id.is_none());
}

#[tokio::test]
async fn earlier_replayed_terminal_events_keep_ambiguous_wire2_and_cursor() {
    let engine = setup_engine(120).await;
    let phase = Arc::new(Mutex::new(0u8));
    let phase_gw = Arc::clone(&phase);
    let (url, _) = spawn_reconcile_gateway(true, move |method, _| {
        let stage = *phase_gw.lock().unwrap();
        match (stage, method) {
            (0 | 3, "session.resume") => Ok(idle_snapshot()),
            (1 | 2, "session.resume") => Ok(json!({
                "session_id": "rt-1",
                "replay_epoch": "ep-1",
                "info": {"stored_session_id": "s-1", "running": true}
            })),
            (0 | 1, "session.events.since") => Ok(json!({"events": []})),
            (2 | 3, "session.events.since") => Ok(json!({
                "events": [
                    {
                        "seq": 5,
                        "type": "message.complete",
                        "payload": {
                            "run_id": "run-1",
                            "status": "completed",
                            "text": "recovered",
                            "submission_id": "wire-1",
                            "admission_id": "adm-1",
                            "user_row_id": 10,
                            "assistant_row_id": 11,
                            "receipt": {
                                "submission_id": "wire-1",
                                "admission_id": "adm-1",
                                "user_row_id": 10,
                                "assistant_row_id": 11
                            }
                        }
                    },
                    {
                        "seq": 6,
                        "type": "run.status",
                        "payload": {
                            "run_id": "run-1",
                            "status": "completed"
                        }
                    }
                ]
            })),
            _ => Err((-32601, "unavailable".into())),
        }
    })
    .await;
    attach_gw(&engine, "gw", &url).await;
    let mut initial = running_chat();
    initial.running = true;
    engine
        .state
        .write()
        .await
        .direct_chats
        .insert(CID.into(), initial);

    let ws = engine.clone_ws("gw").await.unwrap();
    engine.reconcile_chat_with_ws(CID, &ws).await.unwrap();
    {
        let mut st = engine.state.write().await;
        let chat = st.direct_chats.get_mut(CID).unwrap();
        chat.last_event_seq = 4;
        chat.last_completed_run = Some("run-1".into());
    }

    *phase.lock().unwrap() = 1;
    send_turn(&engine, "wire-2", "follow up").await;

    for next_stage in [2u8, 3u8] {
        *phase.lock().unwrap() = next_stage;
        let state = engine.reconcile_chat_with_ws(CID, &ws).await.unwrap();
        assert!(!state.is_terminal(), "stage {next_stage}");

        let st = engine.state.read().await;
        let chat = &st.direct_chats[CID];
        assert_eq!(chat.last_event_seq, 4, "stage {next_stage}");
        assert!(st.open_intents.contains_key("wire-2"));
        assert_eq!(
            st.open_intents["wire-2"].payload.status,
            OutboundIntentStatus::Submitting
        );
        let pending = chat
            .messages
            .iter()
            .find(|m| m.submission_id.as_deref() == Some("wire-2"))
            .expect("wire-2 pending row must remain");
        assert_eq!(pending.delivery_status.as_deref(), Some("pending"));
    }
}

fn seed_turn_error_row(chat: &mut DirectChatRecord, wire_id: &str, adm_id: &str, reason: &str) {
    let ts = chat
        .messages
        .last()
        .map_or(1_000, |m| m.timestamp.saturating_add(1));
    let evs = parse_replay_events(&json!({
        "events": [{
            "seq": 1,
            "type": "message.complete",
            "payload": {
                "status": "failed",
                "error": reason,
                "submission_id": wire_id,
                "admission_id": adm_id,
                "receipt": {
                    "submission_id": wire_id,
                    "admission_id": adm_id
                }
            }
        }]
    }));
    reconcile_direct_turn(chat, &evs, None, ts);
    let row = chat
        .messages
        .iter_mut()
        .rfind(|m| m.event_kind == "turn.failed")
        .expect("seeded turn.failed row");
    row.seq = row.seq.max(100);
    row.submission_id = Some(wire_id.into());
    row.admission_id = Some(adm_id.into());
}

#[tokio::test]
async fn missing_receipt_fails_with_reason_for_correlated_error_only() {
    // 1. Uncorrelated error row or replayed failure must not fail ambiguous wire-2.
    {
        let engine = setup_engine(120).await;
        let phase = Arc::new(Mutex::new(0u8));
        let phase_gw = Arc::clone(&phase);
        let (url, _) = spawn_reconcile_gateway(true, move |method, _| {
            let stage = *phase_gw.lock().unwrap();
            match (stage, method) {
                (0, "session.resume") => {
                    Ok(json!({"session_id": "rt-1", "replay_epoch": "ep-1", "running": true}))
                }
                (1, "session.resume") => Ok(idle_snapshot()),
                (0, "session.events.since") => Ok(json!({"events": []})),
                (1, "session.events.since") => Ok(json!({
                    "events": [{
                        "seq": 5,
                        "type": "message.complete",
                        "payload": {
                            "run_id": "run-1",
                            "status": "failed",
                            "error": "stale failure",
                            "submission_id": "wire-1",
                            "admission_id": "adm-1",
                            "receipt": {
                                "submission_id": "wire-1",
                                "admission_id": "adm-1"
                            }
                        }
                    }]
                })),
                _ => Err((-32601, "unavailable".into())),
            }
        })
        .await;
        attach_gw(&engine, "gw", &url).await;
        engine
            .state
            .write()
            .await
            .direct_chats
            .insert(CID.into(), running_chat());
        send_turn(&engine, "wire-2", "follow up").await;
        {
            let mut st = engine.state.write().await;
            let chat = st.direct_chats.get_mut(CID).unwrap();
            seed_turn_error_row(chat, "wire-other", "adm-other", "unrelated failure");
            chat.last_event_seq = 4;
            chat.last_completed_run = Some("run-1".into());
            chat.running = true;
            chat.active_admission_id = None;
        }
        *phase.lock().unwrap() = 1;
        let ws = engine.clone_ws("gw").await.unwrap();
        let state = engine.reconcile_chat_with_ws(CID, &ws).await.unwrap();
        assert!(!matches!(state, AuthoritativeTurnState::Failed { .. }));
        let st = engine.state.read().await;
        assert_eq!(
            st.open_intents["wire-2"].payload.status,
            OutboundIntentStatus::Submitting
        );
        assert!(st.open_intents["wire-2"].payload.failure_reason.is_none());
    }

    // 2. Correlated error row without assistant reply -> Failed with reason.
    {
        let engine = setup_engine(120).await;
        let phase = Arc::new(Mutex::new(0u8));
        let phase_gw = Arc::clone(&phase);
        let (url, _) = spawn_reconcile_gateway(true, move |method, _| {
            let stage = *phase_gw.lock().unwrap();
            match (stage, method) {
                (0, "prompt.receipt") => Ok(json!({
                    "admission_id": "adm-1",
                    "submission_id": "wire-1",
                    "status": "running",
                    "outcome": "running"
                })),
                (0, "session.resume") => {
                    Ok(json!({"session_id": "rt-1", "replay_epoch": "ep-1", "running": true}))
                }
                (1, "session.resume") => Ok(json!({
                    "session_id": "rt-1",
                    "replay_epoch": "ep-1",
                    "info": {"stored_session_id": "s-1", "running": false},
                    "messages": [
                        {"role": "user", "text": "hi", "submission_id": "wire-1", "row_id": 10}
                    ]
                })),
                (_, "session.events.since") => Ok(json!({"events": []})),
                _ => Err((-32601, "unavailable".into())),
            }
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
            let mut st = engine.state.write().await;
            let chat = st.direct_chats.get_mut(CID).unwrap();
            seed_turn_error_row(chat, "wire-1", "adm-1", "quota exceeded");
            chat.last_event_seq = 0;
            chat.running = true;
            chat.active_admission_id = Some("adm-1".into());
        }
        *phase.lock().unwrap() = 1;
        let ws = engine.clone_ws("gw").await.unwrap();
        let state = engine.reconcile_chat_with_ws(CID, &ws).await.unwrap();
        match state {
            AuthoritativeTurnState::Failed { reason, .. } => {
                assert_eq!(reason, "quota exceeded");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
        let st = engine.state.read().await;
        assert!(!st.direct_chats[CID].running);
        assert_eq!(
            st.open_intents["wire-1"].payload.status,
            OutboundIntentStatus::FailedUnprocessed
        );
        assert_eq!(
            st.open_intents["wire-1"].payload.failure_reason.as_deref(),
            Some("quota exceeded")
        );
    }

    // 3. Replayed correlated failure without assistant reply -> Failed with reason.
    {
        let engine = setup_engine(120).await;
        let phase = Arc::new(Mutex::new(0u8));
        let phase_gw = Arc::clone(&phase);
        let (url, _) = spawn_reconcile_gateway(true, move |method, _| {
            let stage = *phase_gw.lock().unwrap();
            match (stage, method) {
                (0, "prompt.receipt") => Ok(json!({
                    "admission_id": "adm-1",
                    "submission_id": "wire-1",
                    "status": "running",
                    "outcome": "running"
                })),
                (0, "session.resume") => {
                    Ok(json!({"session_id": "rt-1", "replay_epoch": "ep-1", "running": true}))
                }
                (1, "session.resume") => Ok(json!({
                    "session_id": "rt-1",
                    "replay_epoch": "ep-1",
                    "info": {"stored_session_id": "s-1", "running": false},
                    "messages": [
                        {"role": "user", "text": "hi", "submission_id": "wire-1", "row_id": 10}
                    ]
                })),
                (0, "session.events.since") => Ok(json!({"events": []})),
                (1, "session.events.since") => Ok(json!({
                    "events": [{
                        "seq": 5,
                        "type": "message.complete",
                        "payload": {
                            "run_id": "run-1",
                            "status": "failed",
                            "error": "upstream rate limit",
                            "submission_id": "wire-1",
                            "admission_id": "adm-1",
                            "receipt": {
                                "submission_id": "wire-1",
                                "admission_id": "adm-1"
                            }
                        }
                    }]
                })),
                _ => Err((-32601, "unavailable".into())),
            }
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
        *phase.lock().unwrap() = 1;
        let ws = engine.clone_ws("gw").await.unwrap();
        let state = engine.reconcile_chat_with_ws(CID, &ws).await.unwrap();
        match state {
            AuthoritativeTurnState::Failed { reason, .. } => {
                assert_eq!(reason, "upstream rate limit");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
        let st = engine.state.read().await;
        assert_eq!(
            st.open_intents["wire-1"].payload.failure_reason.as_deref(),
            Some("upstream rate limit")
        );
    }

    // 4. Correlated error stand-in alongside a recovered assistant reply is not error-only.
    {
        let engine = setup_engine(120).await;
        let phase = Arc::new(Mutex::new(0u8));
        let phase_gw = Arc::clone(&phase);
        let (url, _) = spawn_reconcile_gateway(true, move |method, _| {
            let stage = *phase_gw.lock().unwrap();
            match (stage, method) {
                (0, "prompt.receipt") => Ok(json!({
                    "admission_id": "adm-1",
                    "submission_id": "wire-1",
                    "status": "running",
                    "outcome": "running"
                })),
                (0, "session.resume") => {
                    Ok(json!({"session_id": "rt-1", "replay_epoch": "ep-1", "running": true}))
                }
                (1, "session.resume") => Ok(idle_snapshot()),
                (_, "session.events.since") => Ok(json!({"events": []})),
                _ => Err((-32601, "unavailable".into())),
            }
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
            let mut st = engine.state.write().await;
            let chat = st.direct_chats.get_mut(CID).unwrap();
            seed_turn_error_row(chat, "wire-1", "adm-1", "transient glitch");
            chat.last_event_seq = 0;
            chat.running = true;
            chat.active_admission_id = Some("adm-1".into());
        }
        *phase.lock().unwrap() = 1;
        let ws = engine.clone_ws("gw").await.unwrap();
        let state = engine.reconcile_chat_with_ws(CID, &ws).await.unwrap();
        assert_eq!(
            state,
            AuthoritativeTurnState::Completed {
                assistant_row_id: Some(11)
            }
        );
    }
}

#[tokio::test]
async fn failed_events_since_without_usable_messages_preserves_cursor_and_retryability() {
    let engine = setup_engine(120).await;
    let phase = Arc::new(Mutex::new(0u8));
    let phase_gw = Arc::clone(&phase);
    let snap_override = Arc::new(Mutex::new(json!({})));
    let snap_gw = Arc::clone(&snap_override);
    let (url, log) = spawn_reconcile_gateway(true, move |method, _| {
        let stage = *phase_gw.lock().unwrap();
        match (stage, method) {
            (0, "prompt.receipt") => Ok(json!({
                "admission_id": "adm-1",
                "submission_id": "wire-1",
                "status": "running",
                "outcome": "running"
            })),
            (0, "session.resume") => {
                Ok(json!({"session_id": "rt-1", "replay_epoch": "ep-1", "running": true}))
            }
            (1 | 2, "session.resume") => Ok(snap_gw.lock().unwrap().clone()),
            (0, "session.events.since") => Ok(json!({"events": []})),
            (1, "session.events.since") => Err((-32000, "event log offline".into())),
            (2, "session.events.since") => Ok(json!({
                "events": [{
                    "seq": 9,
                    "type": "message.complete",
                    "payload": {
                        "run_id": "run-1",
                        "status": "failed",
                        "error": "transient gateway timeout",
                        "submission_id": "wire-1",
                        "admission_id": "adm-1",
                        "receipt": {
                            "submission_id": "wire-1",
                            "admission_id": "adm-1"
                        }
                    }
                }]
            })),
            _ => Err((-32601, "unavailable".into())),
        }
    })
    .await;
    attach_gw(&engine, "gw", &url).await;
    let mut initial = running_chat();
    initial.last_event_seq = 4;
    engine
        .state
        .write()
        .await
        .direct_chats
        .insert(CID.into(), initial);

    send(&engine).await;
    *phase.lock().unwrap() = 1;
    let ws = engine.clone_ws("gw").await.unwrap();

    for unusable in [
        json!({
            "session_id": "rt-1",
            "replay_epoch": "ep-1",
            "last_seq": 9,
            "info": {"stored_session_id": "s-1", "running": false}
        }),
        json!({
            "session_id": "rt-1",
            "replay_epoch": "ep-1",
            "last_seq": 9,
            "info": {"stored_session_id": "s-1", "running": false},
            "messages": []
        }),
        json!({
            "session_id": "rt-1",
            "replay_epoch": "ep-1",
            "last_seq": 9,
            "info": {"stored_session_id": "s-1", "running": false},
            "messages": [
                {"role": "user", "text": "hi", "submission_id": "wire-1", "row_id": 10}
            ]
        }),
    ] {
        *snap_override.lock().unwrap() = unusable.clone();
        if let Ok(state) = engine.reconcile_chat_with_ws(CID, &ws).await {
            assert!(!state.is_terminal(), "{unusable}");
        }
        let st = engine.state.read().await;
        assert_eq!(st.direct_chats[CID].last_event_seq, 4, "{unusable}");
        let intent = st
            .open_intents
            .get("wire-1")
            .expect("wire-1 must remain open and retryable");
        assert!(intent.payload.status.is_open());
        assert_ne!(intent.payload.status, OutboundIntentStatus::Completed);
        assert_ne!(intent.payload.failure_retryable, Some(false));
    }

    log.lock().unwrap().clear();
    *phase.lock().unwrap() = 2;
    let state = engine.reconcile_chat_with_ws(CID, &ws).await.unwrap();
    assert!(matches!(state, AuthoritativeTurnState::Failed { .. }));
    {
        let calls = log.lock().unwrap();
        let since_params = calls
            .iter()
            .find(|(m, _)| m == "session.events.since")
            .map(|(_, p)| p)
            .expect("retry must query session.events.since");
        assert_eq!(since_params["last_sequence"], 4);
    }

    let st = engine.state.read().await;
    assert_eq!(st.direct_chats[CID].last_event_seq, 9);
    assert_ne!(
        st.open_intents["wire-1"].payload.failure_retryable,
        Some(false)
    );
    drop(st);

    // Unadmitted submit timeout with failed events.since and no messages also keeps cursor/retry.
    let engine_sub = setup_engine(120).await;
    let (url_sub, _) = spawn_reconcile_gateway(true, |method, _| match method {
        "session.resume" => Ok(json!({
            "session_id": "rt-1",
            "replay_epoch": "ep-1",
            "last_seq": 9,
            "info": {"stored_session_id": "s-1", "running": false}
        })),
        "session.events.since" => Err((-32000, "event log offline".into())),
        _ => Err((-32601, "unavailable".into())),
    })
    .await;
    attach_gw(&engine_sub, "gw", &url_sub).await;
    let mut sub_chat = running_chat();
    sub_chat.last_event_seq = 4;
    engine_sub
        .state
        .write()
        .await
        .direct_chats
        .insert(CID.into(), sub_chat);
    send(&engine_sub).await;
    let st_sub = engine_sub.state.read().await;
    assert_eq!(st_sub.direct_chats[CID].last_event_seq, 4);
    assert_eq!(
        st_sub.open_intents["wire-1"].payload.status,
        OutboundIntentStatus::Submitting
    );
    assert_ne!(
        st_sub.open_intents["wire-1"].payload.failure_retryable,
        Some(false)
    );
}

#[tokio::test]
async fn unknown_baseline_epoch_and_stale_counters_never_roll_back_generation_or_sequence() {
    for (chat_epoch, clear_gw_epoch, delta) in [
        (
            None,
            false,
            json!({"execution_generation": 1, "last_seq": 2}),
        ),
        (
            None,
            true,
            json!({"execution_generation": 1, "last_seq": 2}),
        ),
        (
            None,
            true,
            json!({"replay_epoch": Value::Null, "execution_generation": 1, "last_seq": 2}),
        ),
        (
            Some("ep-1"),
            false,
            json!({"execution_generation": 1, "last_seq": 2}),
        ),
        (Some("ep-1"), false, json!({"execution_generation": 1})),
        (Some("ep-1"), false, json!({"last_seq": 2})),
    ] {
        let engine = setup_engine(2000).await;
        let mut snapshot = idle_snapshot();
        snapshot
            .as_object_mut()
            .unwrap()
            .extend(delta.as_object().unwrap().clone());
        let (url, _) = spawn_reconcile_gateway(false, move |method, _| match method {
            "session.resume" => Ok(snapshot.clone()),
            "session.events.since" => Ok(json!({"events": []})),
            "prompt.receipt" => Ok(json!({})),
            _ => Err((-32601, "unsupported".into())),
        })
        .await;
        attach_gw(&engine, "gw", &url).await;
        if clear_gw_epoch {
            engine
                .state
                .write()
                .await
                .gateways
                .get_mut("gw")
                .unwrap()
                .replay_epoch = None;
        }
        let mut chat = running_chat();
        chat.replay_epoch = chat_epoch.map(str::to_string);
        chat.running = true;
        chat.active_admission_id = Some("adm-real".into());
        chat.execution_generation = 5;
        chat.last_event_seq = 8;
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
        assert_eq!(
            chat.execution_generation, 5,
            "{chat_epoch:?}/{clear_gw_epoch}/{delta}"
        );
        assert_eq!(
            chat.last_event_seq, 8,
            "{chat_epoch:?}/{clear_gw_epoch}/{delta}"
        );
        assert!(chat.running, "{chat_epoch:?}/{clear_gw_epoch}/{delta}");
        assert_eq!(
            chat.active_admission_id.as_deref(),
            Some("adm-real"),
            "{chat_epoch:?}/{clear_gw_epoch}/{delta}"
        );
    }
}
