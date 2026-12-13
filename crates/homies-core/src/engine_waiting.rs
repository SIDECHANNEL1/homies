//! Waiting-card response router: WS-first direct waits (`srq-<n>`) with Conduit HTTP fallback.

use serde_json::{json, Value};

use crate::direct_waiting::{
    matches_cancelled_request, server_request_matches_id, WAITING_TRANSPORT_HTTP,
    WAITING_TRANSPORT_KEY, WAITING_TRANSPORT_WS,
};
use crate::dto_views::{WaitingItemKind, WaitingItemView};
use crate::engine::HomiesEngine;
use crate::error::{CoreError, CoreResult};
use crate::waiting_answers::{answer_error, answer_message, answer_status};

impl HomiesEngine {
    /// Answer a pending waiting card idempotently, preferring direct WS RPCs over HTTP fallback.
    pub(crate) async fn respond_waiting(
        &self,
        item_id: &str,
        choice: &str,
        answer_text: Option<&str>,
    ) -> CoreResult<()> {
        if self
            .waiting_answers
            .lock()
            .expect("waiting answers lock")
            .was_done(item_id)
        {
            let removed = self.remove_waiting_item(item_id, None).await;
            if removed {
                self.emit_state().await;
            }
            return Ok(());
        }
        let item = {
            let st = self.state.read().await;
            st.waiting_items
                .iter()
                .find(|w| w.id == item_id)
                .cloned()
                .ok_or_else(|| CoreError::NotFound(format!("waiting item '{item_id}' not found")))?
        };

        {
            let mut answers = self.waiting_answers.lock().expect("waiting answers lock");
            if !answers.begin(item_id) {
                return Ok(());
            }
        }

        let outcome = self
            .dispatch_waiting_answer(&item, choice, answer_text)
            .await;
        self.waiting_answers
            .lock()
            .expect("waiting answers lock")
            .finish(item_id, outcome.is_ok());
        outcome?;

        self.remove_waiting_item(item_id, Some(&item)).await;
        self.emit_state().await;
        let _ = self.sync_one_gateway(&item.gateway_id).await;
        Ok(())
    }

    async fn dispatch_waiting_answer(
        &self,
        item: &WaitingItemView,
        choice: &str,
        answer_text: Option<&str>,
    ) -> CoreResult<()> {
        match item.kind {
            WaitingItemKind::RoomApproval => self.answer_room_approval(item, choice).await,
            WaitingItemKind::RoomRetry => self.answer_room_retry_or_discard(item, true).await,
            WaitingItemKind::RoomDiscard => self.answer_room_retry_or_discard(item, false).await,
            WaitingItemKind::RoomInvite => {
                let link = item.metadata["link"].as_str().unwrap_or_default();
                let rid = item.room_id.as_deref().unwrap_or_default();
                if choice == "decline" {
                    self.decline_group_invite(&item.gateway_id, link, rid).await
                } else {
                    self.accept_group_invite(&item.gateway_id, link, rid, &[])
                        .await
                }
            }
            WaitingItemKind::Approval => {
                self.answer_direct_approval(item, choice, answer_text).await
            }
            WaitingItemKind::Clarify => self.answer_direct_clarify(item, choice, answer_text).await,
            WaitingItemKind::Sudo | WaitingItemKind::Secret => {
                let ws = self.clone_ws(&item.gateway_id).await?;
                let ans = answer_text.unwrap_or(choice);
                let srq = meta_str(&item.metadata, &["server_request_id"])
                    .unwrap_or_else(|| item.id.clone());
                ws.respond_server_request(&srq, json!({ "value": ans }))
                    .await
                    .map_err(CoreError::Hermes)
            }
        }
    }

    async fn answer_room_approval(&self, item: &WaitingItemView, choice: &str) -> CoreResult<()> {
        let source = item
            .metadata
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if source == "room_copy_approval" {
            let http = self.clone_http(&item.gateway_id).await?;
            let run_id = item.metadata["run_id"].as_str().unwrap_or_default();
            let req_id = item.metadata["request_id"].as_str().unwrap_or_default();
            let _ = http.answer_room_approval(run_id, req_id, choice).await?;
            return Ok(());
        }
        let rid = item.room_id.as_deref().unwrap_or_default();
        let profile = self.hosted_room_profile(&item.gateway_id, rid).await?;
        let ws = self.clone_ws(&item.gateway_id).await?;
        let mid = item.metadata["member_id"]
            .as_str()
            .unwrap_or(&item.agent_label);
        let tid = item.metadata["task_id"].as_str().unwrap_or_default();
        let gen = item.metadata["execution_generation"].as_i64().unwrap_or(0);
        let req_id = item.metadata["request_id"].as_str().unwrap_or_default();
        let _ = ws
            .groups_approve(rid, mid, tid, gen, choice, req_id, profile.as_deref())
            .await?;
        Ok(())
    }

    async fn answer_room_retry_or_discard(
        &self,
        item: &WaitingItemView,
        retry: bool,
    ) -> CoreResult<()> {
        let rid = item.room_id.as_deref().unwrap_or_default();
        let profile = self.hosted_room_profile(&item.gateway_id, rid).await?;
        let ws = self.clone_ws(&item.gateway_id).await?;
        let mid = item.metadata["member_id"]
            .as_str()
            .unwrap_or(&item.agent_label);
        let tid = item.metadata["task_id"].as_str().unwrap_or_default();
        let gen = item.metadata["execution_generation"].as_i64().unwrap_or(0);
        if retry {
            let _ = ws
                .groups_retry(rid, mid, tid, gen, profile.as_deref())
                .await?;
        } else {
            let _ = ws
                .groups_discard(rid, mid, tid, gen, profile.as_deref())
                .await?;
        }
        Ok(())
    }

    async fn answer_direct_approval(
        &self,
        item: &WaitingItemView,
        choice: &str,
        answer_text: Option<&str>,
    ) -> CoreResult<()> {
        let sid = item.session_id.as_deref().unwrap_or_default();
        let prompt_id = meta_str(&item.metadata, &["prompt_id", "request_id"]);
        let srq_id = meta_str(&item.metadata, &["server_request_id"]);
        let exec_gen = item
            .metadata
            .get("execution_generation")
            .and_then(Value::as_i64)
            .unwrap_or(0);

        if let Ok(ws) = self.clone_ws(&item.gateway_id).await {
            if let Some(pid) = prompt_id.as_deref().filter(|_| !sid.is_empty()) {
                match ws.approval_respond(sid, exec_gen, pid, choice).await {
                    Ok(reply)
                        if ws.is_session_authority() || reply["resolved"].as_u64() == Some(1) =>
                    {
                        return Ok(())
                    }
                    Ok(_) => {
                        return Err(CoreError::InvalidCommand(
                            "Gateway did not confirm this approval decision".into(),
                        ))
                    }
                    // Only an unsupported method proves the decision was not applied.
                    Err(homies_hermes::HermesError::RpcError { code: -32601, .. }) => {}
                    Err(err) => return Err(err.into()),
                }
            }
            if let Some(srq) = srq_id.as_deref() {
                ws.respond_server_request(srq, json!({ "choice": choice }))
                    .await?;
                return Ok(());
            }
        } else if !is_http_polled(item) {
            return Err(CoreError::NotFound(format!(
                "gateway '{}' is not connected",
                item.gateway_id
            )));
        }

        if !is_http_polled(item) {
            return Err(CoreError::InvalidCommand(
                "This approval could not be answered over WebSocket.".to_string(),
            ));
        }

        let http = self.clone_http(&item.gateway_id).await?;
        if sid.is_empty() {
            return Err(CoreError::InvalidCommand(
                "This approval has no chat id yet; refresh to pick it up.".to_string(),
            ));
        }
        let by_chat = http
            .answer_call_waiting(sid, Some(choice), None, answer_text)
            .await?;
        match answer_status(&by_chat) {
            "answered" => Ok(()),
            "too_late" => Err(answer_error("too_late", None)),
            "not_waiting" => {
                let sha = item.metadata.get("command_sha").and_then(Value::as_str);
                let Some(sha) = sha else {
                    return Err(CoreError::InvalidCommand(
                        "This approval can't be answered from Homies while alert calls are off in the Conduit plugin. Approve it in Hermes, or turn alert calls on."
                            .to_string(),
                    ));
                };
                let pushed = http.answer_waiting_approval(sid, choice, Some(sha)).await?;
                match answer_status(&pushed) {
                    "answered" => Ok(()),
                    status => Err(answer_error(status, answer_message(&pushed))),
                }
            }
            status => Err(answer_error(status, answer_message(&by_chat))),
        }
    }

    async fn answer_direct_clarify(
        &self,
        item: &WaitingItemView,
        choice: &str,
        answer_text: Option<&str>,
    ) -> CoreResult<()> {
        let ans = answer_text.unwrap_or(choice);
        let sid = item.session_id.as_deref().unwrap_or_default();
        let req_id = meta_str(&item.metadata, &["request_id", "prompt_id"]);
        let qid = meta_str(&item.metadata, &["question_id"]).unwrap_or_else(|| "q1".to_string());
        let srq_id = meta_str(&item.metadata, &["server_request_id"]);
        let exec_gen = item
            .metadata
            .get("execution_generation")
            .and_then(Value::as_i64)
            .unwrap_or(0);

        if let Ok(ws) = self.clone_ws(&item.gateway_id).await {
            if let Some(pid) = req_id.as_deref().filter(|_| !sid.is_empty()) {
                match ws.clarify_respond(sid, exec_gen, pid, ans).await {
                    Ok(_) => return Ok(()),
                    Err(err) if !is_http_polled(item) => {
                        if let Some(srq) = srq_id.as_deref() {
                            ws.respond_server_request(srq, json!({ "answer": ans }))
                                .await?;
                            return Ok(());
                        }
                        return Err(CoreError::Hermes(err));
                    }
                    Err(_) => {}
                }
            }
            if let Some(srq) = srq_id.as_deref() {
                ws.respond_server_request(srq, json!({ "answer": ans }))
                    .await?;
                return Ok(());
            }
        } else if !is_http_polled(item) {
            return Err(CoreError::NotFound(format!(
                "gateway '{}' is not connected",
                item.gateway_id
            )));
        }

        if !is_http_polled(item) {
            return Err(CoreError::InvalidCommand(
                "This question could not be answered over WebSocket.".to_string(),
            ));
        }

        let http = self.clone_http(&item.gateway_id).await?;
        let value = match req_id.as_deref() {
            Some(rid) => http.answer_waiting_clarify(rid, &qid, ans).await?,
            None => {
                if sid.is_empty() {
                    return Err(CoreError::InvalidCommand(
                        "This question has no chat id yet; refresh to pick it up.".to_string(),
                    ));
                }
                http.answer_call_waiting(sid, None, Some(ans), None).await?
            }
        };
        match answer_status(&value) {
            "answered" => Ok(()),
            status => Err(answer_error(status, answer_message(&value))),
        }
    }

    async fn remove_waiting_item(&self, item_id: &str, item: Option<&WaitingItemView>) -> bool {
        let mut st = self.state.write().await;
        let before = st.waiting_items.len();
        st.waiting_items.retain(|w| w.id != item_id);
        if let Some(view) = item {
            let srq = meta_str(
                &view.metadata,
                &["server_request_id", "prompt_id", "request_id"],
            );
            if let Some(gw) = st.gateways.get_mut(&view.gateway_id) {
                gw.live_server_requests.retain(|r| {
                    r.id != item_id
                        && srq
                            .as_deref()
                            .is_none_or(|id| !server_request_matches_id(r, id))
                });
            }
            if let Some(id) = srq.as_deref() {
                st.waiting_items
                    .retain(|w| !matches_cancelled_request(w, &view.gateway_id, id));
            }
        }
        st.waiting_items.len() != before
    }
}

fn is_http_polled(item: &WaitingItemView) -> bool {
    match item
        .metadata
        .get(WAITING_TRANSPORT_KEY)
        .and_then(Value::as_str)
    {
        Some(WAITING_TRANSPORT_HTTP) => true,
        Some(WAITING_TRANSPORT_WS) => false,
        _ => item.id.starts_with("direct:"),
    }
}

fn meta_str(metadata: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        metadata
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    })
}

#[cfg(test)]
#[path = "engine_waiting_test.rs"]
mod tests;
