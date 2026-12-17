//! Only the virtual Galaris MCP server may supply Work tools. Rebuild the
//! declarations and compare every previous exchange with sealed Work receipts.
use super::*;
use crate::app::mcp::native::console::work::Exchange;

const DENIED: InferenceError = InferenceError::Forbidden;

pub(super) fn policy(
    body: &mut Map<String, Value>,
    grant: WorkGrant,
) -> Result<Tools, InferenceError> {
    let mut names = BTreeSet::new();
    if let Some(tools) = body.get_mut("tools") {
        for entry in tools.as_array_mut().ok_or(DENIED)? {
            let tool = entry
                .get("name")
                .and_then(Value::as_str)
                .and_then(WorkTool::from_wire_name)
                .ok_or(DENIED)?;
            if !names.insert(tool.name().to_owned())
                || entry.get("type").is_some_and(|kind| kind != "custom")
                || !entry["input_schema"].is_object()
                || entry.as_object().ok_or(DENIED)?.keys().any(|key| {
                    !matches!(
                        key.as_str(),
                        "name" | "description" | "type" | "input_schema" | "cache_control"
                    )
                })
            {
                return Err(DENIED);
            }
            tool.canonicalize(entry);
        }
    }
    // A partial CLI catalogue cannot authorize a provider to select a tool
    // missing from this request, even if it is in the signed grant.
    if !names.is_empty() && !grant.matches_names(names.iter().map(String::as_str)) {
        return Err(DENIED);
    }
    let mut advertised = !names.is_empty();
    if let Some(choice) = body.get("tool_choice") {
        let fields = choice.as_object().ok_or(DENIED)?;
        if fields
            .keys()
            .any(|key| !matches!(key.as_str(), "type" | "disable_parallel_tool_use"))
            || fields
                .get("disable_parallel_tool_use")
                .is_some_and(|v| !v.is_boolean())
        {
            return Err(DENIED);
        }
        match choice["type"].as_str() {
            Some("none") => advertised = false,
            Some("auto") if advertised => (),
            _ => return Err(DENIED),
        }
    }
    for message in body
        .get_mut("messages")
        .and_then(Value::as_array_mut)
        .ok_or(DENIED)?
    {
        for block in message
            .get_mut("content")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if block["type"] != "tool_result" {
                continue;
            }
            retain_first_result_text(block);
            // The pinned CLI appends token accounting directly to MCP errors.
            // Remove only this exact suffix, then verify the entire remaining text.
            if block["is_error"] == true
                && let Some((text, annotation)) = block["content"]
                    .as_str()
                    .and_then(|text| text.rsplit_once("\n\n<system-reminder>\n<total_tokens>"))
                && let Some(count) =
                    annotation.strip_suffix(" tokens left</total_tokens>\n</system-reminder>")
                && !count.is_empty()
                && count.len() <= 20
                && count.bytes().all(|b| b.is_ascii_digit())
            {
                block["content"] = json!(text);
            }
        }
    }
    Ok(Tools::Work { grant, advertised, names: std::sync::Arc::new(names) })
}

pub(in crate::app::llm::embedded_anthropic) fn console_history(
    body: &Map<String, Value>,
) -> Result<Vec<Exchange>, InferenceError> {
    let mut history = Vec::new();
    let mut seen = BTreeSet::new();
    let mut pending = None;
    for message in body
        .get("messages")
        .and_then(Value::as_array)
        .ok_or(DENIED)?
    {
        for block in message["content"].as_array().into_iter().flatten() {
            match block["type"].as_str() {
                Some("tool_use")
                    if message["role"] == "assistant"
                        && direct_call(block)
                        && pending.is_none() =>
                {
                    let tool = block["name"]
                        .as_str()
                        .and_then(WorkTool::from_wire_name)
                        .ok_or(DENIED)?;
                    let id = tool_id(&block["id"]).ok_or(DENIED)?;
                    if !tool.valid_arguments(&block["input"])
                        || !seen.insert(id)
                    {
                        return Err(DENIED);
                    }
                    pending = Some((id, tool, block["input"].as_object().ok_or(DENIED)?));
                }
                Some("tool_result") if message["role"] == "user" => {
                    let (id, tool, input) = pending.take().ok_or(DENIED)?;
                    if block["tool_use_id"] != id {
                        return Err(DENIED);
                    }
                    let content = match &block["content"] {
                        Value::String(value) => value,
                        Value::Array(values)
                            if values.len() == 1 && values[0]["type"] == "text" =>
                        {
                            values[0]["text"].as_str().ok_or(DENIED)?
                        }
                        _ => return Err(DENIED),
                    };
                    let rejected = match block.get("is_error") {
                        None => false,
                        Some(Value::Bool(value)) => *value,
                        _ => return Err(DENIED),
                    };
                    history.push(Exchange {
                        id: id.into(),
                        tool,
                        input: input.clone(),
                        content: content.into(),
                        rejected,
                    });
                }
                Some(kind) if kind.ends_with("tool_use") || kind.ends_with("tool_result") => {
                    return Err(DENIED);
                }
                _ => (),
            }
        }
    }
    if pending.is_some() {
        return Err(DENIED);
    }
    Ok(history)
}
