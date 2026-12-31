//! Validate the ordinary transcript and client function pairs independently
//! from opaque provider state. Never treat a remote ID as a lookup capability.
use super::*;
use crate::app::inference::rig::{ToolTurn, valid_compaction_item};

pub(in crate::app::inference) struct Prepared {
    pub(super) text: Value,
    pub(super) boundary: Option<usize>,
    pub(in crate::app::inference) turn: Option<ToolTurn>,
    pub(in crate::app::inference) opaque_input: Option<Vec<Value>>,
}

pub(in crate::app::inference) fn prepare(raw: &Value, media: bool) -> Result<Prepared, InferenceError> {
    if ["previous_response_id", "conversation", "prompt"]
        .iter()
        .any(|key| !raw[*key].is_null())
    {
        return Err(InferenceError::InvalidRequest(
            "Provide the complete local Responses transcript",
        ));
    }
    let mut text = raw.clone();
    let opaque = |v: &Value| matches!(v["type"].as_str(), Some("compaction" | "reasoning"));
    let mut opaque_input = None;
    if let Some(items) = text.get_mut("input").and_then(Value::as_array_mut)
        && items.iter().any(opaque)
    {
        let invalid = || InferenceError::InvalidRequest("Invalid opaque Responses transcript");
        if media {
            return Err(invalid());
        }
        let mut input = Vec::with_capacity(items.len());
        for item in items.iter() {
            let projected = if valid_compaction_item(item)
                || (compact::reasoning_item(item)
                    && item["encrypted_content"]
                        .as_str()
                        .is_some_and(|v| !v.is_empty()))
                || matches!(
                    item["type"].as_str(),
                    Some("function_call" | "function_call_output")
                ) {
                // parse_responses below enforces field names, pair identity
                // and argument structure before this projection can be used.
                let mut value = item.clone();
                value.as_object_mut().ok_or_else(invalid)?.remove("id");
                value
            } else {
                portable_text_item(item).ok_or_else(invalid)?
            };
            input.push(projected);
        }
        items.retain(|v| !opaque(v));
        opaque_input = Some(input);
    }
    let (turn, boundary) = client_tools::parse_responses(&text)?;
    Ok(Prepared {
        text,
        boundary,
        turn,
        opaque_input,
    })
}
