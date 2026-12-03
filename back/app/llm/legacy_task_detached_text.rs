//! Bind the old SDK's detached Task checkpoint to its durable wire.

use serde_json::{Value, json};

fn one_part<'a>(message: &'a Value, kind: &str) -> Option<&'a Value> {
    let [part] = message["parts"].as_array()?.as_slice() else {
        return None;
    };
    (part["part_kind"] == kind).then_some(part)
}

fn empty_or_null(value: &Value) -> bool {
    value.is_null() || value.as_array().is_some_and(Vec::is_empty)
}

fn bounded(value: &Value, size: usize) -> Option<&str> {
    value
        .as_str()
        .filter(|text| !text.trim().is_empty() && text.len() <= size)
}

fn exact_headers(evidence: &Value) -> bool {
    let Some(headers) = evidence["wire"][0]["headers"].as_object() else {
        return false;
    };
    let mut matched = headers
        .iter()
        .filter(|(key, _)| key.eq_ignore_ascii_case("x-galaris-llm-call-id"));
    matched
        .next()
        .is_some_and(|(_, value)| value == &evidence["call_id"])
        && matched.next().is_none()
}

fn zero_usage(value: &Value) -> bool {
    value.is_null()
        || value.as_object().is_some_and(|fields| {
            fields.iter().all(|(key, item)| match key.as_str() {
                "details" => item.as_object().is_some_and(|details| details.is_empty()),
                "cost" => item.is_null(),
                _ => item.as_f64() == Some(0.0),
            })
        })
}

fn prior_pair<'a>(evidence: &'a Value, prefix: &[Value]) -> Option<[&'a str; 2]> {
    let task_history = &evidence["task_text_history"];
    let [old_user, old_assistant] = prefix else {
        return None;
    };
    let [task_user, task_assistant] = task_history["messages"].as_array()?.as_slice() else {
        return None;
    };
    let [user, assistant] = task_history["rendered"].as_array()?.as_slice() else {
        return None;
    };
    let rendered = [bounded(user, 50_000)?, bounded(assistant, 50_000)?];
    let sender_agent = evidence["task_agent"].as_i64()?;
    for (index, (task, sdk)) in [(task_user, old_user), (task_assistant, old_assistant)]
        .into_iter()
        .enumerate()
    {
        let is_assistant = index == 1;
        let same_sender = if is_assistant {
            task["sender_agent_id"].as_i64() == Some(sender_agent)
        } else {
            task["sender_agent_id"].is_null()
        };
        let original_text = bounded(&task["text"], 48_000)?.trim();
        let same_text = rendered[index] == original_text
            || rendered[index]
                .strip_suffix(original_text)
                .is_some_and(|heading| {
                    heading.starts_with('[')
                        && heading.ends_with("] ")
                        && !heading.contains(['\n', '\r'])
                });
        if task["sender_is_ai"] != is_assistant
            || task["timestamp"] != 0
            || !same_sender
            || !same_text
            || [
                "platform",
                "service_code",
                "room_external_id",
                "external_message_id",
                "sender_external_id",
                "recipient_external_id",
            ]
            .iter()
            .any(|key| task[*key] != "")
            || [
                "service_id",
                "room_id",
                "messenger_message_id",
                "sender_id",
                "sender_contact_id",
                "sender_contact_label",
                "recipient_id",
                "reply_to_external_id",
            ]
            .iter()
            .any(|key| !task[*key].is_null())
            || ["resource_uris", "file_ids", "attachments"]
                .iter()
                .any(|key| !empty_or_null(&task[*key]))
            || sdk["kind"] != if is_assistant { "response" } else { "request" }
            || sdk["state"] != "complete"
            || [
                "run_id",
                "conversation_id",
                "instructions",
                "model_name",
                "provider_name",
                "provider_url",
                "provider_details",
                "provider_response_id",
                "finish_reason",
                "workspace_ref",
                "history_digest",
            ]
            .iter()
            .any(|key| !sdk[*key].is_null())
            || !empty_or_null(&sdk["failed_attempts"])
            || !zero_usage(&sdk["usage"])
        {
            return None;
        }
        let raw_nickname = task["sender_display_name"].as_str()?;
        if raw_nickname.len() > 1024 {
            return None;
        }
        let nickname = (!raw_nickname.is_empty()).then_some(raw_nickname);
        let kind = if is_assistant { "AI" } else { "human" };
        let part = one_part(sdk, if is_assistant { "text" } else { "user-prompt" })?;
        if sdk["metadata"]
            != json!({"sender": {"user_id":null, "external_id":null, "nickname":nickname, "kind":kind}})
            || part["content"] != rendered[index]
            || !part["id"].is_null()
            || !part["provider_name"].is_null()
            || !part["provider_details"].is_null()
            || !empty_or_null(&part["citations"])
        {
            return None;
        }
    }
    Some(rendered)
}

fn exact_body(
    body: &Value,
    prompt: &str,
    instructions: &Value,
    chat: bool,
    history: Option<[&str; 2]>,
) -> bool {
    if !instructions.is_null() && bounded(instructions, 256_000).is_none() {
        return false;
    }
    let user = json!({"role":"user", "content":prompt});
    if chat {
        if !body["input"].is_null()
            || !body["instructions"].is_null()
            || !body["functions"].is_null()
            || !body["previous_response_id"].is_null()
            || !body["conversation"].is_null()
            || !(body["store"].is_null() || body["store"] == false)
            || !(body["n"].is_null() || body["n"] == 1)
        {
            return false;
        }
        let mut expected = Vec::new();
        if !instructions.is_null() {
            expected.push(json!({"role":"system", "content":instructions}));
        }
        if let Some([prior_user, prior_assistant]) = history {
            expected.extend([
                json!({"role":"user", "content":prior_user}),
                json!({"role":"assistant", "content":prior_assistant}),
            ]);
        }
        expected.push(user);
        body["messages"].as_array() == Some(&expected)
    } else {
        history.is_none()
            && body["store"] == false
            && body["input"] == json!([user])
            && &body["instructions"] == instructions
    }
}

pub(super) fn verify(evidence: &Value, id: &str, text: &str, item_id: Option<&str>) -> bool {
    let saved = &evidence["detached_checkpoint"];
    let data = &saved["data"];
    let body = &evidence["body"];
    let chat = item_id.is_none();
    let provider_finish = if chat { "stop" } else { "completed" };
    if saved["status"] != "interrupted"
        || data["version"] != 5
        || data["execution_strategy"] != "direct"
        || data["resume_safe"] != true
        || data["resume_reconcilable"] != false
        || data["waiting_for_children"] != false
        || data["effects"] != json!([])
        || data.as_object().is_none_or(|fields| {
            fields.keys().any(|key| {
                !matches!(
                    key.as_str(),
                    "version"
                        | "execution_strategy"
                        | "resume_safe"
                        | "resume_reconcilable"
                        | "waiting_for_children"
                        | "message_history"
                        | "effects"
                        | "objective_fingerprint"
                )
            })
        })
        || !body["prompt"].is_null()
        || !(body["background"].is_null() || body["background"] == false)
        || !empty_or_null(&body["include"])
        || (!body["tools"].is_null()
            && body["tools"].as_array().is_none_or(|tools| {
                tools.iter().any(|tool| {
                    let name = if chat {
                        &tool["function"]["name"]
                    } else {
                        &tool["name"]
                    };
                    tool["type"] != "function" || bounded(name, 256).is_none()
                })
            }))
        || !exact_headers(evidence)
    {
        return false;
    }
    let Some(entries) = data["message_history"].as_array() else {
        return false;
    };
    let Some((response, earlier)) = entries.split_last() else {
        return false;
    };
    let Some((request, prefix)) = earlier.split_last() else {
        return false;
    };
    let history = if evidence["task_text_history"].is_null() {
        if !prefix.is_empty() {
            return false;
        }
        None
    } else {
        if !chat {
            return false;
        }
        let Some(pair) = prior_pair(evidence, prefix) else {
            return false;
        };
        Some(pair)
    };
    let Some(input) = one_part(request, "user-prompt") else {
        return false;
    };
    let Some(answer) = one_part(response, "text") else {
        return false;
    };
    let Some(prompt) = bounded(&input["content"], 96_000) else {
        return false;
    };
    let Some(sdk_run) = bounded(&request["run_id"], 128) else {
        return false;
    };
    let instructions = &request["instructions"];
    if request["kind"] != "request"
        || request["state"] != "complete"
        || !request["metadata"].is_null()
        || !request["workspace_ref"].is_null()
        || response["kind"] != "response"
        || response["state"] != "complete"
        || response["run_id"] != sdk_run
        || response["finish_reason"] != "stop"
        || response["model_name"] != evidence["model"]
        || response["provider_name"] != "galaris"
        || response["provider_response_id"] != id
        || !response["workspace_ref"].is_null()
        || !empty_or_null(&response["failed_attempts"])
        || answer["content"] != text
        || match item_id {
            Some(item) => answer["id"] != item || answer["provider_name"] != "galaris",
            None => !answer["id"].is_null() || !answer["provider_name"].is_null(),
        }
        || !empty_or_null(&answer["citations"])
        || !answer["provider_details"].is_null()
        || bounded(&answer["content"], 256_000).is_none()
        || !exact_body(body, prompt, instructions, chat, history)
    {
        return false;
    }
    // The pinned SDK can record plain provider metadata. Nothing in that
    // metadata grants a new provider thread or effect. Preserve it in place.
    let details = &response["provider_details"];
    details.is_null()
        || details.as_object().is_some_and(|fields| {
            fields.iter().all(|(key, value)| match key.as_str() {
                "timestamp" | "service_tier" => bounded(value, 128).is_some(),
                "finish_reason" => value == provider_finish,
                _ => false,
            })
        })
}
