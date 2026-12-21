//! Validate the activity extension without resolving or executing its contents.

use super::{actors, trim_legacy};
use crate::app::services::persisted_tool_call::canonical_persisted_tool_call;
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
    typed: bool,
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
                return !config[key].as_str().is_some_and(|s| s.chars().count() <= 100_000);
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
            "rest" => matches!(key.as_str(), "tool_code" | "service_code" | "request"),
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
            && (!typed || value.as_str()?.chars().count() > 100_000)
        {
            return None;
        }
    }
    if let Some(actor) = config.get("actor").filter(|value| !value.is_null()) {
        let role = roles.get(actor.as_str()?)?;
        if typed && kind != "code" && *role != actors::Kind::Agent {
            return None;
        }
    }
    match kind {
        "tool_call" => {
            let tool = config.get("tool")?.as_str()?.to_owned();
            let arguments = config
                .get_mut("tool_arguments")
                .and_then(Value::as_object_mut);
            let canonical = canonical_persisted_tool_call(&tool, arguments).ok()?;
            if trim_legacy(&canonical).is_empty() {
                return None;
            }
            config.insert("tool".into(), Value::String(canonical));
        }
        "rest" => {
            if let Some(legacy) = config.remove("tool_code") {
                if config
                    .get("service_code")
                    .is_some_and(|declared| *declared != legacy)
                {
                    return None;
                }
                config.insert("service_code".into(), legacy);
            }
            if !typed || trim_legacy(config.get("service_code")?.as_str()?).is_empty() {
                return None;
            }
        }
        "code" if !typed || trim_legacy(config.get("code")?.as_str()?).is_empty() => return None,
        _ => (),
    }
    Some(())
}
