use rig_core::catalog::ModelSpec;
use serde_json::Value;

use crate::app::inference::contracts::{InferenceRequest, Output, PromptRole};

const MAX_ESTIMATED_BYTES: usize = 64 * 1024;
const REQUEST_OVERHEAD: usize = 256;
const MESSAGE_OVERHEAD: usize = 128;
const MAX_SCHEMA_DEPTH: usize = 32;

pub(super) fn published_default(
    request: &InferenceRequest,
    model: &ModelSpec,
    media: Option<&super::RigMedia>,
    evidence: Option<&super::PhysicalEvidence>,
) -> Option<u64> {
    let limit = model.max_output_tokens.filter(|limit| *limit > 0)?;
    let headroom = usize::try_from(model.context_window?.checked_sub(limit)?).ok()?;
    // Apply the full published limit only to small requests with ample headroom.
    // Count at most one token per estimated wire byte and stop inspecting large payloads.
    let mut remaining = headroom
        .min(MAX_ESTIMATED_BYTES)
        .checked_sub(REQUEST_OVERHEAD + MESSAGE_OVERHEAD)?;
    if let Some(media) = media {
        charge(&mut remaining, media.estimated_context()?)?;
    }
    if let Some(evidence) = evidence {
        // A compacted state or replayed tool transcript may encode content
        // not present in the abstract prompt. Leave the limit to its provider.
        if evidence.opaque_input.get().is_some() {
            return None;
        }
        if let Some(turn) = evidence.tools.get() {
            if !turn.history.is_empty() {
                return None;
            }
            for (name, description, schema) in &turn.definitions {
                charge(&mut remaining, REQUEST_OVERHEAD)?;
                charge_string(&mut remaining, name)?;
                charge_string(&mut remaining, description)?;
                charge_schema(&mut remaining, schema, MAX_SCHEMA_DEPTH)?;
            }
        }
    }
    charge_string(&mut remaining, &request.prompt)?;
    charge_string(&mut remaining, &request.system_prompt)?;
    for message in &request.history {
        if !matches!(message.role, PromptRole::User | PromptRole::Assistant) {
            return None;
        }
        charge(&mut remaining, MESSAGE_OVERHEAD)?;
        charge_string(&mut remaining, &message.content)?;
    }
    match &request.output {
        Output::Text => {}
        Output::Json { name, schema } | Output::ToolJson { name, schema } => {
            charge(&mut remaining, REQUEST_OVERHEAD)?;
            charge_string(&mut remaining, name)?;
            charge_schema(&mut remaining, schema, MAX_SCHEMA_DEPTH)?;
        }
        Output::Registered { .. } | Output::Decision { .. } => return None,
    }
    Some(u64::from(limit))
}

fn charge(remaining: &mut usize, bytes: usize) -> Option<()> {
    *remaining = remaining.checked_sub(bytes)?;
    Some(())
}

fn charge_string(remaining: &mut usize, text: &str) -> Option<()> {
    // Every input byte can expand to at most six bytes when escaped in JSON.
    charge(remaining, text.len().checked_mul(6)?)
}

fn charge_schema(remaining: &mut usize, value: &Value, depth: usize) -> Option<()> {
    let depth = depth.checked_sub(1)?;
    // Reserve delimiters and whitespace, including provider schema field decorations.
    charge(remaining, 32)?;
    match value {
        Value::String(text) => charge_string(remaining, text),
        Value::Array(values) => values
            .iter()
            .try_for_each(|value| charge_schema(remaining, value, depth)),
        Value::Object(entries) => entries.iter().try_for_each(|(key, value)| {
            charge_string(remaining, key)?;
            charge_schema(remaining, value, depth)
        }),
        _ => Some(()),
    }
}
