//! Typed Data declarations, including resource constraints. Validation never
//! resolves or reads a referenced resource.
use regex::Regex;
use serde_json::Value;
use std::{collections::HashSet, sync::LazyLock};
use uuid::Uuid;

const INTEGER_REFS: &[&str] = &[
    "Agent",
    "User",
    "Team",
    "Tool",
    "Connection",
    "Model",
    "Skill",
];
const IDS: &[&str] = &["Conversation", "VoiceSession", "Topic"];
const URIS: &[(&str, &str)] = &[
    ("Work", "work"),
    ("Goal", "goal"),
    ("GoalCycle", "goal_cycle"),
    ("Contact", "contact"),
    ("ConversationRound", "text"),
    ("VoiceConversation", "voice"),
    ("CodeWorkspace", "code"),
];

fn supported(kind: &str) -> bool {
    matches!(
        kind,
        "int"
            | "float"
            | "string"
            | "bool"
            | "date"
            | "datetime"
            | "array"
            | "object"
            | "File"
            | "Document"
            | "Dataset"
            | "Memory"
            | "Process"
            | "ProcessRun"
    ) || INTEGER_REFS.contains(&kind)
        || IDS.contains(&kind)
        || URIS.iter().any(|(t, _)| *t == kind)
}

pub(in crate::app::process) fn declarations(values: &[Value]) -> bool {
    let mut names = HashSet::new();
    values.len() <= 500
        && values
            .iter()
            .all(|v| valid(v).is_some_and(|name| names.insert(name)))
}

fn valid(variable: &Value) -> Option<&str> {
    static MIME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[a-z0-9!#$&^_.+-]+/(?:[a-z0-9!#$&^_.+-]+|\*)$").unwrap());
    static FORMAT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9]*(?:[._-][a-z0-9]+)*$").unwrap());
    let object = variable.as_object()?;
    if object.keys().any(|key| {
        !matches!(
            key.as_str(),
            "name"
                | "label"
                | "description"
                | "type"
                | "nullable"
                | "default"
                | "mime_type"
                | "document_format"
        )
    }) {
        return None;
    }
    let name = variable["name"].as_str()?;
    let kind = variable["type"].as_str()?;
    let nullable = variable["nullable"].as_bool()?;
    if name.is_empty()
        || super::super::trim_legacy(name) != name
        || name.chars().count() > 200
        || !supported(kind)
    {
        return None;
    }
    for (key, limit) in [("label", 200), ("description", 4000)] {
        if !variable[key].is_null() && variable[key].as_str()?.chars().count() > limit {
            return None;
        }
    }
    if !variable["mime_type"].is_null() {
        let mime = variable["mime_type"].as_str()?;
        if kind != "File" || mime.len() > 255 || !MIME.is_match(mime) {
            return None;
        }
    }
    if !variable["document_format"].is_null() {
        let format = variable["document_format"].as_str()?;
        if kind != "Document"
            || format.len() > 80
            || matches!(format, "process" | "dataset" | "html" | "form")
            || !FORMAT.is_match(format)
        {
            return None;
        }
    }
    if let Some(default) = variable.get("default") {
        let mut remaining = 20000;
        let mut spaces = 0;
        if default["type"] != kind
            || !nullable && default["value"].is_null()
            || !envelope(default, 0, &mut remaining, &mut spaces)
            || default.to_string().len() + spaces > 2_000_000
        {
            return None;
        }
        if let (Some(format), Some(uri)) = (
            variable["document_format"].as_str(),
            default["value"].as_str(),
        ) {
            if (format == "data") != uri.starts_with("data://") {
                return None;
            }
        }
    }
    Some(name)
}

fn uuid(raw: &str) -> bool {
    Uuid::parse_str(raw).is_ok_and(|id| id.to_string() == raw)
}

fn reference(kind: &str, raw: &str) -> bool {
    static SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9+.-]*$").unwrap());
    let Some((scheme, path)) = raw.split_once("://") else {
        return false;
    };
    if path.trim() != path
        || path.chars().any(char::is_control)
        || path.split('/').any(|p| matches!(p, "" | "." | ".."))
        || matches!(scheme, "processus" | "workspace")
        || !SCHEME.is_match(scheme)
    {
        return false;
    }
    if matches!(scheme, "data" | "document" | "memory" | "file") && !uuid(path) {
        return false;
    }
    match kind {
        "File" => matches!(scheme, "http" | "https") || !path.contains(['?', '#', '\\']),
        "Document" => matches!(scheme, "data" | "document"),
        "Dataset" => scheme == "data",
        "Memory" => scheme == "memory",
        _ if scheme != "galaris" => false,
        "ProcessRun" => path.strip_prefix("processes/runs/").is_some_and(uuid),
        "Process" => path.split_once('/').is_some_and(|(category, code)| {
            matches!(category, "process" | "processes") && !code.contains(['/', '?', '#', '\\'])
        }),
        _ => URIS.iter().any(|(t, category)| {
            *t == kind
                && path
                    .split_once('/')
                    .is_some_and(|(prefix, id)| prefix == *category && uuid(id))
        }),
    }
}

pub(in crate::app::process) fn envelope(
    item: &Value,
    depth: usize,
    remaining: &mut usize,
    spaces: &mut usize,
) -> bool {
    if depth > 32 || *remaining == 0 || item.as_object().is_none_or(|obj| obj.len() != 2) {
        return false;
    }
    *remaining -= 1;
    // Python's JSON size bound includes a space after commas and colons.
    *spaces += 3;
    let (Some(kind), Some(raw)) = (item["type"].as_str(), item.get("value")) else {
        return false;
    };
    if !supported(kind) || raw.is_null() {
        return supported(kind);
    }
    let integer = raw
        .as_i64()
        .filter(|n| n.unsigned_abs() <= super::super::MAX_EXACT_INTEGER);
    match kind {
        "int" => integer.is_some(),
        "float" => integer.is_some() || raw.is_f64() && raw.as_f64().is_some_and(f64::is_finite),
        "bool" => raw.is_boolean(),
        "string" => raw.is_string(),
        "date" => raw.as_str().is_some_and(|v| {
            v.len() == 10
                && !v.starts_with("0000")
                && chrono::NaiveDate::parse_from_str(v, "%Y-%m-%d")
                    .is_ok_and(|d| d.to_string() == v)
        }),
        "datetime" => raw
            .as_str()
            .is_some_and(super::super::timers::data_datetime),
        "array" => raw.as_array().is_some_and(|items| {
            *spaces += items.len().saturating_sub(1);
            items
                .iter()
                .all(|v| envelope(v, depth + 1, remaining, spaces))
        }),
        "object" => raw.as_object().is_some_and(|fields| {
            *spaces += fields.len() + fields.len().saturating_sub(1);
            fields
                .values()
                .all(|v| envelope(v, depth + 1, remaining, spaces))
        }),
        _ if INTEGER_REFS.contains(&kind) => integer.is_some_and(|n| n > 0),
        _ if IDS.contains(&kind) => raw.as_str().is_some_and(uuid),
        _ => raw.as_str().is_some_and(|v| reference(kind, v)),
    }
}
