//! Encrypted `HMX1` outbound write intent journal backed by `LocalIndexStore`.

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::dto_views::AttachmentView;
use crate::error::{CoreError, CoreResult};
use crate::store::{now_unix_secs, LocalIndexStore};

/// Operation class recorded in the encrypted `outbound_intents` journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboundIntentKind {
    /// 1:1 direct message sent via `prompt.submit`.
    DirectSend,
    /// 1:1 session creation sent via `session.create`.
    SessionCreate,
    /// Group room message sent via `groups.send` or `/rooms/copies/messages`.
    GroupSend,
    /// Queued prompt cancellation sent via `prompt.cancel`.
    QueuedCancel,
}

impl OutboundIntentKind {
    /// Canonical database string representation of this intent kind.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::DirectSend => "direct_send",
            Self::SessionCreate => "session_create",
            Self::GroupSend => "group_send",
            Self::QueuedCancel => "queued_cancel",
        }
    }

    /// Parse a stored database kind string into [`OutboundIntentKind`].
    pub fn from_str_kind(raw: &str) -> CoreResult<Self> {
        match raw.trim() {
            "direct_send" => Ok(Self::DirectSend),
            "session_create" => Ok(Self::SessionCreate),
            "group_send" => Ok(Self::GroupSend),
            "queued_cancel" => Ok(Self::QueuedCancel),
            other => Err(CoreError::InvalidCommand(format!(
                "unknown outbound intent kind '{other}'"
            ))),
        }
    }
}

/// Lifecycle state of a persisted outbound write intent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboundIntentStatus {
    /// Persisted locally and currently in flight before gateway admission.
    #[default]
    Submitting,
    /// Admitted into the gateway session queue behind an active turn.
    Queued,
    /// Admitted by the gateway and running or awaiting terminal confirmation.
    Admitted,
    /// Failed before gateway admission; safe to retry with the same idempotency key.
    FailedPreAdmission,
    /// Admitted turn failed before side effects; retryable according to receipt metadata.
    FailedUnprocessed,
    /// Admitted turn failed after side effects ran; never auto-retried.
    FailedPartial,
    /// Terminal success or explicitly superseded by a new turn.
    Completed,
    /// Cancelled or interrupted before completing.
    Cancelled,
}

impl OutboundIntentStatus {
    /// True while the intent has not reached a terminal state (`Completed` or `Cancelled`).
    pub fn is_open(&self) -> bool {
        !matches!(self, Self::Completed | Self::Cancelled)
    }
}

/// Encrypted payload stored inside an [`OutboundIntent`] row.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboundIntentPayload {
    /// Current lifecycle state of this intent.
    pub status: OutboundIntentStatus,
    /// Target gateway id when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway_id: Option<String>,
    /// Stable wire idempotency key (`submission_id`, `request_id`, or `u-{intent_id}`).
    pub wire_id: String,
    /// Gateway admission id once `prompt.submit` acknowledges the turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission_id: Option<String>,
    /// Prompt or message body.
    #[serde(default)]
    pub text: String,
    /// Optional group thread id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    /// Optional profile override for session creation or direct sends; for group sends,
    /// the profile route the send was attempted on once `profile_bound` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// True when `profile` records the exact route a group send was attempted on, so a
    /// retry verifies and resends on that route instead of the room's current owner.
    #[serde(default)]
    pub profile_bound: bool,
    /// Optional model override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional reasoning effort override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    /// Cached local attachments linked to this send.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentView>,
    /// Latest failure detail returned by the gateway or transport.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_reason: Option<String>,
    /// Whether the gateway marked the failure retryable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_retryable: Option<bool>,
    /// True when tool calls or other side effects ran before failure.
    #[serde(default)]
    pub partial_side_effects: bool,
    /// Prior closed `admission_id` when this intent is an explicit retry turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_of_admission_id: Option<String>,
}

/// One durable, encrypted outbound write intent row in `outbound_intents`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboundIntent {
    /// Client-generated UUID or idempotency identifier.
    pub intent_id: String,
    /// Operation kind.
    pub kind: OutboundIntentKind,
    /// Owning conversation id.
    pub conversation_id: String,
    /// Encrypted payload opened from `payload_hmx1`.
    pub payload: OutboundIntentPayload,
    /// Unix epoch seconds when this intent was last persisted.
    pub updated_at: i64,
}

impl LocalIndexStore {
    /// Seal and upsert an [`OutboundIntent`] in the encrypted `outbound_intents` table.
    pub fn save_intent(&self, intent: &OutboundIntent) -> CoreResult<()> {
        let kind = intent.kind.as_str();
        let aad = intent_aad(&intent.intent_id, kind, &intent.conversation_id);
        let sealed = self.seal_json(&aad, &intent.payload)?;
        let ts = if intent.updated_at > 0 {
            intent.updated_at
        } else {
            now_unix_secs()
        };
        self.conn.execute(
            "INSERT INTO outbound_intents (intent_id, kind, conversation_id, payload_hmx1, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(intent_id) DO UPDATE SET
                kind = excluded.kind,
                conversation_id = excluded.conversation_id,
                payload_hmx1 = excluded.payload_hmx1,
                updated_at = excluded.updated_at",
            params![&intent.intent_id, kind, &intent.conversation_id, sealed, ts],
        )?;
        Ok(())
    }

    /// Load and decrypt one [`OutboundIntent`] by `intent_id`, if present.
    pub fn load_intent(&self, intent_id: &str) -> CoreResult<Option<OutboundIntent>> {
        let row: Option<(String, String, Vec<u8>, i64)> = self
            .conn
            .query_row(
                "SELECT kind, conversation_id, payload_hmx1, updated_at
                 FROM outbound_intents WHERE intent_id = ?1",
                params![intent_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        row.map(|(kind_raw, conversation_id, blob, updated_at)| {
            self.decode_intent_row(intent_id, &kind_raw, conversation_id, &blob, updated_at)
        })
        .transpose()
    }

    /// Load and decrypt all non-terminal intents ordered oldest-first for restart hydration.
    pub fn load_open_intents(&self) -> CoreResult<Vec<OutboundIntent>> {
        let mut stmt = self.conn.prepare(
            "SELECT intent_id, kind, conversation_id, payload_hmx1, updated_at
             FROM outbound_intents ORDER BY updated_at ASC, intent_id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Vec<u8>>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (intent_id, kind_raw, conversation_id, blob, updated_at) = row?;
            let intent =
                self.decode_intent_row(&intent_id, &kind_raw, conversation_id, &blob, updated_at)?;
            if intent.payload.status.is_open() {
                out.push(intent);
            }
        }
        Ok(out)
    }

    /// Delete intent rows whose `updated_at` timestamp is strictly older than `older_than`.
    pub fn prune_intents(&self, older_than: i64) -> CoreResult<usize> {
        let count = self.conn.execute(
            "DELETE FROM outbound_intents WHERE updated_at < ?1",
            params![older_than],
        )?;
        Ok(count)
    }

    /// Remove one intent row by `intent_id`.
    pub fn delete_intent(&self, intent_id: &str) -> CoreResult<()> {
        self.conn.execute(
            "DELETE FROM outbound_intents WHERE intent_id = ?1",
            params![intent_id],
        )?;
        Ok(())
    }

    /// Re-key persisted intents when a staged conversation adopts a durable session id.
    pub fn rekey_intents(
        &self,
        from_conversation_id: &str,
        to_conversation_id: &str,
    ) -> CoreResult<usize> {
        if from_conversation_id == to_conversation_id {
            return Ok(0);
        }
        let matching: Vec<(String, String, Vec<u8>, i64)> = {
            let mut stmt = self.conn.prepare(
                "SELECT intent_id, kind, payload_hmx1, updated_at
                 FROM outbound_intents WHERE conversation_id = ?1",
            )?;
            let rows = stmt.query_map(params![from_conversation_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let mut moved = 0;
        for (intent_id, kind_raw, blob, updated_at) in matching {
            let mut intent = self.decode_intent_row(
                &intent_id,
                &kind_raw,
                from_conversation_id.to_string(),
                &blob,
                updated_at,
            )?;
            intent.conversation_id = to_conversation_id.to_string();
            self.save_intent(&intent)?;
            moved += 1;
        }
        Ok(moved)
    }

    fn decode_intent_row(
        &self,
        intent_id: &str,
        kind_raw: &str,
        conversation_id: String,
        blob: &[u8],
        updated_at: i64,
    ) -> CoreResult<OutboundIntent> {
        let kind = OutboundIntentKind::from_str_kind(kind_raw)?;
        let aad = intent_aad(intent_id, kind.as_str(), &conversation_id);
        let payload: OutboundIntentPayload = self.open_json(&aad, blob)?;
        Ok(OutboundIntent {
            intent_id: intent_id.to_string(),
            kind,
            conversation_id,
            payload,
            updated_at,
        })
    }
}

fn intent_aad(intent_id: &str, kind: &str, conversation_id: &str) -> Vec<u8> {
    format!("homies:index:v1:outbound_intents:{intent_id}:{kind}:{conversation_id}").into_bytes()
}

pub(crate) fn ensure_unlocked_intent_lookup(locked: bool) -> CoreResult<()> {
    if locked {
        return Err(CoreError::Locked(
            "Homies is locked; unlock with passcode first".to_string(),
        ));
    }
    Ok(())
}

pub(crate) fn sanitize_direct_create_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with("pending:") || trimmed.starts_with("room:") {
        return None;
    }
    Some(trimmed.to_string())
}

pub(crate) fn completed_session_create_target<'a>(
    record: Option<&'a OutboundIntent>,
    expected_intent_id: &str,
) -> Option<&'a str> {
    let record = record?;
    let clean = expected_intent_id.trim();
    if clean.is_empty()
        || record.intent_id != clean
        || record.kind != OutboundIntentKind::SessionCreate
        || record.payload.status != OutboundIntentStatus::Completed
    {
        return None;
    }
    let conv_id = record.conversation_id.trim();
    if conv_id.is_empty() || conv_id.starts_with("pending:") || conv_id.starts_with("room:") {
        return None;
    }
    Some(conv_id)
}

pub(crate) fn validate_session_create_binding(
    record: &OutboundIntent,
    gateway_id: &str,
    profile: &Option<String>,
    title: &str,
    model: &Option<String>,
    reasoning_effort: &Option<String>,
) -> CoreResult<()> {
    if record.kind != OutboundIntentKind::SessionCreate
        || record.payload.gateway_id.as_deref() != Some(gateway_id)
        || &record.payload.profile != profile
        || record.payload.text != title
        || &record.payload.model != model
        || &record.payload.reasoning_effort != reasoning_effort
    {
        return Err(CoreError::InvalidCommand(
            "intent_id is already bound to different session.create parameters".into(),
        ));
    }
    Ok(())
}

/// Reject a reused direct-send `intent_id` whose text, model, reasoning effort, or
/// attachment identity differs from the stored intent. Attachments are compared as
/// decoded `(name, mime, byte length)` triples, matching what `store_attachments`
/// persisted into the intent's [`AttachmentView`]s.
pub(crate) fn validate_direct_send_binding(
    record: &OutboundIntent,
    text: &str,
    model: &Option<String>,
    reasoning_effort: &Option<String>,
    attachments: &[(String, String, Vec<u8>)],
) -> CoreResult<()> {
    let attachments_match = attachments.len() == record.payload.attachments.len()
        && attachments.iter().zip(&record.payload.attachments).all(
            |((name, mime, bytes), view)| {
                view.name.as_deref() == Some(name.as_str())
                    && view.mime == *mime
                    && view.size == Some(bytes.len() as u64)
            },
        );
    if record.kind != OutboundIntentKind::DirectSend
        || record.payload.text != text
        || &record.payload.model != model
        || &record.payload.reasoning_effort != reasoning_effort
        || !attachments_match
    {
        return Err(CoreError::InvalidCommand(
            "intent_id is already bound to a different target or message".into(),
        ));
    }
    Ok(())
}

pub(crate) fn classify_mutation_rpc_failure(
    err: &homies_hermes::HermesError,
) -> (OutboundIntentStatus, bool) {
    match err {
        homies_hermes::HermesError::Disconnected => {
            (OutboundIntentStatus::FailedPreAdmission, true)
        }
        homies_hermes::HermesError::Timeout
        | homies_hermes::HermesError::Closed
        | homies_hermes::HermesError::WebSocket(_)
        | homies_hermes::HermesError::RpcError { code: -32000, .. } => {
            (OutboundIntentStatus::Submitting, false)
        }
        _ => (OutboundIntentStatus::FailedPreAdmission, false),
    }
}

#[cfg(test)]
#[path = "store_intents_test.rs"]
mod tests;
