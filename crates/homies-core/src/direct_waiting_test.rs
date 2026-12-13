//! Unit tests for WS `ServerRequest` and Conduit HTTP `/waiting` ingestion.

use serde_json::json;

use super::*;

fn endpoint() -> AgentEndpoint {
    AgentEndpoint::new("gw", "Gateway", "http://127.0.0.1")
}

#[test]
fn current_waiting_rows_become_answerable_cards() {
    let response: WaitingResponse = serde_json::from_value(json!({
        "ok": true,
        "waiting": [
            {
                "id": "abc",
                "kind": "approval",
                "session_ids": ["s1", "s2"],
                "title": "Release prep",
                "summary": "Run the migration?",
                "questions": 0,
                "at": 1000.0,
                "command_sha": "a".repeat(64)
            },
            {
                "id": "def",
                "kind": "question",
                "session_ids": ["s3"],
                "title": "Deploy",
                "summary": "Which env?",
                "questions": 2,
                "at": 1001.0,
                "decision": {
                    "kind": "clarify",
                    "request_id": "push-a",
                    "questions": [{
                        "qid": "q1",
                        "question": "Which env?",
                        "choices": ["staging", "prod"]
                    }]
                }
            }
        ]
    }))
    .unwrap();

    let mut out = Vec::new();
    collect_direct_waiting(&endpoint(), &response, &mut out);
    assert_eq!(out.len(), 2);

    let approval = out
        .iter()
        .find(|w| w.kind == WaitingItemKind::Approval)
        .expect("approval row");
    assert_eq!(approval.session_id.as_deref(), Some("s1"));
    assert_eq!(approval.title, "Release prep");
    assert_eq!(approval.detail, "Run the migration?");
    assert_eq!(approval.options, ["once", "deny"]);
    assert_eq!(approval.id, "direct:gw:abc");
    assert_eq!(
        approval.metadata[WAITING_TRANSPORT_KEY],
        WAITING_TRANSPORT_HTTP
    );

    let question = out
        .iter()
        .find(|w| w.kind == WaitingItemKind::Clarify)
        .expect("question row");
    assert_eq!(question.session_id.as_deref(), Some("s3"));
    assert_eq!(question.detail, "Which env?");
    assert_eq!(question.options, ["staging", "prod"]);
    assert_eq!(question.metadata["request_id"], "push-a");
    assert_eq!(question.metadata["question_id"], "q1");
    assert_eq!(question.id, "direct:gw:push-a");
}

#[test]
fn a_workstream_row_is_not_a_chat_answer() {
    let response: WaitingResponse = serde_json::from_value(json!({
        "waiting": [{
            "id": "work-1",
            "kind": "workstream",
            "session_ids": ["s1"],
            "title": "Job",
            "summary": "Approve the plan",
            "questions": 0,
            "at": 1.0
        }]
    }))
    .unwrap();
    let mut out = Vec::new();
    collect_direct_waiting(&endpoint(), &response, &mut out);
    assert!(out.is_empty());
}

#[test]
fn legacy_split_batches_still_parse() {
    let response: WaitingResponse = serde_json::from_value(json!({
        "ok": true,
        "approvals": [{
            "session_id": "s9",
            "prompt": "Approve the command?",
            "options": ["once", "deny"]
        }]
    }))
    .unwrap();
    let mut out = Vec::new();
    collect_direct_waiting(&endpoint(), &response, &mut out);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].session_id.as_deref(), Some("s9"));
    assert_eq!(out[0].detail, "Approve the command?");
    assert_eq!(out[0].id, "direct:gw:req");
}

#[test]
fn unnamed_waiting_rows_key_by_their_chat() {
    let response: WaitingResponse = serde_json::from_value(json!({
        "waiting": [
            { "kind": "approval", "session_ids": ["s1"], "title": "One" },
            { "kind": "approval", "session_ids": ["s2"], "title": "Two" }
        ]
    }))
    .unwrap();
    let mut out = Vec::new();
    collect_direct_waiting(&endpoint(), &response, &mut out);
    let ids: Vec<&str> = out.iter().map(|w| w.id.as_str()).collect();
    assert_eq!(ids, ["direct:gw:s1", "direct:gw:s2"]);
}

#[test]
fn server_requests_materialize_and_deduplicate_against_http_polling() {
    let live = vec![
        ServerPromptRequest {
            id: "srq-1".into(),
            kind: ServerPromptKind::Approval,
            prompt: "Run rm?".into(),
            options: Vec::new(),
            metadata: json!({"session_id": "s1", "prompt_id": "p-1", "command": "rm -rf /tmp/x"}),
        },
        ServerPromptRequest {
            id: "srq-2".into(),
            kind: ServerPromptKind::Sudo,
            prompt: "Password for sudo:".into(),
            options: Vec::new(),
            metadata: json!({"session_id": "s2"}),
        },
        ServerPromptRequest {
            id: "srq-3".into(),
            kind: ServerPromptKind::Secret,
            prompt: "API token:".into(),
            options: Vec::new(),
            metadata: json!({"session_id": "s3"}),
        },
    ];
    let http: WaitingResponse = serde_json::from_value(json!({
        "waiting": [{
            "id": "p-1",
            "kind": "approval",
            "session_ids": ["s1"],
            "summary": "Run rm?"
        }, {
            "id": "p-other",
            "kind": "question",
            "session_ids": ["s9"],
            "summary": "Which target?"
        }]
    }))
    .unwrap();

    let mut out = Vec::new();
    collect_ws_and_http_waiting(&endpoint(), &live, Some(&http), &mut out);
    assert_eq!(out.len(), 4);
    assert!(out.iter().any(|w| w.id == "direct:gw:p-other"));
    assert!(out
        .iter()
        .any(|w| w.id == "ws:gw:srq-1" && w.kind == WaitingItemKind::Approval));
    assert!(out
        .iter()
        .any(|w| w.id == "ws:gw:srq-2" && w.kind == WaitingItemKind::Sudo));
    assert!(out
        .iter()
        .any(|w| w.id == "ws:gw:srq-3" && w.kind == WaitingItemKind::Secret));

    let ws_card = out.iter().find(|w| w.id == "ws:gw:srq-1").unwrap();
    assert_eq!(
        ws_card.metadata[WAITING_TRANSPORT_KEY],
        WAITING_TRANSPORT_WS
    );
    assert!(matches_cancelled_request(ws_card, "gw", "srq-1"));
    assert!(matches_cancelled_request(ws_card, "gw", "p-1"));
    assert!(!matches_cancelled_request(ws_card, "other", "srq-1"));
}

fn ws_clarify(id: &str, prompt: &str, opts: &[&str], metadata: Value) -> ServerPromptRequest {
    ServerPromptRequest {
        id: id.into(),
        kind: ServerPromptKind::Clarify,
        prompt: prompt.into(),
        options: opts.iter().map(|s| (*s).to_string()).collect(),
        metadata,
    }
}

#[test]
fn distinct_request_id_and_two_qids_advance_past_locked_answer_on_reconnect() {
    let questions = json!([
        { "qid": "q_env", "label": "Environment", "question": "Which environment?", "choices": ["staging", "prod"] },
        {
            "question_id": "q_region",
            "label": "Region",
            "question": "Which region?",
            "choices": [
                { "id": "tyo", "label": "Tokyo", "value": "ap-northeast-1" },
                { "id": "pdx", "label": "Oregon", "value": "us-west-2" }
            ]
        }
    ]);
    let http: WaitingResponse = serde_json::from_value(json!({
        "ok": true,
        "waiting": [{
            "id": "row-42", "kind": "question", "session_ids": ["s-ops"],
            "title": "Deploy", "summary": "Which environment?", "questions": 2,
            "decision": {
                "kind": "clarify", "profile": "ops", "request_id": "req-deploy-42",
                "questions": questions,
                "answers": { "q_env": "staging" },
                "remaining": ["q_region"]
            }
        }]
    }))
    .unwrap();

    let mut http_out = Vec::new();
    collect_direct_waiting(&endpoint(), &http, &mut http_out);
    assert_eq!(http_out.len(), 1);
    let h_card = &http_out[0];
    assert_eq!(h_card.id, "direct:gw:req-deploy-42");
    assert_eq!(h_card.metadata["request_id"], "req-deploy-42");
    assert_eq!(h_card.metadata["profile"], "ops");
    assert_eq!(h_card.metadata["question_id"], "q_region");
    assert_eq!(h_card.metadata["label"], "Region");
    assert_eq!(h_card.detail, "Which region?");
    assert_eq!(h_card.options, ["Tokyo", "Oregon"]);
    assert_eq!(h_card.metadata["answers"], json!({ "q_env": "staging" }));

    // Initial WS frame lacks locked answers; reconnect merge with HTTP restores them and
    // selects the second qid without duplicating the card.
    let ws_initial = ws_clarify(
        "srq-7",
        "Deployment setup",
        &["staging", "prod"],
        json!({ "session_id": "s-ops", "request_id": "req-deploy-42", "questions": questions }),
    );
    let fresh_ws = server_request_to_waiting_item(&endpoint(), &ws_initial);
    assert_eq!(fresh_ws.metadata["request_id"], "req-deploy-42");
    assert_eq!(fresh_ws.metadata["question_id"], "q_env");
    assert_eq!(fresh_ws.metadata["label"], "Environment");
    assert_eq!(fresh_ws.options, ["staging", "prod"]);

    let mut merged = Vec::new();
    collect_ws_and_http_waiting(&endpoint(), &[ws_initial], Some(&http), &mut merged);
    assert_eq!(merged.len(), 1);
    let ws_card = &merged[0];
    assert_eq!(ws_card.id, "ws:gw:srq-7");
    assert_eq!(ws_card.metadata["request_id"], "req-deploy-42");
    assert_eq!(ws_card.metadata["profile"], "ops");
    assert_eq!(ws_card.metadata["question_id"], "q_region");
    assert_eq!(ws_card.metadata["label"], "Region");
    assert_eq!(ws_card.detail, "Which region?");
    assert_eq!(ws_card.options, ["Tokyo", "Oregon"]);
    assert_eq!(ws_card.metadata["answers"], json!({ "q_env": "staging" }));

    // Direct WS reconnect with a multi-select locked answer advancing to a free-text qid.
    let ws_free_text = ws_clarify(
        "srq-8",
        "Batch prompt",
        &["stale-opt"],
        json!({
            "session_id": "s-ops", "profile": "ops", "request_id": "req-notes-9",
            "questions": [
                { "qid": "q_tags", "label": "Tags", "question": "Select tags", "choices": ["db", "api"] },
                { "qid": "q_note", "label": "Release note", "question": "Enter release note" }
            ],
            "answers": { "q_tags": ["db", "api"] }
        }),
    );
    let note_card = server_request_to_waiting_item(&endpoint(), &ws_free_text);
    assert_eq!(note_card.metadata["request_id"], "req-notes-9");
    assert_eq!(note_card.metadata["question_id"], "q_note");
    assert_eq!(note_card.title, "Release note");
    assert_eq!(note_card.detail, "Enter release note");
    assert!(note_card.options.is_empty());
    assert_eq!(
        note_card.metadata["answers"],
        json!({ "q_tags": ["db", "api"] })
    );
}

#[test]
fn mixed_profiles_remain_isolated_across_ws_and_http() {
    let live = vec![ws_clarify(
        "srq-alpha",
        "",
        &[],
        json!({
            "session_id": "s-shared", "profile": "alpha", "request_id": "req-shared",
            "questions": [
                { "qid": "qa1", "label": "Step 1", "question": "Alpha step 1?", "choices": ["yes", "no"] },
                { "qid": "qa2", "label": "Alpha target", "question": "Alpha cluster?", "choices": ["a-east", "a-west"] }
            ],
            "answers": { "qa1": "yes" }
        }),
    )];
    let http: WaitingResponse = serde_json::from_value(json!({
        "waiting": [
            {
                "id": "row-beta", "kind": "question", "session_ids": ["s-shared"],
                "decision": {
                    "kind": "clarify", "profile": "beta", "request_id": "req-shared",
                    "questions": [{ "qid": "qb1", "label": "Beta target", "question": "Beta cluster?", "choices": ["b-north", "b-south"] }]
                }
            },
            {
                "id": "row-gamma", "kind": "question", "session_ids": ["s-shared"],
                "decision": {
                    "kind": "clarify", "profile": "gamma", "request_id": "req-shared",
                    "questions": [{ "qid": "qg1", "label": "Gamma target", "question": "Gamma cluster?", "choices": ["g-central"] }]
                }
            }
        ]
    }))
    .unwrap();

    let mut out = Vec::new();
    collect_ws_and_http_waiting(&endpoint(), &live, Some(&http), &mut out);
    assert_eq!(out.len(), 3);

    let by_profile = |profile: &str| {
        out.iter()
            .find(|w| w.metadata["profile"] == profile)
            .unwrap()
    };
    let alpha = by_profile("alpha");
    let beta = by_profile("beta");
    let gamma = by_profile("gamma");

    assert_ne!(alpha.id, beta.id);
    assert_ne!(beta.id, gamma.id);
    assert_eq!(alpha.metadata["question_id"], "qa2");
    assert_eq!(alpha.metadata["answers"], json!({ "qa1": "yes" }));
    assert_eq!(beta.metadata["question_id"], "qb1");
    assert!(beta.metadata.get("pending_answers").is_none());
    assert_ne!(beta.metadata.get("answers"), Some(&json!({ "qa1": "yes" })));
    assert_eq!(gamma.metadata["question_id"], "qg1");
    assert_eq!(gamma.options, ["g-central"]);
}

#[test]
fn expired_cancelled_completed_and_malformed_questions_do_not_project_or_fabricate_qids() {
    let live = vec![
        ws_clarify(
            "srq-exp",
            "Expired?",
            &[],
            json!({ "request_id": "req-exp", "expired": true }),
        ),
        ws_clarify(
            "srq-can",
            "Cancelled?",
            &[],
            json!({ "question_id": "q-not-rid", "decision": { "request_id": "req-can", "status": "cancelled" } }),
        ),
        ws_clarify(
            "srq-strings",
            "Outer summary",
            &[],
            json!({ "request_id": "req-str", "questions": ["not a question object"] }),
        ),
        ws_clarify(
            "srq-canon",
            "Proceed with canonical clarify?",
            &["yes", "no"],
            json!({ "session_id": "s1", "prompt_id": "p-canon", "execution_generation": 2 }),
        ),
    ];
    assert!(server_request_matches_id(&live[1], "req-can"));
    assert!(!server_request_matches_id(&live[1], "q-not-rid"));

    let http: WaitingResponse = serde_json::from_value(json!({
        "waiting": [
            {
                "id": "h-exp", "kind": "question", "summary": "Expired question",
                "decision": { "request_id": "req-h-exp", "expired": true, "questions": [{ "qid": "q1", "question": "Expired?" }] }
            },
            {
                "id": "h-can", "kind": "question", "summary": "Cancelled question",
                "decision": { "request_id": "req-h-can", "cancelled": true, "questions": [{ "qid": "q1", "question": "Cancelled?" }] }
            },
            {
                "id": "h-done", "kind": "question", "summary": "Stale summary",
                "decision": {
                    "request_id": "req-h-done",
                    "questions": [{ "qid": "q1", "question": "Already answered?" }],
                    "answers": { "q1": "yes" },
                    "remaining": []
                }
            },
            {
                "id": "h-arb", "kind": "question", "summary": "Arbitrary string array",
                "decision": { "request_id": "req-h-arb", "questions": ["arbitrary string"] }
            }
        ],
        "clarify": [{
            "request_id": "req-legacy", "session_id": "s-leg",
            "prompt": "Legacy clarify without qid?", "options": ["continue", "abort"]
        }]
    }))
    .unwrap();

    let mut out = Vec::new();
    collect_ws_and_http_waiting(&endpoint(), &live, Some(&http), &mut out);
    assert_eq!(out.len(), 2);

    let legacy = out.iter().find(|w| w.id == "direct:gw:req-legacy").unwrap();
    assert_eq!(legacy.detail, "Legacy clarify without qid?");
    assert_eq!(legacy.options, ["continue", "abort"]);
    assert!(legacy.metadata.get("question_id").is_none());

    let canon = out.iter().find(|w| w.id == "ws:gw:srq-canon").unwrap();
    assert_eq!(canon.metadata["prompt_id"], "p-canon");
    assert_eq!(canon.metadata["execution_generation"], 2);
    assert!(canon.metadata.get("question_id").is_none());
}

#[test]
fn expired_ws_update_removes_card_and_cached_request() {
    use crate::{engine_ws_events::apply_gateway_event, state::AppState};
    use homies_hermes::GatewayEvent::ServerRequest;
    let mut st = AppState::new(false);
    st.gateways.entry("gw".into()).or_default();
    for expired in [false, true] {
        let req = ws_clarify("srq-4", "Proceed?", &[], json!({"expired": expired}));
        apply_gateway_event(&mut st, "gw", ServerRequest(req), 0);
        assert_eq!(st.waiting_items.is_empty(), expired);
        assert_eq!(st.gateways["gw"].live_server_requests.is_empty(), expired);
    }
}
