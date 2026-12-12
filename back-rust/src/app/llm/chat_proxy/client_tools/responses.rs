//! Translate only client-owned Responses functions into the existing checked
//! tool turn. IDs from provider items are never local tool identities.
use super::*;

pub(crate) fn parse_responses(
    body: &Value,
) -> Result<(Option<ToolTurn>, Option<usize>), InferenceError> {
    let invalid = || InferenceError::InvalidRequest("Invalid Responses function or result");
    let mut chat = json!({});
    chat["parallel_tool_calls"] = body["parallel_tool_calls"].clone();
    if let Some(tools) = body.get("tools").filter(|v| !v.is_null()) {
        let mut converted = Vec::new();
        for tool in tools
            .as_array()
            .filter(|v| v.len() <= 128)
            .ok_or_else(invalid)?
        {
            let mut function = tool.as_object().cloned().ok_or_else(invalid)?;
            if function.remove("type").as_ref() != Some(&json!("function")) {
                return Err(invalid());
            }
            converted.push(json!({"type":"function","function":function}));
        }
        chat["tools"] = Value::Array(converted);
    }
    chat["tool_choice"] = match &body["tool_choice"] {
        Value::Object(choice)
            if choice.len() == 2 && choice.get("type") == Some(&json!("function")) =>
        {
            json!({"type":"function","function":{"name":choice.get("name")}})
        }
        Value::Object(_) => return Err(invalid()),
        value => value.clone(),
    };
    let mut boundary = None;
    if let Some(items) = body["input"].as_array()
        && let Some(offset) = items.iter().position(|v| v["type"] == "function_call")
    {
        boundary = Some(offset);
        let mut messages = Vec::new();
        let mut calls = Vec::new();
        for item in &items[offset..] {
            let fields = item.as_object().ok_or_else(invalid)?;
            if fields.get("status").is_some_and(|s| s != "completed")
                || fields
                    .get("id")
                    .is_some_and(|id| !id.as_str().is_some_and(valid_id))
            {
                return Err(invalid());
            }
            match item["type"].as_str() {
                Some("function_call")
                    if fields.keys().all(|k| {
                        matches!(
                            k.as_str(),
                            "type" | "id" | "status" | "name" | "arguments" | "call_id"
                        )
                    }) =>
                {
                    calls.push(json!({"type":"function","id":item["call_id"],
                        "function":{"name":item["name"],"arguments":item["arguments"]}}));
                }
                Some("function_call_output")
                    if fields.keys().all(|k| {
                        matches!(k.as_str(), "type" | "id" | "status" | "call_id" | "output")
                    }) =>
                {
                    if !calls.is_empty() {
                        messages.push(
                            json!({"role":"assistant","tool_calls":std::mem::take(&mut calls)}),
                        );
                    }
                    messages.push(json!({"role":"tool","tool_call_id":item["call_id"],"content":item["output"].as_str().ok_or_else(invalid)?}));
                }
                None | Some("message") if calls.is_empty() => {
                    messages.push(
                        super::super::responses::portable_text_item(item).ok_or_else(invalid)?,
                    );
                }
                _ => return Err(invalid()),
            }
        }
        if !calls.is_empty() {
            return Err(invalid());
        }
        chat["messages"] = Value::Array(messages);
    }
    Ok((parse(&chat)?, boundary))
}
