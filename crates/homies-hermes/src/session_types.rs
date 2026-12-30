//! Typed DTOs for Hermes `session.list`, `session.active_list`, and `model.options` responses.

use std::collections::HashMap;

use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;

/// Session list row returned by canonical or standalone `session.list`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct SessionListRow {
    #[serde(default, deserialize_with = "null_to_string")]
    pub session_id: String,
    #[serde(default, deserialize_with = "null_to_string")]
    pub id: String,
    #[serde(default, deserialize_with = "null_to_string")]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "opt_display_string")]
    pub preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "opt_trimmed_string")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "opt_f64")]
    pub started_at: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(alias = "last_active_at", deserialize_with = "opt_f64")]
    pub last_active: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "opt_f64")]
    pub ended_at: Option<f64>,
    #[serde(default, deserialize_with = "null_to_u64")]
    pub message_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "opt_u64")]
    pub live_message_count: Option<u64>,
    #[serde(default, deserialize_with = "null_to_bool")]
    pub running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "opt_bool")]
    pub is_active: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "opt_trimmed_string")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "opt_trimmed_string")]
    pub resolved_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "opt_display_string")]
    pub root_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "opt_bool")]
    pub pinned: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "opt_bool")]
    pub archived: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "opt_bool")]
    pub unread: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "opt_trimmed_string")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(alias = "_lineage_root_id", deserialize_with = "opt_trimmed_string")]
    pub lineage_root_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[serde(alias = "_lineage_ids", deserialize_with = "null_string_vec")]
    pub lineage_ids: Vec<String>,
}

impl SessionListRow {
    /// Returns the non-empty stored or runtime identifier returned by either canonical or legacy gateways.
    pub fn effective_id(&self) -> &str {
        let sid = self.session_id.trim();
        if !sid.is_empty() {
            sid
        } else {
            self.id.trim()
        }
    }
}

/// Live runtime session row returned by standalone `session.active_list`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ActiveSessionRow {
    /// Ephemeral runtime session identifier.
    #[serde(default)]
    pub id: String,
    /// Fallback runtime session identifier if supplied under `session_id`.
    #[serde(default)]
    pub session_id: String,
    /// Durable stored session key (`session_key`), when assigned.
    #[serde(default)]
    pub session_key: Option<String>,
    /// Optional canonical durable alias if supplied under `resolved_id`.
    #[serde(default)]
    pub resolved_id: Option<String>,
    /// Lifecycle status (`working`, `streaming`, `waiting`, `starting`, `idle`, `resuming`).
    #[serde(default)]
    pub status: Option<String>,
    /// Explicit running boolean when supplied alongside or instead of `status`.
    #[serde(default)]
    pub running: Option<bool>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub root_title: Option<String>,
    #[serde(default)]
    pub preview: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub started_at: Option<f64>,
    #[serde(default)]
    pub message_count: u64,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub profile: Option<String>,
}

impl ActiveSessionRow {
    /// Return the live runtime identifier (`id`, falling back to `session_id`).
    pub fn runtime_id(&self) -> &str {
        let primary = self.id.trim();
        if !primary.is_empty() {
            primary
        } else {
            self.session_id.trim()
        }
    }

    /// Return the durable session key (`session_key`, `resolved_id`, or `runtime_id`).
    pub fn durable_id(&self) -> &str {
        self.session_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.resolved_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| self.runtime_id())
    }

    /// True when `status` or `running` indicates an active turn (`working`, `streaming`,
    /// `waiting`, `starting`, `resuming`).
    pub fn is_running(&self) -> bool {
        let from_status = self
            .status
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase);
        let status_active = matches!(
            from_status.as_deref(),
            Some(
                "working"
                    | "streaming"
                    | "waiting"
                    | "starting"
                    | "resuming"
                    | "running"
                    | "active"
            )
        );
        self.running.unwrap_or(false) || status_active
    }

    /// Project onto [`SessionListRow`], preserving the runtime `id` (`effective_id`) and
    /// durable `session_key` (`resolved_id`) so alias promotion and live routing both work.
    pub fn into_session_list_row(self) -> SessionListRow {
        let rt = self.runtime_id().to_string();
        let durable = self
            .session_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.resolved_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .map(str::to_string);
        let running = self.is_running();
        let primary_sid = if !rt.is_empty() {
            rt.clone()
        } else {
            durable.clone().unwrap_or_default()
        };
        SessionListRow {
            session_id: primary_sid,
            id: rt,
            title: self.title,
            preview: self.preview,
            source: self.source,
            started_at: self.started_at,
            message_count: self.message_count,
            running,
            model: self.model,
            resolved_id: durable,
            root_title: self.root_title,
            profile: self.profile,
            ..Default::default()
        }
    }
}

impl<'de> Deserialize<'de> for SessionListRow {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let row = Self::deserialize(deserializer)?;
        if row.session_id.trim().is_empty() && row.id.trim().is_empty() {
            return Err(de::Error::custom(
                "session.list row missing non-empty session_id or id",
            ));
        }
        Ok(row)
    }
}

impl Serialize for SessionListRow {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        Self::serialize(self, serializer)
    }
}

/// Model capability flags exposed by Hermes `model.options`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCapability {
    #[serde(default, deserialize_with = "null_to_bool")]
    pub reasoning: bool,
    #[serde(default, deserialize_with = "null_to_bool")]
    pub fast: bool,
}

/// Provider catalog row returned by Hermes `model.options`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayModelProvider {
    #[serde(default, deserialize_with = "null_to_string")]
    pub slug: String,
    #[serde(default, deserialize_with = "null_to_string")]
    pub name: String,
    #[serde(default, deserialize_with = "null_to_bool")]
    pub is_current: bool,
    #[serde(default, deserialize_with = "null_string_vec")]
    pub models: Vec<String>,
    #[serde(default, deserialize_with = "null_to_default")]
    pub capabilities: HashMap<String, ModelCapability>,
}

/// Live model & provider catalog returned by Hermes `model.options`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayModelOptions {
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default, deserialize_with = "null_to_default")]
    pub providers: Vec<GatewayModelProvider>,
}

fn null_to_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn null_to_string<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

fn opt_display_string<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.filter(|s| !s.trim().is_empty()))
}

fn opt_trimmed_string<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty()))
}

fn null_string_vec<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    let raw = Option::<Vec<Option<String>>>::deserialize(deserializer)?.unwrap_or_default();
    Ok(raw
        .into_iter()
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect())
}

fn opt_f64<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<f64>, D::Error> {
    match Option::<Value>::deserialize(deserializer)? {
        None => Ok(None),
        Some(Value::Number(num)) => Ok(num.as_f64().filter(|v| v.is_finite())),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            trimmed
                .parse::<f64>()
                .map(|v| v.is_finite().then_some(v))
                .map_err(de::Error::custom)
        }
        Some(other) => Err(de::Error::custom(format!("expected number, got {other}"))),
    }
}

fn opt_u64<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    match Option::<Value>::deserialize(deserializer)? {
        None => Ok(None),
        Some(Value::Number(num)) => {
            if let Some(u) = num.as_u64() {
                Ok(Some(u))
            } else if let Some(i) = num.as_i64() {
                Ok(Some(i.max(0) as u64))
            } else {
                let f = num.as_f64().unwrap_or(0.0);
                let clamped = if f.is_finite() && f >= 0.0 {
                    f as u64
                } else {
                    0
                };
                Ok(Some(clamped))
            }
        }
        Some(other) => Err(de::Error::custom(format!("expected count, got {other}"))),
    }
}

fn null_to_u64<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    Ok(opt_u64(deserializer)?.unwrap_or(0))
}

fn opt_bool<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<bool>, D::Error> {
    match Option::<Value>::deserialize(deserializer)? {
        None => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(b)),
        Some(Value::Number(num)) => num
            .as_i64()
            .map(|v| Some(v != 0))
            .or_else(|| num.as_u64().map(|v| Some(v != 0)))
            .ok_or_else(|| de::Error::custom("expected boolean or integer flag")),
        Some(other) => Err(de::Error::custom(format!("expected boolean, got {other}"))),
    }
}

fn null_to_bool<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Ok(opt_bool(deserializer)?.unwrap_or(false))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn deserializes_both_canonical_and_stored_session_row_shapes() {
        let canonical: SessionListRow = serde_json::from_value(json!({
            "session_id": "rt-live-1",
            "id": "rt-live-1",
            "title": "",
            "source": "gui",
            "started_at": 1700000000.5,
            "message_count": 6,
            "running": true,
            "model": "claude-sonnet-4-5",
            "resolved_id": "stored-1",
            "root_title": "Root Title"
        }))
        .unwrap();
        assert_eq!(canonical.effective_id(), "rt-live-1");
        assert_eq!(canonical.resolved_id.as_deref(), Some("stored-1"));
        assert_eq!(canonical.root_title.as_deref(), Some("Root Title"));
        assert!(canonical.running);

        let stored: SessionListRow = serde_json::from_value(json!({
            "id": "20261213_stored",
            "title": null,
            "preview": null,
            "source": null,
            "model": null,
            "started_at": null,
            "ended_at": null,
            "last_active": 1700000456.0,
            "message_count": 3,
            "is_active": true,
            "pinned": 1,
            "archived": 0,
            "unread": null,
            "_lineage_root_id": "20261210_root",
            "_lineage_ids": ["20261210_root", null, "  ", "20261213_stored"],
            "continuation_kind": "compression"
        }))
        .unwrap();
        assert_eq!(stored.effective_id(), "20261213_stored");
        assert_eq!(stored.title, "");
        assert_eq!(stored.preview, None);
        assert_eq!(stored.started_at, None);
        assert_eq!(stored.last_active, Some(1700000456.0));
        assert!(
            !stored.running,
            "SQLite is_active must not mark row running"
        );
        assert_eq!(stored.is_active, Some(true));
        assert_eq!(stored.pinned, Some(true));
        assert_eq!(stored.archived, Some(false));
        assert_eq!(stored.lineage_root_id.as_deref(), Some("20261210_root"));
        assert_eq!(stored.lineage_ids, vec!["20261210_root", "20261213_stored"]);
    }

    #[test]
    fn mixed_list_with_null_optionals_keeps_valid_sibling_rows() {
        let rows: Vec<SessionListRow> = serde_json::from_value(json!([
            {
                "session_id": null,
                "id": "untitled-null-row",
                "title": null,
                "preview": null,
                "source": "",
                "started_at": null,
                "last_active": null,
                "message_count": null,
                "live_message_count": null,
                "running": null,
                "model": "",
                "resolved_id": null,
                "root_title": null,
                "pinned": null,
                "archived": null,
                "_lineage_root_id": null,
                "_lineage_ids": null
            },
            {
                "session_id": "sibling-canon",
                "id": null,
                "title": "Valid Sibling",
                "preview": "Last message",
                "source": "desktop",
                "started_at": 1700000100,
                "message_count": 8,
                "running": false,
                "model": "gpt-5"
            }
        ]))
        .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].effective_id(), "untitled-null-row");
        assert_eq!(rows[0].title, "");
        assert_eq!(rows[0].source, None);
        assert_eq!(rows[0].model, None);
        assert_eq!(rows[0].message_count, 0);
        assert!(!rows[0].running);
        assert_eq!(rows[1].effective_id(), "sibling-canon");
        assert_eq!(rows[1].title, "Valid Sibling");
        assert_eq!(rows[1].message_count, 8);
    }

    #[test]
    fn never_accepts_missing_or_blank_identity() {
        for invalid in [
            json!({"title": "Missing both ids"}),
            json!({"session_id": null, "id": null, "title": "Null ids"}),
            json!({"session_id": "", "id": "   ", "title": "Blank ids"}),
            json!({"session_id": " ", "id": null, "resolved_id": "dur-1"}),
        ] {
            assert!(
                serde_json::from_value::<SessionListRow>(invalid.clone()).is_err(),
                "must reject identity-less row: {invalid}"
            );
        }
        let mixed_missing = json!([
            {"id": "valid-1", "title": null},
            {"id": null, "session_id": "", "title": "Broken"}
        ]);
        assert!(serde_json::from_value::<Vec<SessionListRow>>(mixed_missing).is_err());
    }
}
