//! Bounded, caller-owned Anthropic Messages input for the public gateway.

use serde_json::{Value, json};
use std::collections::BTreeSet;

use super::{Input, InputFault, accepts_only, bounded_text, text};
use crate::{
    responses::GatewayFunction,
    standalone_anthropic::{SerialClientTool, bounded_tool_object},
};

const HISTORY: InputFault = InputFault::Invalid(
    "An Anthropic tool result must match exactly one call in the preceding assistant message.",
);
const MAX_SERIAL_DECLARATIONS: usize = 8;

fn content(value: &Value) -> Result<String, InputFault> {
    if let Some(text) = text(value) {
        return Ok(text.to_owned());
    }
    let parts = value
        .as_array()
        .filter(|parts| !parts.is_empty() && parts.len() <= 64)
        .ok_or(InputFault::Invalid("Expected nonempty text content."))?;
    let mut result = String::new();
    for part in parts {
        if part["type"] != "text" || !accepts_only(part, &["type", "text"]) {
            return Err(InputFault::Unsupported);
        }
        result.push_str(
            text(&part["text"]).ok_or(InputFault::Invalid("Expected a nonempty text block."))?,
        );
    }
    Ok(result)
}

fn declared_tools(body: &Value) -> Result<Option<SerialClientTool>, InputFault> {
    let Some(tools) = body.get("tools") else {
        return if body.get("tool_choice").is_none() {
            Ok(None)
        } else {
            Err(InputFault::Unsupported)
        };
    };
    let tools = tools
        .as_array()
        .filter(|tools| (1..=MAX_SERIAL_DECLARATIONS).contains(&tools.len()))
        .ok_or(InputFault::Unsupported)?;
    let choice = &body["tool_choice"];
    if choice["disable_parallel_tool_use"] != true {
        return Err(InputFault::Unsupported);
    }
    let forced = match choice["type"].as_str() {
        Some("auto") if accepts_only(choice, &["type", "disable_parallel_tool_use"]) => None,
        Some("tool") if accepts_only(choice, &["type", "name", "disable_parallel_tool_use"]) => {
            Some(
                GatewayFunction::name(&choice["name"]).ok_or(InputFault::Invalid(
                    "Invalid Anthropic forced caller tool name.",
                ))?,
            )
        }
        _ => return Err(InputFault::Unsupported),
    };
    let mut names = BTreeSet::new();
    for tool in tools {
        // Never promote a built-in/server tool, even with a plausible name.
        if !accepts_only(tool, &["type", "name", "description", "input_schema"])
            || tool.get("type").is_some_and(|kind| kind != "custom")
            || tool
                .get("description")
                .is_some_and(|value| !bounded_text(value))
        {
            return Err(InputFault::Unsupported);
        }
        if tool["input_schema"]["type"] != "object" || !bounded_tool_object(&tool["input_schema"]) {
            return Err(InputFault::Invalid("Invalid Anthropic caller tool schema."));
        }
        let name = GatewayFunction::name(&tool["name"])
            .ok_or(InputFault::Invalid("Invalid Anthropic caller tool name."))?;
        if !names.insert(name.to_owned()) {
            return Err(InputFault::Invalid(
                "Anthropic caller tool declarations must have unique names.",
            ));
        }
    }
    if forced.is_some_and(|name| !names.contains(name)) {
        return Err(InputFault::Invalid(
            "The Anthropic forced tool must be declared in this request.",
        ));
    }
    Ok(Some(SerialClientTool {
        names,
        forced: forced.map(str::to_owned),
        history_ids: BTreeSet::new(),
    }))
}

fn result_text(block: &Value) -> Result<String, InputFault> {
    if !accepts_only(block, &["type", "tool_use_id", "content", "is_error"])
        || block
            .get("is_error")
            .is_some_and(|value| !value.is_boolean())
    {
        return Err(InputFault::Unsupported);
    }
    let mut result = String::new();
    if let Some(value) = block.get("content") {
        if bounded_text(value) {
            result.push_str(value.as_str().unwrap_or_default());
        } else {
            let parts = value
                .as_array()
                .filter(|parts| parts.len() <= 64)
                .ok_or(InputFault::Unsupported)?;
            for part in parts {
                if part["type"] != "text"
                    || !accepts_only(part, &["type", "text"])
                    || !bounded_text(&part["text"])
                {
                    return Err(InputFault::Unsupported);
                }
                result.push_str(part["text"].as_str().unwrap_or_default());
            }
        }
    }
    Ok(result)
}

/// The request is stateless: the pair need not have crossed this listener
/// before. Its IDs can only bind data within the caller's own message history.
fn caller_history(
    entries: &[Value],
    names: &BTreeSet<String>,
    traces: &mut Vec<Value>,
) -> Result<(String, BTreeSet<String>), InputFault> {
    let mut ids = BTreeSet::new();
    let mut pending = None;
    let mut prompt = None;
    for entry in entries {
        let role = role(entry)?;
        let mut expected = pending.take();
        let mut message = String::new();
        let mut result = None;
        let contents = &entry["content"];
        if let Some(value) = text(contents) {
            if expected.is_some() {
                return Err(HISTORY);
            }
            message.push_str(value);
        } else {
            let parts = contents
                .as_array()
                .filter(|parts| !parts.is_empty() && parts.len() <= 64)
                .ok_or(InputFault::Invalid(
                    "Expected nonempty bounded Messages content.",
                ))?;
            for (index, block) in parts.iter().enumerate() {
                match block["type"].as_str() {
                    Some("text") if expected.is_none() => {
                        if !accepts_only(block, &["type", "text"]) {
                            return Err(InputFault::Unsupported);
                        }
                        message.push_str(
                            text(&block["text"])
                                .ok_or(InputFault::Invalid("Expected a nonempty text block."))?,
                        );
                    }
                    Some("tool_use")
                        if role == "assistant" && expected.is_none() && pending.is_none() =>
                    {
                        let name = GatewayFunction::name(&block["name"])
                            .filter(|name| names.contains(*name))
                            .ok_or(InputFault::Invalid(
                                "Invalid historical Anthropic caller tool.",
                            ))?;
                        if !accepts_only(block, &["type", "id", "name", "input"])
                            || !bounded_tool_object(&block["input"])
                        {
                            return Err(InputFault::Invalid(
                                "Invalid historical Anthropic caller tool.",
                            ));
                        }
                        let id = GatewayFunction::identifier(&block["id"]).ok_or(HISTORY)?;
                        if !ids.insert(id.to_owned()) {
                            return Err(HISTORY);
                        }
                        pending = Some((id, name, &block["input"]));
                    }
                    Some("tool_result") if role == "user" && index == 0 => {
                        let (id, _, _) = expected.take().ok_or(HISTORY)?;
                        if GatewayFunction::identifier(&block["tool_use_id"]) != Some(id) {
                            return Err(HISTORY);
                        }
                        let value = result_text(block)?;
                        let logged = if block["is_error"] == true && !value.is_empty() {
                            format!("[tool_error] {value}")
                        } else {
                            value
                        };
                        traces.push(json!({"role":"tool","tool_call_id":id,"content":logged}));
                        result = Some(logged);
                    }
                    Some("text" | "tool_use" | "tool_result") => return Err(HISTORY),
                    _ => return Err(InputFault::Unsupported),
                }
            }
        }
        if expected.is_some() {
            return Err(HISTORY);
        }
        if let Some((id, name, args)) = pending {
            traces.push(json!({"role":role,"content":message,"tool_calls":[
                {"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}}
            ]}));
        } else if result.is_none() || !message.is_empty() {
            traces.push(json!({"role":role,"content":message}));
        }
        prompt = (role == "user").then(|| {
            if message.is_empty() {
                result.unwrap_or_default()
            } else {
                message
            }
        });
    }
    if pending.is_some() {
        return Err(HISTORY);
    }
    Ok((prompt.ok_or(InputFault::Unsupported)?, ids))
}

fn role(entry: &Value) -> Result<&str, InputFault> {
    let role = entry["role"]
        .as_str()
        .filter(|role| matches!(*role, "user" | "assistant"))
        .ok_or(InputFault::Invalid(
            "Messages require a user or assistant role.",
        ))?;
    if !accepts_only(entry, &["role", "content"]) {
        return Err(InputFault::Unsupported);
    }
    Ok(role)
}

pub(super) fn parse(mut body: Value) -> Result<Input, InputFault> {
    if !body.is_object() {
        return Err(InputFault::Invalid("Expected a JSON Messages object."));
    }
    if !accepts_only(
        &body,
        &[
            "model",
            "messages",
            "system",
            "max_tokens",
            "stream",
            "thinking",
            "tools",
            "tool_choice",
        ],
    ) || body
        .get("thinking")
        .is_some_and(|thinking| thinking != &json!({"type":"disabled"}))
    {
        return Err(InputFault::Unsupported);
    }
    let stream = body
        .get("stream")
        .map(|value| {
            value
                .as_bool()
                .ok_or(InputFault::Invalid("Expected a boolean stream value."))
        })
        .transpose()?
        .unwrap_or(false);
    let model = body["model"]
        .as_str()
        .map(str::trim)
        .filter(|model| !model.is_empty() && model.len() <= 200)
        .ok_or(InputFault::Invalid(
            "A concrete model or profile selector is required.",
        ))?
        .to_owned();
    let max_tokens = match body.get("max_tokens") {
        None => 4096,
        Some(value) => value
            .as_u64()
            .filter(|value| (1..=4096).contains(value))
            .ok_or(InputFault::Unsupported)?,
    };
    let instructions = body
        .get("system")
        .map(content)
        .transpose()?
        .unwrap_or_default();
    let entries = body["messages"]
        .as_array()
        .filter(|entries| !entries.is_empty() && entries.len() <= 64)
        .ok_or(InputFault::Invalid(
            "Expected a nonempty bounded Messages history.",
        ))?;
    let mut trace_messages = Vec::new();
    if !instructions.is_empty() {
        trace_messages.push(json!({"role":"system","content":instructions}));
    }
    let (prompt, anthropic_tool) = if let Some(mut tool) = declared_tools(&body)? {
        let (prompt, ids) = caller_history(entries, &tool.names, &mut trace_messages)?;
        tool.history_ids = ids;
        (prompt, Some(tool))
    } else {
        let mut prompt = None;
        for entry in entries {
            let role = role(entry)?;
            let message = content(&entry["content"])?;
            trace_messages.push(json!({"role":role,"content":message}));
            prompt = (role == "user").then_some(message);
        }
        (prompt.ok_or(InputFault::Unsupported)?, None)
    };
    body["thinking"] = json!({"type":"disabled"});
    body["max_tokens"] = json!(max_tokens);
    body["stream"] = json!(stream);
    Ok(Input {
        model,
        body,
        prompt,
        instructions,
        trace_messages,
        tool: None,
        previous_call: None,
        anthropic_tool,
    })
}
