//! Typed `groups.*` JSON-RPC 2.0 client methods for Hermes hosted rooms.

use serde_json::{json, Map, Value};

use crate::client::GatewayConnection;
use crate::error::{HermesError, Result};
pub use crate::groups_types::{
    GroupsCapabilitiesResult, GroupsListResult, GroupsLogResult, GroupsSendResult,
    GroupsStateResult, PeerRouteStatus, Room, RoomActor, RoomAuthority, RoomDriverStatus,
    RoomEvent, RoomMember, RoomMemberActivity, RoomMemberInput,
};

fn with_optional_profile(mut obj: Map<String, Value>, profile: Option<&str>) -> Value {
    if let Some(p) = profile.map(str::trim).filter(|s| !s.is_empty()) {
        obj.insert("profile".to_string(), Value::String(p.to_string()));
    }
    Value::Object(obj)
}

impl GatewayConnection {
    pub async fn groups_capabilities(
        &self,
        profile: Option<&str>,
    ) -> Result<GroupsCapabilitiesResult> {
        let params = with_optional_profile(Map::new(), profile);
        let val = self.call_rpc("groups.capabilities", Some(params)).await?;
        serde_json::from_value(val).map_err(|err| {
            HermesError::Protocol(format!("invalid groups.capabilities result: {err}"))
        })
    }

    pub async fn groups_list(
        &self,
        include_disbanded: bool,
        limit: Option<u32>,
        offset: Option<u32>,
        profile: Option<&str>,
    ) -> Result<GroupsListResult> {
        let mut obj = Map::new();
        obj.insert(
            "include_disbanded".to_string(),
            Value::Bool(include_disbanded),
        );
        if let Some(l) = limit {
            obj.insert("limit".to_string(), Value::from(l));
        }
        if let Some(o) = offset {
            obj.insert("offset".to_string(), Value::from(o));
        }
        let val = self
            .call_rpc("groups.list", Some(with_optional_profile(obj, profile)))
            .await?;
        parse_groups_list_result(val, limit, offset)
    }

    pub async fn groups_create(
        &self,
        room_id: &str,
        name: &str,
        members: &[RoomMemberInput],
        profile: Option<&str>,
    ) -> Result<Room> {
        let mut obj = Map::new();
        obj.insert("room_id".to_string(), Value::String(room_id.to_string()));
        obj.insert("name".to_string(), Value::String(name.to_string()));
        obj.insert(
            "members".to_string(),
            serde_json::to_value(members)
                .map_err(|err| HermesError::Protocol(format!("invalid room members: {err}")))?,
        );
        let val = self
            .call_rpc("groups.create", Some(with_optional_profile(obj, profile)))
            .await?;
        let room_val = val.get("room").cloned().unwrap_or(val);
        serde_json::from_value(room_val)
            .map_err(|err| HermesError::Protocol(format!("invalid groups.create result: {err}")))
    }

    pub async fn groups_state(
        &self,
        room_id: &str,
        include_disbanded: bool,
        profile: Option<&str>,
    ) -> Result<GroupsStateResult> {
        let mut obj = Map::new();
        obj.insert("room_id".to_string(), Value::String(room_id.to_string()));
        obj.insert(
            "include_disbanded".to_string(),
            Value::Bool(include_disbanded),
        );
        let val = self
            .call_rpc("groups.state", Some(with_optional_profile(obj, profile)))
            .await?;
        serde_json::from_value(val)
            .map_err(|err| HermesError::Protocol(format!("invalid groups.state result: {err}")))
    }

    pub async fn groups_log(
        &self,
        room_id: &str,
        since_seq: i64,
        limit: Option<u32>,
        include_disbanded: bool,
        profile: Option<&str>,
    ) -> Result<GroupsLogResult> {
        let mut obj = Map::new();
        obj.insert("room_id".to_string(), Value::String(room_id.to_string()));
        obj.insert("since_seq".to_string(), Value::from(since_seq));
        if let Some(l) = limit {
            obj.insert("limit".to_string(), Value::from(l));
        }
        obj.insert(
            "include_disbanded".to_string(),
            Value::Bool(include_disbanded),
        );
        let val = self
            .call_rpc("groups.log", Some(with_optional_profile(obj, profile)))
            .await?;
        parse_groups_log_result(val)
    }

    pub async fn groups_send(
        &self,
        room_id: &str,
        event_id: Option<&str>,
        text: &str,
        thread_id: &str,
        profile: Option<&str>,
    ) -> Result<GroupsSendResult> {
        let mut obj = Map::new();
        obj.insert("room_id".to_string(), Value::String(room_id.to_string()));
        if let Some(eid) = event_id {
            obj.insert("event_id".to_string(), Value::String(eid.to_string()));
        }
        obj.insert(
            "payload".to_string(),
            json!({
                "text": text,
                "thread_id": thread_id,
            }),
        );
        let val = self
            .call_rpc("groups.send", Some(with_optional_profile(obj, profile)))
            .await?;
        serde_json::from_value(val)
            .map_err(|err| HermesError::Protocol(format!("invalid groups.send result: {err}")))
    }

    pub async fn groups_rename(
        &self,
        room_id: &str,
        event_id: &str,
        name: &str,
        profile: Option<&str>,
    ) -> Result<Room> {
        let mut obj = Map::new();
        obj.insert("room_id".to_string(), Value::String(room_id.to_string()));
        obj.insert("event_id".to_string(), Value::String(event_id.to_string()));
        obj.insert("name".to_string(), Value::String(name.to_string()));
        let val = self
            .call_rpc("groups.rename", Some(with_optional_profile(obj, profile)))
            .await?;
        let room_val = val.get("room").cloned().unwrap_or(val);
        serde_json::from_value(room_val)
            .map_err(|err| HermesError::Protocol(format!("invalid groups.rename result: {err}")))
    }

    pub async fn groups_stop(
        &self,
        room_id: &str,
        cancel_id: Option<&str>,
        profile: Option<&str>,
    ) -> Result<Value> {
        let mut obj = Map::new();
        obj.insert("room_id".to_string(), Value::String(room_id.to_string()));
        if let Some(cid) = cancel_id {
            obj.insert("cancel_id".to_string(), Value::String(cid.to_string()));
        }
        self.call_rpc("groups.stop", Some(with_optional_profile(obj, profile)))
            .await
    }

    pub async fn groups_disband(
        &self,
        room_id: &str,
        cancel_id: Option<&str>,
        profile: Option<&str>,
    ) -> Result<Value> {
        let mut obj = Map::new();
        obj.insert("room_id".to_string(), Value::String(room_id.to_string()));
        if let Some(cid) = cancel_id {
            obj.insert("cancel_id".to_string(), Value::String(cid.to_string()));
        }
        self.call_rpc("groups.disband", Some(with_optional_profile(obj, profile)))
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn groups_approve(
        &self,
        room_id: &str,
        member_id: &str,
        task_id: &str,
        execution_generation: i64,
        choice: &str,
        request_id: &str,
        profile: Option<&str>,
    ) -> Result<Value> {
        let mut obj = Map::new();
        obj.insert("room_id".to_string(), Value::String(room_id.to_string()));
        obj.insert(
            "member_id".to_string(),
            Value::String(member_id.to_string()),
        );
        obj.insert("task_id".to_string(), Value::String(task_id.to_string()));
        obj.insert(
            "execution_generation".to_string(),
            Value::from(execution_generation),
        );
        obj.insert("choice".to_string(), Value::String(choice.to_string()));
        obj.insert(
            "request_id".to_string(),
            Value::String(request_id.to_string()),
        );
        self.call_rpc("groups.approve", Some(with_optional_profile(obj, profile)))
            .await
    }

    pub async fn groups_retry(
        &self,
        room_id: &str,
        member_id: &str,
        task_id: &str,
        execution_generation: i64,
        profile: Option<&str>,
    ) -> Result<Value> {
        let mut obj = Map::new();
        obj.insert("room_id".to_string(), Value::String(room_id.to_string()));
        obj.insert(
            "member_id".to_string(),
            Value::String(member_id.to_string()),
        );
        obj.insert("task_id".to_string(), Value::String(task_id.to_string()));
        obj.insert(
            "execution_generation".to_string(),
            Value::from(execution_generation),
        );
        self.call_rpc("groups.retry", Some(with_optional_profile(obj, profile)))
            .await
    }

    pub async fn groups_discard(
        &self,
        room_id: &str,
        member_id: &str,
        task_id: &str,
        execution_generation: i64,
        profile: Option<&str>,
    ) -> Result<Value> {
        let mut obj = Map::new();
        obj.insert("room_id".to_string(), Value::String(room_id.to_string()));
        obj.insert(
            "member_id".to_string(),
            Value::String(member_id.to_string()),
        );
        obj.insert("task_id".to_string(), Value::String(task_id.to_string()));
        obj.insert(
            "execution_generation".to_string(),
            Value::from(execution_generation),
        );
        self.call_rpc("groups.discard", Some(with_optional_profile(obj, profile)))
            .await
    }
}

/// Parse a `groups.log` result matching the `{events, cursor, has_more}` schema.
///
/// `events` is required and must be an array: an empty object would otherwise deserialize
/// into an empty, terminal page through serde defaults, and callers that scan the log to
/// prove an event is absent would treat a malformed reply as proof of absence.
pub(crate) fn parse_groups_log_result(val: Value) -> Result<GroupsLogResult> {
    let Some(obj) = val.as_object() else {
        return Err(HermesError::Protocol(
            "invalid groups.log result: expected object".to_string(),
        ));
    };
    if obj.get("events").is_none_or(|v| !v.is_array()) {
        return Err(HermesError::Protocol(
            "invalid groups.log result: missing events array".to_string(),
        ));
    }
    serde_json::from_value(val)
        .map_err(|err| HermesError::Protocol(format!("invalid groups.log result: {err}")))
}

/// Parse a `groups.list` result matching the `{rooms, next_offset}` schema.
///
/// `rooms` is required and must be an array; malformed results return an error so callers retain
/// previously known rooms. `next_offset` is optional: explicit `null` is terminal, whereas an
/// absent `next_offset` on a saturated `limit`-sized page advances by `rooms.len()` so rooms
/// beyond page 1 are not silently hidden.
pub(crate) fn parse_groups_list_result(
    val: Value,
    limit: Option<u32>,
    offset: Option<u32>,
) -> Result<GroupsListResult> {
    let Some(obj) = val.as_object() else {
        return Err(HermesError::Protocol(
            "invalid groups.list result: expected object".to_string(),
        ));
    };
    let Some(rooms_val) = obj.get("rooms").filter(|v| v.is_array()) else {
        return Err(HermesError::Protocol(
            "invalid groups.list result: missing rooms array".to_string(),
        ));
    };
    let rooms: Vec<Room> = serde_json::from_value(rooms_val.clone())
        .map_err(|err| HermesError::Protocol(format!("invalid groups.list rooms: {err}")))?;

    let base_offset = offset.unwrap_or(0) as i64;
    let saturated_next = || {
        limit
            .filter(|&l| l > 0 && rooms.len() >= l as usize && !rooms.is_empty())
            .map(|_| base_offset + rooms.len() as i64)
    };
    let next_offset = match obj.get("next_offset") {
        Some(Value::Number(n)) => {
            let parsed = n.as_i64().ok_or_else(|| {
                HermesError::Protocol("invalid groups.list next_offset".to_string())
            })?;
            Some(parsed)
        }
        Some(Value::Null) => None,
        None => saturated_next(),
        Some(Value::String(s)) if s.trim().is_empty() => saturated_next(),
        Some(_) => {
            return Err(HermesError::Protocol(
                "invalid groups.list next_offset".to_string(),
            ));
        }
    };

    Ok(GroupsListResult { rooms, next_offset })
}
