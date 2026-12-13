//! Select gateway chats for replay and maintain streamed tool events.
use super::*;

impl HomiesEngine {
    /// Reconcile every open or unsubscribed direct chat on `gateway_id` after connect or replay gap.
    pub(crate) async fn reconcile_gateway_sessions(&self, gateway_id: &str) -> CoreResult<()> {
        let ws = self.clone_ws(gateway_id).await?;
        self.reconcile_gateway_sessions_with_ws(gateway_id, &ws)
            .await
    }

    /// Reconcile every open or unsubscribed direct chat on `gateway_id` using `ws`.
    pub(crate) async fn reconcile_gateway_sessions_with_ws(
        &self,
        gateway_id: &str,
        ws: &GatewayConnection,
    ) -> CoreResult<()> {
        let conv_ids: Vec<String> = {
            let mut st = self.state.write().await;
            let mut open: Vec<(String, Option<String>, bool, i64)> = st
                .open_intents
                .values()
                .filter(|i| {
                    is_active_send_intent(i)
                        && i.payload.gateway_id.as_deref().is_some_and(|gid| {
                            gid == gateway_id || same_backend(&st.gateways, gid, gateway_id)
                        })
                })
                .map(|i| {
                    (
                        st.resolve_direct_id(&i.conversation_id),
                        real_intent_adm(i),
                        i.payload.status == OutboundIntentStatus::Admitted,
                        i.updated_at,
                    )
                })
                .collect();
            open.sort_by_key(|(_, _, adm, ts)| (std::cmp::Reverse(*adm), *ts));
            for (cid, adm, _, _) in &open {
                if let (Some(adm_id), Some(chat)) = (adm, st.direct_chats.get_mut(cid)) {
                    if chat.active_admission_id.is_none() {
                        chat.active_admission_id = Some(adm_id.clone());
                    }
                }
            }
            let mut ids: Vec<String> = st
                .direct_chats
                .values()
                .filter(|c| {
                    same_backend(&st.gateways, &c.gateway_id, gateway_id)
                        && (c.needs_resubscribe || c.running || c.active_admission_id.is_some())
                })
                .map(|c| c.conversation_id.clone())
                .collect();
            for (cid, _, _, _) in open {
                if st.direct_chats.contains_key(&cid) && !ids.contains(&cid) {
                    ids.push(cid);
                }
            }
            ids
        };
        for conv_id in conv_ids {
            let _ = self.reconcile_chat_with_ws(&conv_id, ws).await;
        }
        Ok(())
    }
}

/// Insert or update an in-progress tool call on a streaming turn.
pub(crate) fn upsert_tool_call(
    tool_events: &mut Vec<ToolEventView>,
    call_id: &str,
    name: &str,
    arguments: Value,
) {
    if let Some(ex) = tool_events
        .iter_mut()
        .find(|t| !call_id.is_empty() && t.call_id == call_id)
    {
        ex.name = name.to_string();
        ex.arguments = arguments;
    } else {
        tool_events.push(ToolEventView {
            call_id: call_id.to_string(),
            name: name.to_string(),
            arguments,
            output: None,
            is_error: false,
            completed: false,
        });
    }
}

/// Insert or complete a tool result on a streaming turn.
pub(crate) fn upsert_tool_result(
    tool_events: &mut Vec<ToolEventView>,
    call_id: &str,
    name: &str,
    output: Value,
    is_error: bool,
) {
    if let Some(ex) = tool_events
        .iter_mut()
        .find(|t| !call_id.is_empty() && t.call_id == call_id)
    {
        ex.output = Some(output);
        ex.is_error = is_error;
        ex.completed = true;
    } else {
        tool_events.push(ToolEventView {
            call_id: call_id.to_string(),
            name: name.to_string(),
            arguments: json!({}),
            output: Some(output),
            is_error,
            completed: true,
        });
    }
}
