//! Transcript pages, session inventory, live steps, and the waiting queue (clarify and approval).

use serde_json::{json, Map, Value};

use crate::auth::GatewayHttpClient;
use crate::conduit_types::{ConduitCapabilities, WaitingResponse};
use crate::error::{HermesError, Result};

use super::{profile_query, query_refs, BASE};

/// Maximum batch size accepted by `POST /api/plugins/conduit_push/sessions/latest-preview`.
pub const LATEST_PREVIEW_MAX_BATCH: usize = 200;

fn is_auth_rejection(err: &HermesError) -> bool {
    matches!(
        err,
        HermesError::AuthFailed { .. }
            | HermesError::HttpStatus {
                status: 401 | 403,
                ..
            }
    )
}

impl GatewayHttpClient {
    pub async fn get_capabilities(&self) -> Result<ConduitCapabilities> {
        self.get_json(&format!("{BASE}/capabilities"), &[]).await
    }

    /// Read one transcript page for the default profile.
    pub async fn post_history_page(
        &self,
        session_id: &str,
        limit: u32,
        offset: u32,
        order: Option<&str>,
    ) -> Result<Value> {
        self.post_history_page_for_profile(session_id, limit, offset, order, None)
            .await
    }

    /// Read one transcript page scoped to an optional named `profile` (`?profile=...` on both
    /// `POST .../sessions/history-page` and fallback `GET /api/sessions/{id}/messages`).
    pub async fn post_history_page_for_profile(
        &self,
        session_id: &str,
        limit: u32,
        offset: u32,
        order: Option<&str>,
        profile: Option<&str>,
    ) -> Result<Value> {
        let mut body = json!({
            "session_id": session_id,
            "limit": limit,
            "offset": offset,
        });
        if let Some(order) = order {
            body["order"] = Value::String(order.to_string());
        }
        let clean_profile = profile.map(str::trim).filter(|s| !s.is_empty());
        let p_query = profile_query("profile", clean_profile);
        let p_refs = query_refs(&p_query);
        match self
            .post_json::<Value, _>(&format!("{BASE}/sessions/history-page"), &p_refs, &body)
            .await
        {
            Ok(val) => Ok(val),
            Err(err) if is_auth_rejection(&err) => Err(err),
            Err(_) => {
                let lim_str = limit.to_string();
                let off_str = offset.to_string();
                let mut query = vec![("limit", lim_str.as_str()), ("offset", off_str.as_str())];
                if let Some(order) = order {
                    query.push(("order", order));
                }
                if let Some(prof) = clean_profile {
                    query.push(("profile", prof));
                }
                self.get_json(&format!("/api/sessions/{session_id}/messages"), &query)
                    .await
            }
        }
    }

    /// Read latest previews for `session_ids` on the default profile (`<= 200` per batch).
    pub async fn post_latest_preview(&self, session_ids: &[String]) -> Result<Value> {
        self.post_latest_preview_for_profile(session_ids, None)
            .await
    }

    /// Read latest previews for `session_ids` scoped to `profile`, chunking into `<= 200` batches.
    pub async fn post_latest_preview_for_profile(
        &self,
        session_ids: &[String],
        profile: Option<&str>,
    ) -> Result<Value> {
        if session_ids.is_empty() {
            return Ok(json!({ "ok": true, "sessions": {} }));
        }
        let p_query = profile_query("profile", profile);
        let p_refs = query_refs(&p_query);
        let path = format!("{BASE}/sessions/latest-preview");
        if session_ids.len() <= LATEST_PREVIEW_MAX_BATCH {
            let body = json!({ "ids": session_ids });
            return self.post_json(&path, &p_refs, &body).await;
        }

        let mut merged = Map::new();
        let mut any_ok = false;
        let mut first_err: Option<HermesError> = None;
        for chunk in session_ids.chunks(LATEST_PREVIEW_MAX_BATCH) {
            let body = json!({ "ids": chunk });
            match self.post_json::<Value, _>(&path, &p_refs, &body).await {
                Ok(val) => {
                    any_ok = true;
                    let src = val
                        .get("sessions")
                        .and_then(Value::as_object)
                        .or_else(|| val.get("previews").and_then(Value::as_object))
                        .or_else(|| val.as_object());
                    if let Some(obj) = src {
                        for (k, v) in obj {
                            if !matches!(k.as_str(), "ok" | "sessions" | "previews") {
                                merged.insert(k.clone(), v.clone());
                            }
                        }
                    }
                }
                Err(err) => {
                    let is_auth = is_auth_rejection(&err);
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                    if is_auth {
                        break;
                    }
                }
            }
        }
        if any_ok {
            Ok(json!({ "ok": true, "sessions": Value::Object(merged) }))
        } else {
            Err(first_err.unwrap_or_else(|| {
                HermesError::Protocol("latest-preview batch returned no result".to_string())
            }))
        }
    }

    /// Read one page of stored dashboard sessions (`GET /api/sessions?profile=...&limit=...&offset=...&order=...`).
    pub async fn get_dashboard_sessions_page(
        &self,
        profile: Option<&str>,
        limit: u32,
        offset: u32,
        order: &str,
        exclude_sources: Option<&str>,
    ) -> Result<Value> {
        let lim_str = limit.to_string();
        let off_str = offset.to_string();
        let mut query = Vec::with_capacity(5);
        if let Some(prof) = profile.map(str::trim).filter(|s| !s.is_empty()) {
            query.push(("profile", prof));
        }
        query.push(("limit", lim_str.as_str()));
        query.push(("offset", off_str.as_str()));
        let clean_order = order.trim();
        if !clean_order.is_empty() {
            query.push(("order", clean_order));
        }
        if let Some(ex) = exclude_sources.map(str::trim).filter(|s| !s.is_empty()) {
            query.push(("exclude_sources", ex));
        }
        self.get_json("/api/sessions", &query).await
    }

    pub async fn get_live_steps(&self, profile: Option<&str>) -> Result<Value> {
        let query = profile_query("profile", profile);
        let refs = query_refs(&query);
        self.get_json(&format!("{BASE}/live-steps"), &refs).await
    }

    pub async fn get_waiting(&self, profile: Option<&str>) -> Result<WaitingResponse> {
        let query = profile_query("profile", profile);
        let refs = query_refs(&query);
        self.get_json(&format!("{BASE}/waiting"), &refs).await
    }

    pub async fn answer_waiting_clarify(
        &self,
        request_id: &str,
        question_id: &str,
        answer: &str,
    ) -> Result<Value> {
        let body = json!({
            "request_id": request_id,
            "question_id": question_id,
            "answer": answer,
        });
        self.post_json(&format!("{BASE}/waiting/answer"), &[], &body)
            .await
    }

    pub async fn answer_waiting_approval(
        &self,
        session_id: &str,
        choice: &str,
        command_sha: Option<&str>,
    ) -> Result<Value> {
        let mut body = json!({
            "session_id": session_id,
            "choice": choice,
        });
        if let Some(sha) = command_sha {
            body["command_sha"] = Value::String(sha.to_string());
        }
        self.post_json(&format!("{BASE}/waiting/approval"), &[], &body)
            .await
    }

    /// Answer whatever Hermes waits on in a chat through the calls route: an
    /// approval (`choice`), a clarify (`answer`), or a room wait. Unlike
    /// `/waiting/approval` this is not limited to approvals whose notification
    /// showed the command, so a desktop chat client can answer its own chat.
    pub async fn answer_call_waiting(
        &self,
        session_id: &str,
        choice: Option<&str>,
        answer: Option<&str>,
        reason: Option<&str>,
    ) -> Result<Value> {
        let mut body = json!({ "session_id": session_id });
        if let Some(choice) = choice {
            body["choice"] = Value::String(choice.to_string());
        }
        if let Some(answer) = answer {
            body["answer"] = Value::String(answer.to_string());
        }
        if let Some(reason) = reason {
            body["reason"] = Value::String(reason.to_string());
        }
        self.post_json(&format!("{BASE}/calls/waiting/answer"), &[], &body)
            .await
    }
}
