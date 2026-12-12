use super::*;

fn contact(record: &Value) -> String {
    let data = &record["data"];
    if record["ai"] == true
        || !record["requester_agent_id"].is_null()
        || data["sender_is_ai"] == true
    {
        return String::new();
    }
    let sender = first(data, &["sender.user_id", "sender.id", "user_id"]);
    let platform = first(record, &["message_platform"]);
    if sender.is_empty() || platform.is_empty() {
        return String::new();
    }
    let name = first(data, &["sender.display_name", "sender.nickname"]);
    let mut contact = format!(
        "messaging_id: {}\nuser_id: {}",
        clean(&platform),
        clean(&sender)
    );
    if !name.is_empty() {
        contact.push_str(&format!("\ndisplay_name: {}", clean(&name)));
    }
    clip(&contact, 1000)
}

pub(super) fn context(record: &Value, at: &str) -> Value {
    let data = &record["data"];
    let result = &record["execution_result"];
    let generated = record["ai"] == true
        || data["sender_is_ai"] == true
        || ["requester_agent_id", "parent_id", "goal_id"]
            .iter()
            .any(|key| !record[*key].is_null());
    let mut speaker = if generated {
        record["requester_agent_id"]
            .as_i64()
            .map(|id| format!("Agent {id}"))
            .unwrap_or_else(|| "Work preparation".to_owned())
    } else {
        first(
            data,
            &[
                "sender.display_name",
                "sender.nickname",
                "sender_display_name",
                "sender.user_id",
                "sender.id",
                "sender_external_id",
            ],
        )
    };
    if speaker.is_empty() {
        speaker = "Participant".to_owned();
    }
    let original = first(data, &["_original_demand"]);
    let prompt = if generated || original.is_empty() {
        first(record, &["objective", "label"])
    } else {
        original
    };
    let mut messages = vec![json!({"speaker_name":speaker,
        "speaker_kind":if generated {"AI"} else {"human"},"occurred_at":at,
        "text":clip(&clean(&prompt),8000),"evidence":[]})];
    let outcome = clean(result["result"].as_str().unwrap_or_default());
    if !outcome.is_empty() {
        messages.push(
            json!({"speaker_name":format!("Agent {}",record["agent_id"]),
            "speaker_kind":"AI","occurred_at":null,"text":clip(&outcome,8000),"evidence":[]}),
        );
    }
    let evidence: Vec<_> = result["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(index, message)| {
            let mut name = message["tool_name"].as_str()?;
            while let Some(stripped) = ["mcp__galaris__", "mcp_galaris_", "galaris_"]
                .iter()
                .find_map(|prefix| name.strip_prefix(*prefix))
            {
                name = stripped;
            }
            if message["type"] != "tool"
                || matches!(
                    name,
                    "" | "thinking"
                        | "reply"
                        | "messenger_reply"
                        | "final_result"
                        | "load_capability"
                        | "approval"
                        | "budget_guard"
                )
            {
                return None;
            }
            Some(json!({"event_index":index,"name":name,
                "success":message["success"].as_bool().unwrap_or(true),
                "result":clip(&clean(message["content"].as_str().unwrap_or_default()),1200)}))
        })
        .take(20)
        .collect();
    let text = |key: &str| clean(record[key].as_str().unwrap_or_default());
    let locator = |key: &str, domain: &str| {
        record[key]
            .as_str()
            .map(|id| format!("galaris://{domain}/{id}"))
    };
    json!({"source_kind":"work","history":[],"current":messages,
        "work_trace":{"status":record["status"],"label":text("label"),"objective":text("objective"),
            "outcome":outcome,"feedback":text("feedback"),"recorded_error":text("last_error"),
            "work_uri":locator("id","work"),"parent_work_uri":locator("parent_id","work"),
            "goal_uri":locator("goal_id","goal"),"instruction_is_generated":generated,
            "tool_evidence":evidence,"contact":contact(record),
            "following_objective":clip(&text("following_objective"),4000)}})
}
