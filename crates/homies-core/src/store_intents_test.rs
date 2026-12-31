//! Unit tests for the encrypted `outbound_intents` journal and restart hydration.

use std::sync::Arc;

use homies_security::{MasterKey, MemoryKeyStore, HMX1_MAGIC};
use tempfile::tempdir;

use super::*;
use crate::engine::HomiesEngine;

fn sample_intent(
    intent_id: &str,
    kind: OutboundIntentKind,
    conversation_id: &str,
    status: OutboundIntentStatus,
    updated_at: i64,
) -> OutboundIntent {
    OutboundIntent {
        intent_id: intent_id.to_string(),
        kind,
        conversation_id: conversation_id.to_string(),
        payload: OutboundIntentPayload {
            status,
            gateway_id: Some("gw-1".to_string()),
            wire_id: intent_id.to_string(),
            admission_id: None,
            text: "secret confidential prompt".to_string(),
            thread_id: None,
            profile: Some("willow".to_string()),
            profile_bound: false,
            model: None,
            reasoning_effort: None,
            attachments: Vec::new(),
            failure_reason: None,
            failure_retryable: None,
            partial_side_effects: false,
            retry_of_admission_id: None,
        },
        updated_at,
    }
}

#[test]
fn intent_round_trips_sealed_in_hmx1_not_plaintext() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("index.sqlite3");
    let key = MasterKey::generate();
    let store = LocalIndexStore::open_at(&db_path, key).unwrap();

    let intent = sample_intent(
        "int-1",
        OutboundIntentKind::DirectSend,
        "dm:inst:s1",
        OutboundIntentStatus::Submitting,
        1_000,
    );
    store.save_intent(&intent).unwrap();

    let raw_blob: Vec<u8> = store
        .conn
        .query_row(
            "SELECT payload_hmx1 FROM outbound_intents WHERE intent_id = 'int-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(raw_blob.starts_with(HMX1_MAGIC));
    assert!(
        !raw_blob
            .windows(b"secret confidential prompt".len())
            .any(|w| w == b"secret confidential prompt"),
        "ciphertext must not leak prompt text"
    );

    let loaded = store.load_intent("int-1").unwrap().unwrap();
    assert_eq!(loaded, intent);
}

#[tokio::test]
async fn load_open_intents_excludes_terminal_and_hydrates_on_restart() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("index.sqlite3");
    let key = MasterKey::generate();

    {
        let store = LocalIndexStore::open_at(&db_path, key.clone()).unwrap();
        store
            .save_intent(&sample_intent(
                "open-submitting",
                OutboundIntentKind::DirectSend,
                "dm:inst:s1",
                OutboundIntentStatus::Submitting,
                100,
            ))
            .unwrap();
        store
            .save_intent(&sample_intent(
                "open-failed",
                OutboundIntentKind::GroupSend,
                "room:r1",
                OutboundIntentStatus::FailedPreAdmission,
                200,
            ))
            .unwrap();
        store
            .save_intent(&sample_intent(
                "closed-done",
                OutboundIntentKind::DirectSend,
                "dm:inst:s1",
                OutboundIntentStatus::Completed,
                300,
            ))
            .unwrap();
        store
            .save_intent(&sample_intent(
                "closed-cancelled",
                OutboundIntentKind::QueuedCancel,
                "dm:inst:s1",
                OutboundIntentStatus::Cancelled,
                400,
            ))
            .unwrap();
    }

    let reopened = LocalIndexStore::open_at(&db_path, key.clone()).unwrap();
    let open = reopened.load_open_intents().unwrap();
    let open_ids: Vec<&str> = open.iter().map(|i| i.intent_id.as_str()).collect();
    assert_eq!(open_ids, ["open-submitting", "open-failed"]);

    let engine = HomiesEngine::new(Arc::new(MemoryKeyStore::new()), reopened, key).unwrap();
    let hydrated = engine.open_intents().await;
    assert_eq!(hydrated.len(), 2);
    assert!(hydrated.iter().any(|i| i.intent_id == "open-submitting"));
    assert!(hydrated.iter().any(|i| i.intent_id == "open-failed"));
}

#[test]
fn prune_intents_removes_only_entries_older_than_cutoff() {
    let dir = tempdir().unwrap();
    let store =
        LocalIndexStore::open_at(dir.path().join("index.sqlite3"), MasterKey::generate()).unwrap();

    for (id, ts) in [
        ("old-1", 10),
        ("old-2", 99),
        ("keep-1", 100),
        ("keep-2", 500),
    ] {
        store
            .save_intent(&sample_intent(
                id,
                OutboundIntentKind::DirectSend,
                "dm:inst:s1",
                OutboundIntentStatus::Completed,
                ts,
            ))
            .unwrap();
    }

    let deleted = store.prune_intents(100).unwrap();
    assert_eq!(deleted, 2);
    assert!(store.load_intent("old-1").unwrap().is_none());
    assert!(store.load_intent("old-2").unwrap().is_none());
    assert!(store.load_intent("keep-1").unwrap().is_some());
    assert!(store.load_intent("keep-2").unwrap().is_some());
}

#[test]
fn rekey_intents_updates_conversation_id_and_aad() {
    let dir = tempdir().unwrap();
    let store =
        LocalIndexStore::open_at(dir.path().join("index.sqlite3"), MasterKey::generate()).unwrap();

    store
        .save_intent(&sample_intent(
            "int-move",
            OutboundIntentKind::DirectSend,
            "dm:inst:staged-1",
            OutboundIntentStatus::Admitted,
            100,
        ))
        .unwrap();
    store
        .save_intent(&sample_intent(
            "int-stay",
            OutboundIntentKind::DirectSend,
            "dm:inst:other",
            OutboundIntentStatus::Admitted,
            100,
        ))
        .unwrap();

    let moved = store
        .rekey_intents("dm:inst:staged-1", "dm:inst:durable-9")
        .unwrap();
    assert_eq!(moved, 1);

    let rekeyed = store.load_intent("int-move").unwrap().unwrap();
    assert_eq!(rekeyed.conversation_id, "dm:inst:durable-9");
    assert_eq!(rekeyed.payload.text, "secret confidential prompt");
    let untouched = store.load_intent("int-stay").unwrap().unwrap();
    assert_eq!(untouched.conversation_id, "dm:inst:other");
}

#[tokio::test]
async fn resolve_completed_session_create_validates_kind_status_aliases_and_lock() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("index.sqlite3");
    let key = MasterKey::generate();
    let store = LocalIndexStore::open_at(&db_path, key.clone()).unwrap();

    for (id, kind, conv, status) in [
        (
            "create-done",
            OutboundIntentKind::SessionCreate,
            "dm:inst:s-created",
            OutboundIntentStatus::Completed,
        ),
        (
            "create-aliased",
            OutboundIntentKind::SessionCreate,
            "dm:gw-1:rt-staged",
            OutboundIntentStatus::Completed,
        ),
        (
            "create-submitting",
            OutboundIntentKind::SessionCreate,
            "pending:create:gw-1",
            OutboundIntentStatus::Submitting,
        ),
        (
            "create-failed",
            OutboundIntentKind::SessionCreate,
            "dm:inst:s-never",
            OutboundIntentStatus::FailedPreAdmission,
        ),
        (
            "create-room-bad",
            OutboundIntentKind::SessionCreate,
            "room:r1",
            OutboundIntentStatus::Completed,
        ),
        (
            "send-done",
            OutboundIntentKind::DirectSend,
            "dm:inst:s-existing",
            OutboundIntentStatus::Completed,
        ),
        (
            "group-done",
            OutboundIntentKind::GroupSend,
            "room:r1",
            OutboundIntentStatus::Completed,
        ),
    ] {
        store
            .save_intent(&sample_intent(id, kind, conv, status, 500))
            .unwrap();
    }

    let engine = HomiesEngine::new(Arc::new(MemoryKeyStore::new()), store, key).unwrap();
    engine
        .state
        .write()
        .await
        .direct_aliases
        .insert("dm:gw-1:rt-staged".into(), "dm:inst:durable-77".into());

    assert_eq!(
        engine
            .resolve_completed_session_create("create-done")
            .await
            .unwrap(),
        Some("dm:inst:s-created".to_string())
    );
    assert_eq!(
        engine
            .resolve_completed_session_create("  create-aliased  ")
            .await
            .unwrap(),
        Some("dm:inst:durable-77".to_string())
    );

    for rejected in [
        "",
        "   ",
        "unknown-intent",
        "create-submitting",
        "create-failed",
        "create-room-bad",
        "send-done",
        "group-done",
    ] {
        assert_eq!(
            engine
                .resolve_completed_session_create(rejected)
                .await
                .unwrap(),
            None,
            "expected None for '{rejected}'"
        );
    }

    engine.state.write().await.locked = true;
    let locked_res = engine.resolve_completed_session_create("create-done").await;
    assert!(matches!(locked_res, Err(CoreError::Locked(_))));

    engine.state.write().await.locked = false;
    assert_eq!(
        engine
            .resolve_completed_session_create("create-done")
            .await
            .unwrap(),
        Some("dm:inst:s-created".to_string())
    );
}

#[test]
fn direct_send_binding_rejects_changed_model_effort_and_attachments() {
    use crate::dto_views::AttachmentView;

    let mut record = sample_intent(
        "int-bind",
        OutboundIntentKind::DirectSend,
        "dm:inst:s1",
        OutboundIntentStatus::FailedUnprocessed,
        1_000,
    );
    record.payload.model = Some("gpt-5".to_string());
    record.payload.reasoning_effort = Some("high".to_string());
    record.payload.attachments = vec![AttachmentView {
        path: "/cache/uuid-photo.png".to_string(),
        mime: "image/png".to_string(),
        name: Some("photo.png".to_string()),
        size: Some(3),
        url: None,
    }];
    let text = record.payload.text.clone();
    let model = record.payload.model.clone();
    let effort = record.payload.reasoning_effort.clone();
    let same = vec![(
        "photo.png".to_string(),
        "image/png".to_string(),
        vec![1, 2, 3],
    )];

    // The identical binding is accepted.
    validate_direct_send_binding(&record, &text, &model, &effort, &same).unwrap();
    // Changed model, effort, text, attachment identity, or attachment count are not.
    assert!(validate_direct_send_binding(
        &record,
        &text,
        &Some("other".to_string()),
        &effort,
        &same
    )
    .is_err());
    assert!(validate_direct_send_binding(&record, &text, &model, &None, &same).is_err());
    assert!(validate_direct_send_binding(&record, "changed", &model, &effort, &same).is_err());
    let changed_bytes = vec![(
        "photo.png".to_string(),
        "image/png".to_string(),
        vec![1, 2, 4, 5],
    )];
    assert!(validate_direct_send_binding(&record, &text, &model, &effort, &changed_bytes).is_err());
    assert!(validate_direct_send_binding(&record, &text, &model, &effort, &[]).is_err());
}
