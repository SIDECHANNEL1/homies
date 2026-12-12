//! Interactive approval, clarify, legacy `message.send`, and subagent RPC methods.

use serde_json::{json, Map, Value};

use crate::client::GatewayConnection;
use crate::error::{HermesError, Result};
use crate::protocol::{ServerPromptResponse, SubagentInfo};

impl GatewayConnection {
    pub async fn approval_respond(
        &self,
        session_id: &str,
        execution_generation: i64,
        prompt_id: &str,
        choice: &str,
    ) -> Result<Value> {
        let params = if self.is_session_authority() {
            json!({
                "session_id": session_id,
                "execution_generation": execution_generation,
                "prompt_id": prompt_id,
                "choice": choice,
            })
        } else {
            json!({
                "session_id": session_id,
                "choice": choice,
                "request_id": prompt_id,
            })
        };
        self.call_rpc("approval.respond", Some(params)).await
    }

    pub async fn clarify_respond(
        &self,
        session_id: &str,
        execution_generation: i64,
        prompt_id: &str,
        answer: &str,
    ) -> Result<Value> {
        if self.is_session_authority() {
            self.call_rpc(
                "clarify.respond",
                Some(json!({
                    "session_id": session_id,
                    "execution_generation": execution_generation,
                    "prompt_id": prompt_id,
                    "answer": answer,
                })),
            )
            .await
        } else {
            self.call_rpc(
                "clarify.lock",
                Some(json!({
                    "request_id": prompt_id,
                    "question_id": prompt_id,
                    "answer": answer,
                })),
            )
            .await
        }
    }

    pub async fn send_message(&self, session_id: Option<&str>, text: &str) -> Result<Value> {
        let mut params = Map::new();
        params.insert("text".to_string(), Value::String(text.to_string()));
        if let Some(sid) = session_id {
            params.insert("session_id".to_string(), Value::String(sid.to_string()));
        }
        self.call_rpc("message.send", Some(Value::Object(params)))
            .await
    }

    pub async fn respond_server_request(&self, request_id: &str, result: Value) -> Result<()> {
        if !self.is_connected() {
            return Err(HermesError::Disconnected);
        }
        let line = ServerPromptResponse::new(request_id, result).to_ndjson_line()?;
        self.send_raw_text(line).await
    }

    pub async fn subagent_list(&self) -> Result<Vec<SubagentInfo>> {
        let value = self.call_rpc("subagent.list", None).await?;
        let list_val = value.get("subagents").cloned().unwrap_or(value);
        serde_json::from_value(list_val)
            .map_err(|err| HermesError::Protocol(format!("invalid subagent.list result: {err}")))
    }

    pub async fn subagent_tail(&self, subagent_id: &str) -> Result<Value> {
        self.call_rpc("subagent.tail", Some(json!({ "subagent_id": subagent_id })))
            .await
    }

    pub async fn subagent_steer(&self, subagent_id: &str, message: &str) -> Result<Value> {
        self.call_rpc(
            "subagent.steer",
            Some(json!({ "subagent_id": subagent_id, "message": message })),
        )
        .await
    }

    pub async fn subagent_interrupt(&self, subagent_id: &str) -> Result<Value> {
        self.call_rpc(
            "subagent.interrupt",
            Some(json!({ "subagent_id": subagent_id })),
        )
        .await
    }
}
