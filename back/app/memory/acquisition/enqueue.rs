//! Reconstruct the authorized payload for an existing work_capture job.
//! Python exposes enqueue_terminal_capture but does not register it on
//! Work completion. Do not start collecting new Work histories implicitly.
use super::{Tx, Uuid, Value, json};
use crate::{
    app::memory::execution_port::work::{MemoryCapture, memory_capture},
    core::params,
};

const ENABLED: &str = "MEMORY_CAPTURE_ENABLED";
const MINIMUM: &str = "MEMORY_CAPTURE_MIN_CHARS";
const LANGUAGE: &str = "DEFAULT_LANGUAGE";

fn explicit(mut name: &str) -> bool {
    while let Some(shorter) = ["mcp__galaris__", "mcp_galaris_", "galaris_"]
        .iter()
        .find_map(|prefix| name.strip_prefix(prefix))
    {
        name = shorter;
    }
    ["memory_index", "memory_remember", "memory_summarize"]
        .iter()
        .any(|tool| name.eq_ignore_ascii_case(tool))
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::Number(v) => v.as_f64() != Some(0.0),
        Value::String(v) => !v.is_empty(),
        Value::Array(v) => !v.is_empty(),
        Value::Object(v) => !v.is_empty(),
    }
}

fn payload(row: &MemoryCapture, work: Uuid, minimum: usize, default_language: &str) -> Option<Value> {
    let capture = row.data["memory_capture"].as_bool();
    let conversational = row
        .message_platform
        .as_ref()
        .is_some_and(|s| !s.is_empty())
        || row
            .message_group_id
            .as_ref()
            .is_some_and(|s| !s.is_empty())
        || truthy(&row.data["connection_id"])
        || truthy(&row.data["message_id"]);
    if capture == Some(false)
        || (conversational && capture != Some(true))
        || row
            .tools_used
            .as_array()?
            .iter()
            .any(|tool| tool.as_str().is_none_or(explicit))
    {
        return None;
    }
    let objective = row.objective.trim();
    let answer = row.answer.trim();
    if objective.chars().count() + answer.chars().count() < minimum {
        return None;
    }
    let requested = row.data["language"]
        .as_str()
        .unwrap_or("")
        .trim()
        .split('-')
        .next()?
        .to_ascii_lowercase();
    let language = [requested.as_str(), default_language]
        .into_iter()
        .find(|code| matches!(*code, "fr" | "en" | "zh"))
        .unwrap_or("en");
    super::capture::clean(&json!({
        "work_id":work,"agent_id":row.agent_id,
        "label":row.label,"objective":objective,
        "answer":answer,"tools_used":row.tools_used,
        "message_platform":row.message_platform,"message_group_id":row.message_group_id,
        "language":language,"contact_item_id":row.contact_memory_item_id
    }))
}

pub(super) async fn eligible(tx: &mut Tx<'_>, work: Uuid) -> Result<Option<Value>, sqlx::Error> {
    let settings = params::lock_stored_values(tx, &[ENABLED, MINIMUM, LANGUAGE]).await?;
    let setting = |name| {
        params::normalized_runtime_value(name, settings.get(name).and_then(|v| v.as_deref()))
    };
    if setting(ENABLED).as_deref() != Some("true") {
        return Ok(None);
    }
    let minimum = setting(MINIMUM).and_then(|s| s.parse().ok()).unwrap_or(120);
    let default_language = setting(LANGUAGE).unwrap_or_default();
    Ok(memory_capture(tx, work)
        .await?
        .and_then(|row| payload(&row, work, minimum, &default_language)))
}

#[cfg(test)]
#[path = "../tests/acquisition/enqueue/mod.rs"]
mod tests;
