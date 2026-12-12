//! Canonical `runtime.describe` owner identity RPC.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};

use crate::client::GatewayConnection;
use crate::error::{HermesError, Result};

/// Owner identity and canonical capabilities returned by `runtime.describe`.
///
/// Two gateway endpoints that report the same `instance_id` are aliases of one Hermes backend.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RuntimeDescription {
    #[serde(default, deserialize_with = "null_as_default")]
    pub instance_id: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub profile_id: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub authority_epoch: i64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub capabilities: Vec<String>,
    /// `{sources, parameters}` descriptor for `session.create`; kept open for forward compatibility.
    #[serde(default)]
    pub session_create: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skin: Option<Value>,
}

impl RuntimeDescription {
    /// Parse a `runtime.describe` result, tolerating missing, null, and unknown fields.
    pub fn from_value(value: Value) -> Result<Self> {
        serde_json::from_value(value)
            .map_err(|err| HermesError::Protocol(format!("invalid runtime.describe result: {err}")))
    }

    /// The backend instance identifier, or `None` when the gateway did not report one.
    pub fn instance(&self) -> Option<&str> {
        Some(self.instance_id.trim()).filter(|id| !id.is_empty())
    }

    /// The owning profile identifier, or `None` when the gateway did not report one.
    pub fn profile(&self) -> Option<&str> {
        Some(self.profile_id.trim()).filter(|id| !id.is_empty())
    }

    pub fn has_capability(&self, name: &str) -> bool {
        self.capabilities.iter().any(|cap| cap == name)
    }

    /// Return the preferred `session.create` source advertised by the runtime, preferring
    /// `"desktop"`, then `"gui"`, then the first non-empty advertised entry.
    pub fn preferred_session_source(&self) -> Option<&str> {
        let sources: Vec<&str> = self
            .session_create
            .get("sources")
            .and_then(Value::as_array)?
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        sources
            .iter()
            .copied()
            .find(|s| *s == "desktop")
            .or_else(|| sources.iter().copied().find(|s| *s == "gui"))
            .or_else(|| sources.first().copied())
    }

    /// Return the parameter names advertised for `session.create`, or `None` if undeclared.
    pub fn session_create_parameters(&self) -> Option<Vec<&str>> {
        let items = self
            .session_create
            .get("parameters")
            .and_then(Value::as_array)?;
        Some(
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect(),
        )
    }

    /// Infer the explicit session dialect advertised by `runtime.describe`, when non-empty.
    pub(crate) fn explicit_session_dialect(&self) -> Option<crate::rpc_compat::SessionDialect> {
        if let Some(params) = self.session_create_parameters() {
            if params.contains(&"request_id") || params.contains(&"reasoning") {
                return Some(crate::rpc_compat::SessionDialect::Canonical);
            }
            if params.contains(&"idempotency_key") || params.contains(&"reasoning_effort") {
                return Some(crate::rpc_compat::SessionDialect::Standalone);
            }
        }
        if self.has_capability("session_authority_v1")
            || self.session_create_parameters().is_some()
            || self.instance().is_some()
            || self.authority_epoch > 0
        {
            return Some(crate::rpc_compat::SessionDialect::Canonical);
        }
        None
    }
}

/// Treat an explicit JSON `null` like a missing field.
fn null_as_default<'de, D, T>(deserializer: D) -> std::result::Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

impl GatewayConnection {
    /// Ask the gateway who owns it. Older gateways answer with a JSON-RPC error, which callers
    /// treat as "identity unknown".
    pub async fn runtime_describe(&self) -> Result<RuntimeDescription> {
        let value = self.call_rpc("runtime.describe", Some(json!({}))).await?;
        let desc = RuntimeDescription::from_value(value)?;
        self.set_runtime_description(desc.clone());
        Ok(desc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_describe_deserializes_canonical_result() {
        let desc = RuntimeDescription::from_value(json!({
            "instance_id": "inst-7f3a",
            "profile_id": "default",
            "authority_epoch": 12,
            "capabilities": ["session_authority_v1", "display_v1"],
            "session_create": {"sources": ["gui", "tui"], "parameters": ["title", "model"]},
            "skin": {"name": "ares"},
            "future_field": true
        }))
        .unwrap();
        assert_eq!(desc.instance(), Some("inst-7f3a"));
        assert_eq!(desc.profile(), Some("default"));
        assert_eq!(desc.authority_epoch, 12);
        assert!(desc.has_capability("display_v1"));
        assert!(!desc.has_capability("missing"));
        assert_eq!(desc.session_create["sources"][0], "gui");
        assert_eq!(desc.skin.unwrap()["name"], "ares");
    }

    #[test]
    fn runtime_describe_tolerates_sparse_and_null_fields() {
        let desc = RuntimeDescription::from_value(json!({
            "instance_id": "  ",
            "capabilities": null,
            "authority_epoch": null
        }))
        .unwrap();
        assert_eq!(desc.instance(), None);
        assert_eq!(desc.profile(), None);
        assert_eq!(desc.authority_epoch, 0);
        assert!(desc.capabilities.is_empty());
        assert!(desc.session_create.is_null());
        assert!(desc.skin.is_none());

        assert!(RuntimeDescription::from_value(json!("nope")).is_err());
    }
}
