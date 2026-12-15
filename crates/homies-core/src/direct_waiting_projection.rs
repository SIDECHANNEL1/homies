//! Project direct prompts and their saved answers into a single waiting card.

use homies_hermes::ServerPromptRequest;
use serde_json::{Map, Value};

use super::{dec_of, is_inactive, keep_text, lookup, obj_only, set_str, trim_id};
use crate::dto_views::{WaitingItemKind, WaitingItemView};

pub(super) fn finalize_item(
    head: (String, WaitingItemKind, &str, &str, Option<String>),
    mut map: Map<String, Value>,
    body: (&str, &[Option<&str>; 3], &[String], bool),
) -> (WaitingItemView, bool) {
    let (id, kind, gateway_id, gateway_label, sid) = head;
    let (fb_title, texts, ws_options, inactive) = body;
    let command = lookup(&map, &["command"], false);
    let explicit_title = lookup(&map, &["title"], false);
    let orig_qid = lookup(&map, &["question_id", "qid"], true);
    map.remove("question_id");
    map.remove("qid");

    let (active, title, detail, options) = if kind == WaitingItemKind::Clarify {
        if let Some((detail, options, label)) = (!inactive)
            .then(|| project_clarify(&mut map, orig_qid, texts, ws_options))
            .flatten()
        {
            let title = explicit_title
                .or(label)
                .unwrap_or_else(|| fb_title.to_string());
            (true, title, detail, options)
        } else {
            (
                false,
                explicit_title.unwrap_or_else(|| fb_title.to_string()),
                String::new(),
                Vec::new(),
            )
        }
    } else {
        let title = explicit_title.unwrap_or_else(|| fb_title.to_string());
        let detail = texts
            .iter()
            .copied()
            .find_map(keep_text)
            .or_else(|| lookup(&map, &["summary", "description", "question"], false))
            .or_else(|| command.clone())
            .unwrap_or_default();
        let mut options = if !ws_options.is_empty() {
            ws_options.to_vec()
        } else {
            map.get("options")
                .and_then(Value::as_array)
                .map(|a| extract_option_labels(a))
                .unwrap_or_default()
        };
        if options.is_empty() && kind == WaitingItemKind::Approval {
            options = vec!["once".to_string(), "deny".to_string()];
        }
        (!inactive, title, detail, options)
    };
    (
        WaitingItemView {
            id,
            kind,
            gateway_id: gateway_id.to_string(),
            gateway_label: gateway_label.to_string(),
            conversation_id: sid.as_deref().map(|s| format!("dm:{gateway_id}:{s}")),
            room_id: None,
            session_id: sid,
            agent_label: gateway_label.to_string(),
            title,
            detail,
            command,
            options,
            metadata: Value::Object(map),
        },
        active,
    )
}

fn project_clarify(
    map: &mut Map<String, Value>,
    orig_qid: Option<String>,
    texts: &[Option<&str>; 3],
    ws_options: &[String],
) -> Option<(String, Vec<String>, Option<String>)> {
    let rem_ids = parse_remaining(map).ok()?;
    let dec = dec_of(map);
    let q_raw = [dec, Some(&*map)].into_iter().flatten().find_map(|m| {
        m.get("questions")
            .filter(|v| !v.is_null() && !v.is_number())
    });
    let q_list = match q_raw {
        Some(Value::Array(arr)) => Some(arr.as_slice()),
        None => None,
        Some(_) => return None,
    };
    let answers = collect_answers(map, q_list, rem_ids.as_deref());
    let skipped: Vec<String> = [Some(&*map), dec]
        .into_iter()
        .flatten()
        .filter_map(|m| m.get("skipped").and_then(Value::as_array))
        .flatten()
        .filter_map(|v| v.as_str().and_then(trim_id))
        .collect();
    let is_taken = |id: &str| {
        skipped.iter().any(|s| s == id)
            || answers.contains_key(id)
            || rem_ids
                .as_ref()
                .is_some_and(|ids| !ids.iter().any(|r| r == id))
    };

    let (qid, label, detail, options, raw_choices, active_q) = if let Some(list) = q_list {
        let found = list.iter().filter_map(Value::as_object).find_map(|q| {
            let detail = obj_only(q, &["question", "prompt", "text"], false)?;
            let done = is_inactive(q)
                || ["answered", "skipped", "locked"]
                    .iter()
                    .any(|k| q.get(*k).and_then(Value::as_bool) == Some(true))
                || q.get("answer").is_some_and(|v| !v.is_null())
                || q.get("locked_answer").is_some_and(|v| !v.is_null());
            let qid = obj_only(q, &["question_id", "qid"], true);
            if done || qid.as_deref().map_or(rem_ids.is_some(), is_taken) {
                return None;
            }
            let choices = q
                .get("choices")
                .or_else(|| q.get("options"))
                .and_then(Value::as_array)
                .cloned();
            let opts = choices
                .as_deref()
                .map(extract_option_labels)
                .unwrap_or_default();
            let lbl = obj_only(q, &["label", "header", "title"], false);
            Some((
                qid,
                lbl,
                detail,
                opts,
                choices,
                Some(Value::Object(q.clone())),
            ))
        });
        found?
    } else {
        if [Some(&*map), dec].into_iter().flatten().any(|m| {
            m.get("answered").and_then(Value::as_bool) == Some(true)
                || m.get("answer")
                    .is_some_and(|v| !v.is_null() && v.as_str() != Some(""))
        }) {
            return None;
        }
        if orig_qid.as_deref().is_some_and(is_taken) {
            return None;
        }
        let detail = keep_text(texts[0])
            .or_else(|| {
                dec.and_then(|d| {
                    obj_only(d, &["question", "prompt", "summary", "description"], false)
                })
            })
            .or_else(|| texts[1..].iter().copied().find_map(keep_text))
            .or_else(|| {
                obj_only(
                    map,
                    &["summary", "description", "question", "prompt"],
                    false,
                )
            })?;
        let choices = [dec, Some(&*map)]
            .into_iter()
            .flatten()
            .find_map(|m| m.get("choices").and_then(Value::as_array))
            .cloned();
        let opts = choices
            .as_deref()
            .map(extract_option_labels)
            .filter(|v| !v.is_empty())
            .or_else(|| {
                [dec, Some(&*map)]
                    .into_iter()
                    .flatten()
                    .find_map(|m| m.get("options").and_then(Value::as_array))
                    .map(|a| extract_option_labels(a))
                    .filter(|v| !v.is_empty())
            })
            .unwrap_or_else(|| ws_options.to_vec());
        (
            orig_qid,
            lookup(map, &["label"], false),
            detail,
            opts,
            choices,
            None,
        )
    };

    set_str(map, "question_id", qid.as_deref());
    set_str(map, "qid", qid.as_deref());
    set_str(map, "question_label", label.as_deref());
    if label.is_some() || active_q.is_some() {
        set_str(map, "label", label.as_deref());
    }
    if let Some(ch) = raw_choices {
        map.insert("choices".to_string(), Value::Array(ch));
    } else if active_q.is_some() {
        map.remove("choices");
    }
    if let Some(aq) = active_q {
        map.insert("active_question".to_string(), aq);
    }
    if !answers.is_empty() {
        let ans = Value::Object(answers);
        map.insert("answers".to_string(), ans.clone());
        map.insert("pending_answers".to_string(), ans.clone());
        if let Some(Value::Object(d)) = map.get_mut("decision") {
            d.insert("answers".to_string(), ans);
        }
    } else if map.get("answers").is_some_and(Value::is_null) {
        map.remove("answers");
    }
    Some((detail, options, label))
}

pub(super) fn merge_http_peer(
    req: &ServerPromptRequest,
    h_map: &Map<String, Value>,
) -> ServerPromptRequest {
    let mut merged = req.clone();
    let mut m = merged.metadata.as_object().cloned().unwrap_or_default();
    if lookup(&m, &["profile", "profile_id"], true).is_none() {
        set_str(
            &mut m,
            "profile",
            lookup(h_map, &["profile", "profile_id"], true).as_deref(),
        );
    }
    let h_rem = parse_remaining(h_map).ok().flatten();
    let h_ans = collect_answers(h_map, None, h_rem.as_deref());
    if !h_ans.is_empty() {
        let mut combined = collect_answers(&m, None, None);
        for (k, v) in h_ans {
            if !v.is_null() || !combined.contains_key(&k) {
                combined.insert(k, v);
            }
        }
        m.insert("answers".to_string(), Value::Object(combined));
    }
    if let Some(rem) = dec_of(h_map)
        .and_then(|d| d.get("remaining"))
        .or_else(|| h_map.get("remaining"))
    {
        m.insert("remaining".to_string(), rem.clone());
        if let Some(Value::Object(d)) = m.get_mut("decision") {
            d.insert("remaining".to_string(), rem.clone());
        }
    }
    merged.metadata = Value::Object(m);
    merged
}

fn parse_remaining(map: &Map<String, Value>) -> Result<Option<Vec<String>>, ()> {
    match dec_of(map)
        .and_then(|d| d.get("remaining"))
        .or_else(|| map.get("remaining"))
    {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n))
            if n.as_i64() == Some(0) || n.as_u64() == Some(0) || n.as_f64() == Some(0.0) =>
        {
            Err(())
        }
        Some(Value::Array(arr)) if arr.is_empty() => Err(()),
        Some(Value::Array(arr)) => {
            let ids: Vec<String> = arr
                .iter()
                .filter_map(|v| match v {
                    Value::String(s) => trim_id(s),
                    Value::Object(o) => obj_only(o, &["question_id", "qid"], true),
                    _ => None,
                })
                .collect();
            Ok((!ids.is_empty()).then_some(ids))
        }
        Some(_) => Ok(None),
    }
}

fn collect_answers(
    map: &Map<String, Value>,
    questions: Option<&[Value]>,
    rem_ids: Option<&[String]>,
) -> Map<String, Value> {
    let mut raw = Map::new();
    for obj in [Some(map), dec_of(map)].into_iter().flatten() {
        for key in ["pending_answers", "locked_answers", "answers"] {
            if let Some(ans_obj) = obj.get(key).and_then(Value::as_object) {
                for (k, v) in ans_obj {
                    if let Some(qid) = trim_id(k) {
                        raw.insert(qid, v.clone());
                    }
                }
            }
        }
    }
    for q in questions.into_iter().flatten().filter_map(Value::as_object) {
        if let Some(qid) = obj_only(q, &["question_id", "qid"], true) {
            if let Some(ans) = q
                .get("locked_answer")
                .or_else(|| q.get("answer"))
                .filter(|v| !v.is_null())
            {
                raw.entry(qid).or_insert_with(|| ans.clone());
            }
        }
    }
    raw.into_iter()
        .filter(|(id, v)| !v.is_null() || rem_ids.is_some_and(|ids| !ids.iter().any(|r| r == id)))
        .collect()
}

fn extract_option_labels(list: &[Value]) -> Vec<String> {
    list.iter()
        .filter_map(|v| match v {
            Value::String(s) => keep_text(Some(s)),
            Value::Object(o) => obj_only(o, &["label", "title", "text", "value", "id"], false),
            _ => None,
        })
        .collect()
}
