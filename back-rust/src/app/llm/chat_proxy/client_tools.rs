//! Client-owned functions are proposals exchanged through the OpenAI API.
//! They carry no runtime authority and never enter the native MCP catalogue.
use super::super::rig::ToolTurn;
use crate::app::harness::contracts::{AIResult, InferenceError};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
mod history;
mod responses;
pub(crate) use history::boundary;
pub(crate) use responses::parse_responses;

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
fn valid_id(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= 300 && !id.chars().any(char::is_control)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tool {
    #[serde(rename = "type")]
    kind: String,
    function: Function,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Function {
    name: String,
    description: Option<String>,
    parameters: Value,
    strict: Option<bool>,
}

pub(crate) fn parse(body: &Value) -> Result<Option<ToolTurn>, InferenceError> {
    let invalid =
        || InferenceError::InvalidRequest("Invalid Chat Completions function declaration");
    let mut selected = None;
    let choice = match &body["tool_choice"] {
        Value::Null => "auto",
        Value::String(value) => value.as_str(),
        choice @ Value::Object(fields)
            if fields.len() == 2
                && choice["type"] == "function"
                && choice["function"]
                    .as_object()
                    .is_some_and(|object| object.len() == 1) =>
        {
            selected = Some(choice["function"]["name"].as_str().ok_or_else(invalid)?);
            "required"
        }
        _ => return Err(invalid()),
    };
    let mut turn = ToolTurn::default();
    turn.preserve_client_history = true;
    turn.client_parallel = match &body["parallel_tool_calls"] {
        Value::Null => None,
        Value::Bool(enabled) => Some(*enabled),
        _ => return Err(invalid()),
    };
    if let Some(messages) = body["messages"].as_array() {
        turn.history = history::parse(messages)?;
    }
    if body["tools"].is_null() && matches!(choice, "auto" | "none") {
        return Ok((!turn.history.is_empty()).then_some(turn));
    }
    let tools = body["tools"]
        .as_array()
        .filter(|items| items.len() <= 128)
        .ok_or_else(invalid)?;
    if !matches!(choice, "auto" | "none" | "required") || (choice == "required" && tools.is_empty())
    {
        return Err(invalid());
    }

    let mut names = HashSet::new();
    for tool in tools {
        let Tool {
            kind,
            function:
                Function {
                    name,
                    description,
                    parameters,
                    strict,
                },
        } = serde_json::from_value(tool.clone()).map_err(|_| invalid())?;
        if kind != "function"
            || !valid_name(&name)
            || !names.insert(name.clone())
            || parameters["type"] != "object"
            || !super::format::local(&parameters)
        {
            return Err(invalid());
        }
        if strict == Some(true) {
            let validator = jsonschema::validator_for(&parameters).map_err(|_| invalid())?;
            turn.client_schemas
                .insert(name.clone(), std::sync::Arc::new(validator));
        }
        turn.definitions
            .push((name, description.unwrap_or_default(), parameters));
    }
    if let Some(name) = selected {
        if !names.contains(name) {
            return Err(invalid());
        }
        turn.selected = Some(name.to_owned());
    }
    turn.required = choice == "required";
    if choice == "none" {
        turn.definitions.clear();
    }
    Ok((!turn.definitions.is_empty() || !turn.history.is_empty()).then_some(turn))
}

pub(crate) fn validate(turn: &ToolTurn, result: &AIResult) -> Result<(), InferenceError> {
    let invalid = || InferenceError::Protocol("Invalid client function proposal");
    let terminal =
        result.metadata.get("finish_reason").and_then(Value::as_str) == Some("tool_calls");
    let mut ids = HashSet::new();
    for message in &result.messages {
        if message.tool_result.is_some() {
            return Err(invalid());
        }
        let Some(arguments) = &message.tool_arguments else {
            continue;
        };
        let name = message.tool_name.as_ref().ok_or_else(invalid)?;
        if turn
            .client_schemas
            .get(name)
            .is_some_and(|schema| !schema.is_valid(&Value::Object(arguments.clone())))
        {
            return Err(invalid());
        }
        let id = message
            .tool_call_external_id
            .as_deref()
            .filter(|id| valid_id(id))
            .ok_or_else(invalid)?;
        if turn
            .selected
            .as_ref()
            .is_some_and(|name| message.tool_name.as_ref() != Some(name))
            || !ids.insert(id)
            || turn.client_parallel == Some(false) && ids.len() > 1
            || ids.len() > 128
            || !turn
                .definitions
                .iter()
                .any(|(name, _, _)| message.tool_name.as_ref() == Some(name))
        {
            return Err(invalid());
        }
    }
    if terminal == ids.is_empty() || (turn.required && !terminal) {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn proposals(result: &AIResult, stream: bool) -> Vec<Value> {
    result
        .messages
        .iter()
        .filter_map(|m| m.tool_arguments.as_ref().map(|args| (m, args)))
        .enumerate()
        .map(|(index, (message, args))| {
            let mut item = json!({"id":message.tool_call_external_id,"type":"function",
                "function":{"name":message.tool_name,"arguments":json!(args).to_string()}});
            if stream {
                item["index"] = json!(index);
            }
            item
        })
        .collect()
}
