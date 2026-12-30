//! Unit tests for the turn lifecycle: completion, sealing without a completion, late events.

use super::*;
use crate::message_merge::build_optimistic_message;

fn chat_with_pending_send() -> DirectChatRecord {
    let mut chat = DirectChatRecord::new("dm:inst:s1", "local", "s1", "Chat");
    chat.profile = Some("yumeko".to_string());
    chat.running = true;
    chat.streaming_text = "streamed".to_string();
    chat.streaming_thinking = "thinking".to_string();
    chat.messages.push(build_optimistic_message(
        "dm:inst:s1",
        "hello",
        "sub-1",
        1,
        100,
        Vec::new(),
    ));
    chat
}

fn outcome<'a>(text: &str, receipt: &'a TurnReceipt, error: Option<&str>) -> TurnOutcome<'a> {
    TurnOutcome {
        text: text.to_string(),
        reasoning: None,
        receipt,
        now: 200,
        error: error.map(str::to_string),
    }
}

fn complete(chat: &mut DirectChatRecord, text: &str, receipt: &TurnReceipt) {
    apply_turn_complete(chat, outcome(text, receipt, None));
}

fn ids(chat: &DirectChatRecord) -> Vec<&str> {
    chat.messages.iter().map(|m| m.id.as_str()).collect()
}

fn is_idle(chat: &DirectChatRecord) -> bool {
    !chat.running
        && chat.streaming_text.is_empty()
        && chat.streaming_thinking.is_empty()
        && chat.tool_events.is_empty()
        && chat.run_id.is_none()
}

#[test]
fn persisted_turn_binds_both_rows_to_their_durable_ids() {
    let mut chat = chat_with_pending_send();
    let receipt = TurnReceipt {
        submission_id: Some("sub-1".into()),
        user_row_id: Some(40),
        assistant_row_id: Some(42),
        admission_id: Some("adm-1".into()),
        ..Default::default()
    };
    complete(&mut chat, "done", &receipt);
    assert_eq!(ids(&chat), ["row:40", "row:42"]);
    assert_eq!(chat.messages[0].delivery_status.as_deref(), Some("sent"));
    assert_eq!(chat.messages[0].submission_id.as_deref(), Some("sub-1"));
    assert_eq!(chat.messages[1].seq, 42);
    assert_eq!(chat.messages[1].sender_name, "yumeko");
    assert_eq!(chat.messages[1].reasoning.as_deref(), Some("thinking"));
    assert!(!chat.running && chat.streaming_text.is_empty());

    // The same completion delivered again changes nothing.
    complete(&mut chat, "done", &receipt);
    assert_eq!(ids(&chat), ["row:40", "row:42"]);
}

#[test]
fn completion_without_row_ids_uses_a_stable_live_id() {
    let mut chat = chat_with_pending_send();
    let by_event = TurnReceipt {
        event_seq: Some(88),
        ..Default::default()
    };
    complete(&mut chat, "done", &by_event);
    complete(&mut chat, "done", &by_event);
    assert_eq!(ids(&chat), ["client:sub-1", "dm-msg:s1:88"]);

    let mut bare = chat_with_pending_send();
    complete(&mut bare, "", &TurnReceipt::default());
    complete(&mut bare, "streamed", &TurnReceipt::default());
    assert_eq!(bare.messages.len(), 2);
    assert_eq!(bare.messages[1].text, "streamed");
    assert!(bare.messages[1].id.starts_with("dm-msg:s1:h:"));
}

#[test]
fn legacy_completion_binds_only_an_unambiguous_pending_send() {
    let receipt = TurnReceipt {
        user_row_id: Some(40),
        ..Default::default()
    };
    let mut chat = chat_with_pending_send();
    complete(&mut chat, "done", &receipt);
    assert_eq!(chat.messages[0].id, "row:40");

    let mut two = chat_with_pending_send();
    two.messages.push(build_optimistic_message(
        "dm:inst:s1",
        "second",
        "sub-2",
        2,
        101,
        Vec::new(),
    ));
    complete(&mut two, "done", &receipt);
    assert!(two.messages.iter().all(|m| m.id != "row:40"));
}

#[test]
fn empty_completion_adds_no_message() {
    let mut chat = DirectChatRecord::new("dm:inst:s1", "local", "s1", "Chat");
    complete(&mut chat, "", &TurnReceipt::default());
    assert!(chat.messages.is_empty());
}

#[test]
fn duplicate_completion_is_a_no_op() {
    let receipt = TurnReceipt {
        submission_id: Some("sub-1".into()),
        user_row_id: Some(40),
        assistant_row_id: Some(42),
        ..Default::default()
    };
    let mut chat = chat_with_pending_send();
    assert!(begin_turn(&mut chat, Some("run-1"), 150));
    complete(&mut chat, "done", &receipt);
    assert!(is_idle(&chat));
    assert_eq!(chat.last_completed_run.as_deref(), Some("run-1"));

    let (messages, preview) = (chat.messages.clone(), chat.last_preview.clone());
    complete(&mut chat, "done", &receipt);
    assert_eq!(chat.messages, messages);
    assert_eq!(chat.last_preview, preview);
    assert!(is_idle(&chat));
    assert_eq!(chat.last_completed_run.as_deref(), Some("run-1"));

    // Also for a reply the gateway never identified, delivered again later.
    let mut bare = chat_with_pending_send();
    complete(&mut bare, "done", &TurnReceipt::default());
    let (messages, updated_at) = (bare.messages.clone(), bare.updated_at);
    let unidentified = TurnReceipt::default();
    let mut again = outcome("done", &unidentified, None);
    again.now = 900;
    apply_turn_complete(&mut bare, again);
    assert_eq!(bare.messages, messages);
    assert_eq!(bare.updated_at, updated_at);
}

#[test]
fn late_delta_after_completion_never_revives_the_indicator() {
    // A gateway that names runs: the sealed run is refused by id, even in a replayed start.
    let mut chat = chat_with_pending_send();
    assert!(begin_turn(&mut chat, Some("run-1"), 150));
    assert!(admit_live_event(&mut chat, Some("run-1")));
    assert!(!begin_turn(&mut chat, Some("run-1"), 150), "repeated start");
    complete(&mut chat, "done", &TurnReceipt::default());
    assert!(!admit_live_event(&mut chat, Some("run-1")));
    assert!(!begin_turn(&mut chat, Some("run-1"), 150));
    assert!(is_idle(&chat));

    // A gateway that names nothing: only an open turn takes deltas.
    let mut bare = chat_with_pending_send();
    assert!(admit_live_event(&mut bare, None));
    complete(&mut bare, "done", &TurnReceipt::default());
    assert!(!admit_live_event(&mut bare, None));
    assert!(is_idle(&bare));

    // The next turn is unaffected, and the run it replaces becomes the sealed one.
    assert!(admit_live_event(&mut chat, Some("run-2")));
    assert!(chat.running);
    assert_eq!(chat.run_id.as_deref(), Some("run-2"));
    assert!(begin_turn(&mut chat, Some("run-3"), 150));
    assert!(!admit_live_event(&mut chat, Some("run-2")));
    assert!(begin_turn(&mut bare, None, 150) && admit_live_event(&mut bare, None));
}

#[test]
fn terminal_statuses_are_recognised() {
    for status in [
        "completed",
        "failed",
        "cancelled",
        "error",
        "idle",
        "done",
        " Completed ",
    ] {
        assert!(is_terminal_status(status), "{status}");
    }
    for status in ["running", "started", "queued", ""] {
        assert!(!is_terminal_status(status), "{status}");
    }
    assert!(is_failed_status("failed") && is_failed_status("ERROR"));
    assert!(!is_failed_status("cancelled") && !is_failed_status("completed"));
    assert_eq!(
        failure_reason(Some(" quota exceeded ".into())),
        "quota exceeded"
    );
    assert_eq!(failure_reason(Some("  ".into())), failure_reason(None));
}

#[test]
fn terminal_seal_keeps_the_streamed_text_and_is_idempotent() {
    let mut chat = chat_with_pending_send();
    assert!(admit_live_event(&mut chat, Some("run-1")));
    assert!(seal_open_turn(&mut chat, None, 200));
    assert!(is_idle(&chat));
    assert_eq!(chat.last_completed_run.as_deref(), Some("run-1"));
    assert_eq!(chat.messages.len(), 2);
    assert_eq!(chat.messages[1].text, "streamed");
    assert_eq!(chat.messages[1].reasoning.as_deref(), Some("thinking"));
    assert!(chat.messages[1].id.starts_with("dm-msg:s1:open:"));

    // The same terminal signal again changes nothing.
    let messages = chat.messages.clone();
    assert!(!seal_open_turn(&mut chat, Some("late".into()), 300));
    assert_eq!(chat.messages, messages);

    // The completion that arrives after all replaces the sealed partial reply.
    let receipt = TurnReceipt {
        user_row_id: Some(40),
        assistant_row_id: Some(42),
        ..Default::default()
    };
    complete(&mut chat, "streamed to the end", &receipt);
    assert_eq!(ids(&chat), ["row:40", "row:42"]);
    assert_eq!(chat.messages[1].text, "streamed to the end");
    assert_eq!(chat.messages[1].reasoning.as_deref(), Some("thinking"));
}

#[test]
fn sealed_partial_reply_survives_an_unrelated_completion() {
    let mut chat = chat_with_pending_send();
    assert!(seal_open_turn(&mut chat, None, 200));
    complete(&mut chat, "a different reply", &TurnReceipt::default());
    let texts: Vec<&str> = chat.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["hello", "streamed", "a different reply"]);
}

#[test]
fn failed_completion_without_text_shows_one_notice() {
    let mut chat = chat_with_pending_send();
    chat.streaming_text.clear();
    let receipt = TurnReceipt::default();
    apply_turn_complete(&mut chat, outcome("", &receipt, Some("quota exceeded")));
    assert!(is_idle(&chat));
    assert_eq!(chat.messages.len(), 2);
    let notice = chat.messages[1].clone();
    assert_eq!(notice.text, "Turn failed: quota exceeded");
    assert_eq!(
        (notice.role.as_str(), notice.event_kind.as_str()),
        ("system", "turn.failed")
    );
    let failure = notice.failure.as_ref().unwrap();
    assert_eq!(failure.failure_reason.as_deref(), Some("quota exceeded"));
    assert!(!failure.partial);
    assert_eq!(chat.last_preview.as_deref(), Some(notice.text.as_str()));

    // Delivered again, even after the prompt row was confirmed: still one notice.
    apply_turn_complete(&mut chat, outcome("", &receipt, Some("quota exceeded")));
    chat.messages[0].id = "row:40".to_string();
    apply_turn_complete(&mut chat, outcome("", &receipt, Some("quota exceeded")));
    assert_eq!(chat.messages.len(), 2);

    // A reply for the same turn replaces the notice.
    complete(&mut chat, "recovered", &receipt);
    let texts: Vec<&str> = chat.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["hello", "recovered"]);
}

#[test]
fn failure_with_text_keeps_the_text_and_adds_no_notice() {
    let mut chat = chat_with_pending_send();
    let receipt = TurnReceipt::default();
    apply_turn_complete(&mut chat, outcome("", &receipt, Some("stream cut")));
    assert_eq!(chat.messages.len(), 2);
    assert_eq!(chat.messages[1].text, "streamed");
    assert_eq!(chat.messages[1].role, "assistant");
}

#[test]
fn failure_notice_stays_with_its_turn_once_the_prompt_is_confirmed() {
    let mut chat = chat_with_pending_send();
    chat.streaming_text.clear();
    let receipt = TurnReceipt {
        submission_id: Some("sub-1".into()),
        user_row_id: Some(40),
        ..Default::default()
    };
    apply_turn_complete(&mut chat, outcome("", &receipt, Some("boom")));
    assert_eq!(chat.messages[0].id, "row:40");
    assert!(chat.messages[1].id.starts_with("turn-error:s1:"));
    assert!(!is_provisional(&chat.messages[1]));

    // The next turn's rows land after the notice instead of above it.
    let later = TurnReceipt {
        user_row_id: Some(43),
        assistant_row_id: Some(44),
        ..Default::default()
    };
    chat.messages.push(build_optimistic_message(
        "dm:inst:s1",
        "again",
        "sub-2",
        next_seq(&chat.messages),
        300,
        Vec::new(),
    ));
    complete(&mut chat, "fine now", &later);
    let texts: Vec<&str> = chat.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["hello", "Turn failed: boom", "again", "fine now"]);
}

#[test]
fn interim_text_is_rescued_when_no_final_text_arrives() {
    let mut chat = chat_with_pending_send();
    chat.streaming_text.clear();
    assert!(append_interim(&mut chat, "Checking the logs.", false));
    assert!(
        !append_interim(&mut chat, "Checking the logs.", false),
        "repeat"
    );
    assert!(!append_interim(&mut chat, "already shown", true));
    assert!(!append_interim(&mut chat, "  ", false));
    chat.streaming_text.push_str("All clear.");
    complete(&mut chat, "", &TurnReceipt::default());
    assert_eq!(chat.messages[1].text, "Checking the logs.\n\nAll clear.");

    // Interim text alone is still a reply; a final text, when sent, wins over it.
    let mut only_interim = chat_with_pending_send();
    only_interim.streaming_text.clear();
    assert!(append_interim(&mut only_interim, "Partial answer", false));
    assert!(seal_open_turn(
        &mut only_interim,
        Some("cut off".into()),
        200
    ));
    assert_eq!(only_interim.messages.len(), 2);
    assert_eq!(only_interim.messages[1].text, "Partial answer");

    let mut with_final = chat_with_pending_send();
    assert!(append_interim(&mut with_final, "interim", false));
    assert_eq!(with_final.streaming_text, "streamed\n\ninterim\n\n");
    complete(&mut with_final, "final", &TurnReceipt::default());
    assert_eq!(with_final.messages[1].text, "final");
}

#[test]
fn idle_session_row_ends_a_turn_unless_the_turn_just_began() {
    // A list fetched before the turn started may still say idle right after its start.
    let mut chat = chat_with_pending_send();
    assert!(begin_turn(&mut chat, None, 1_000));
    chat.streaming_text = "half".to_string();
    assert!(!seal_on_idle_row(&mut chat, 1_003));
    assert!(chat.running && chat.streaming_text == "half");

    // Once the turn has been open longer than a sync period, the idle row is the authority.
    assert!(seal_on_idle_row(&mut chat, 1_010));
    assert!(is_idle(&chat));
    assert_eq!(chat.messages[1].text, "half");
    assert!(!seal_on_idle_row(&mut chat, 1_020), "already sealed");

    // Stale streamed text of a chat that is not running is sealed without any wait.
    let mut stale = chat_with_pending_send();
    stale.running = false;
    stale.updated_at = 1_000;
    assert!(seal_on_idle_row(&mut stale, 1_001));
    assert!(is_idle(&stale));
}

#[test]
fn idle_session_row_never_seals_while_admission_is_open() {
    let mut chat = chat_with_pending_send();
    chat.active_admission_id = Some("adm-open".to_string());
    chat.updated_at = 1_000;

    assert!(!seal_on_idle_row(&mut chat, 9_999));
    assert!(chat.running);
    assert_eq!(chat.streaming_text, "streamed");
    assert_eq!(chat.active_admission_id.as_deref(), Some("adm-open"));

    let receipt = TurnReceipt {
        admission_id: Some("adm-open".to_string()),
        submission_id: Some("sub-1".to_string()),
        user_row_id: Some(40),
        assistant_row_id: Some(42),
        ..Default::default()
    };
    complete(&mut chat, "final reply", &receipt);
    assert!(is_idle(&chat));
    assert!(chat.active_admission_id.is_none());
}
