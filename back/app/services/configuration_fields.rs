//! Typed JSON projections used by Service administration and the Connections picker.
use serde_json::{Map, Value, json};
use std::{collections::HashSet, sync::OnceLock};
/// URI schemes reserved by the canonical resource contract cannot become
/// external Service identities. Both creation and browsing apply this rule.
pub fn external_file_code(code: &str) -> bool {
    code.len() <= 100
        && code.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && code.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"+.-".contains(&byte)
        })
        && !reserved_external_code(code)
}

/// A Service that doesn't expose resources still cannot reuse a reserved name.
pub(super) fn reserved_external_code(normalized: &str) -> bool {
    matches!(
        normalized,
        "about"
            | "blob"
            | "cid"
            | "coap"
            | "coaps"
            | "data"
            | "dav"
            | "dns"
            | "file"
            | "ftp"
            | "ftps"
            | "git"
            | "http"
            | "https"
            | "imap"
            | "ipfs"
            | "ipns"
            | "javascript"
            | "ldap"
            | "ldaps"
            | "magnet"
            | "mailto"
            | "nfs"
            | "nntp"
            | "pop"
            | "rtmp"
            | "rtsp"
            | "sftp"
            | "smb"
            | "smtp"
            | "ssh"
            | "svn"
            | "tel"
            | "telnet"
            | "urn"
            | "ws"
            | "wss"
            | "console"
            | "document"
            | "galaris"
            | "memory"
            | "resource"
            | "workspace"
            | "processus"
            | "audio"
            | "browser"
            | "calendar"
            | "file_sharing"
            | "platform_admin"
            | "goal_management"
            | "image"
            | "mail"
            | "messenger"
            | "process_admin"
            | "search"
            | "skills"
            | "skill_management"
            | "voice"
            | "agent"
            | "connection"
            | "conversation"
            | "goal"
            | "project"
            | "process"
            | "round"
            | "task"
            | "work"
            | "tool"
    )
}

pub(super) fn merge_defaults(defaults: Value, value: &Value) -> Value {
    let Value::Object(mut result) = defaults else {
        unreachable!()
    };
    if let Some(fields) = value.as_object() {
        for (key, value) in fields {
            if let Some(default) = result.get_mut(key) {
                *default = value.clone();
            }
        }
    }
    Value::Object(result)
}

fn integer(value: &Value, default: i64) -> Result<Value, &'static str> {
    if value.is_null() {
        Ok(json!(default))
    } else {
        Ok(json!(
            value
                .as_i64()
                .or_else(|| value.as_str().and_then(|value| value.trim().parse().ok()))
                .ok_or("Service integer is out of range")?
        ))
    }
}

fn flag(value: &Value, default: bool) -> bool {
    match value {
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64() == Some(1.0),
        Value::String(value) => matches!(
            value.to_ascii_lowercase().as_str(),
            "1" | "on" | "t" | "true" | "y" | "yes"
        ),
        _ => default,
    }
}

pub(super) fn integrated(code: &str) -> bool {
    const HISTORICAL: &[&str] = &[
        "task",
        "app",
        "skill_management",
        "agent_admin",
        "service_admin",
        "goal_management",
        "process_admin",
        "galaris_admin",
        "platform_admin",
        "voice",
        "audio",
        "image",
        "search",
        "agenda",
        "conversation",
    ];
    HISTORICAL.contains(&code) || integrated_codes().contains(code)
}

/// Canonical installed identities, excluding reserved historical names.
fn integrated_codes() -> &'static HashSet<String> {
    static CODES: OnceLock<HashSet<String>> = OnceLock::new();
    CODES.get_or_init(|| {
        let seed: Value = serde_json::from_str(include_str!("builtin_service_codes.json"))
            .expect("checked built-in Service seed");
        seed["services"]
            .as_array()
            .expect("built-in Services")
            .iter()
            .map(|row| {
                row["code"]
                    .as_str()
                    .expect("built-in Service code")
                    .to_owned()
            })
            .collect()
    })
}

/// Borrow the bundled identifiers directly in SQL array bindings.
pub(super) fn integrated_list() -> &'static [&'static str] {
    static LIST: OnceLock<Vec<&'static str>> = OnceLock::new();
    LIST.get_or_init(|| integrated_codes().iter().map(String::as_str).collect())
}

pub(super) fn connection_schema(value: &Value) -> Result<Value, &'static str> {
    let mut params = Map::new();
    if let Some(source) = value["params"].as_object() {
        for (name, value) in source {
            let mut field = merge_defaults(
                json!({
                    "type": "string", "widget": "", "required": true, "default": "",
                    "description": "", "order": null, "label": "", "builtin": false, "options": [],
                }),
                value,
            );
            field["required"] = json!(flag(&field["required"], true));
            field["builtin"] = json!(flag(&field["builtin"], false));
            if !field["order"].is_null() {
                field["order"] = integer(&field["order"], 0)?;
            }
            if let Some(options) = field["options"].as_array_mut() {
                for option in options {
                    *option = merge_defaults(json!({"value": "", "label": ""}), option);
                }
            }
            params.insert(name.to_owned(), field);
        }
    }
    Ok(json!({ "params": params }))
}

pub(super) fn metadata(value: &Value) -> Result<Value, &'static str> {
    if value.is_null() {
        return Ok(Value::Null);
    }
    let mut result = merge_defaults(
        json!({
            "version": "", "format_version": 1, "minimum_galaris_version": "0.1.0",
            "summary": {}, "documentation": "", "icon_credit": "",
            "plugin_code": null, "plugin_version": null,
        }),
        value,
    );
    result["format_version"] = integer(&result["format_version"], 1)?;
    Ok(result)
}

pub(super) fn rest(value: &Value) -> Result<Value, &'static str> {
    let mut result = merge_defaults(
        json!({
            "base_url": "", "auth": {}, "header_params": {}, "timeout": 60,
            "max_response_bytes": 2_097_152, "effect_receipt": null,
        }),
        value,
    );
    result["auth"] = merge_defaults(
        json!({
            "type": "none", "param": "api_token", "header_name": "X-API-Key", "query_name": "api_key",
            "login_param": "login", "password_param": "password",
        }),
        &result["auth"],
    );
    result["timeout"] = integer(&result["timeout"], 60)?;
    result["max_response_bytes"] = integer(&result["max_response_bytes"], 2_097_152)?;
    Ok(result)
}

pub(super) fn mcp(value: &Value) -> Result<Value, &'static str> {
    let mut result = merge_defaults(
        json!({
            "type": "", "url": null, "command": null, "args": [], "env": {}, "headers": {},
            "auth": {}, "timeout": 120,
        }),
        value,
    );
    result["auth"] = merge_defaults(
        json!({
            "type": "none", "header_name": "Authorization", "param": null,
            "login_param": "login", "password_param": "password", "token_static": null,
            "url_param": null,
        }),
        &result["auth"],
    );
    result["timeout"] = integer(&result["timeout"], 120)?;
    Ok(result)
}
