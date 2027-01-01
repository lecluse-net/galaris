//! Validate the activity extension without resolving or executing its contents.

use super::{actors, trim_legacy};
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) fn activity_kind(
    tag: &'static str,
    config: &mut BTreeMap<String, Value>,
) -> Option<&'static str> {
    match (tag, config.remove("activity_kind")) {
        (tag, None | Some(Value::Null)) => Some(tag),
        ("tool_call", Some(value)) if value.as_str() == Some("rest") => Some("rest"),
        ("program", Some(value)) if value.as_str() == Some("code") => Some("code"),
        _ => None,
    }
}

pub(super) fn read(
    kind: &str,
    config: &mut BTreeMap<String, Value>,
    roles: &actors::Roles,
) -> Option<()> {
    for key in [
        "input_schema",
        "output_schema",
        "output_mapping",
        "output",
        "result_format",
        "result_condition",
        "files",
        "catch",
        "retry",
    ] {
        config.remove(key);
    }
    if !matches!(kind, "tool_call" | "program") {
        config.remove("input");
    }
    if config.keys().any(|key| {
        // The editor retains the task's instructions when the operator
        // switches processing mode. They are never REST or MCP arguments.
        if matches!(kind, "tool_call" | "rest") {
            if key == "prompt" {
                return !config[key].is_string();
            }
            if key == "prompt_media_type" {
                return config[key] != "text/html";
            }
        }
        !matches!(
            key.as_str(),
            "actor"
                | "input_mapping"
                | "external_output"
                | "external_output_typed"
                | "dataset_code"
                | "preprocess"
                | "postprocess"
                | "code"
        ) && !match kind {
            "tool_call" => matches!(key.as_str(), "tool" | "tool_arguments" | "input"),
            "program" => matches!(key.as_str(), "program_uri" | "input"),
            "rest" => matches!(key.as_str(), "service_code" | "request"),
            _ => false,
        }
    }) {
        return None;
    }
    for field in ["external_output_typed", "dataset_code"] {
        if config.get(field).is_some_and(|value| !value.is_boolean()) {
            return None;
        }
    }
    for field in ["preprocess", "postprocess", "code"] {
        if let Some(value) = config.get(field)
            && !value.is_string()
        {
            return None;
        }
    }
    if let Some(actor) = config.get("actor").filter(|value| !value.is_null()) {
        let role = roles.get(actor.as_str()?)?;
        if kind != "code" && *role != actors::Kind::Agent {
            return None;
        }
    }
    match kind {
        "tool_call" if trim_legacy(config.get("tool")?.as_str()?).is_empty() => return None,
        "rest" if trim_legacy(config.get("service_code")?.as_str()?).is_empty() => return None,
        "code" if trim_legacy(config.get("code")?.as_str()?).is_empty() => return None,
        _ => (),
    }
    Some(())
}
