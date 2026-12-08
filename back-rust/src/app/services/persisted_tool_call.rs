//! Read-only compatibility for persisted Service references.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

use serde::Deserialize;
use serde_json::{Map, Number, Value};

#[derive(Deserialize)]
struct ToolNames {
    domains: Vec<ServiceNames>,
    persisted_arguments: PersistedArguments,
}

#[derive(Deserialize)]
struct PersistedArguments {
    service_code: BTreeSet<String>,
    service_id: BTreeSet<String>,
}

#[derive(Deserialize)]
struct ServiceNames {
    names: BTreeMap<String, String>,
}

fn names() -> Result<&'static ToolNames, String> {
    static RESULT: OnceLock<Result<ToolNames, String>> = OnceLock::new();
    RESULT
        .get_or_init(|| {
            serde_json::from_str(include_str!("tool_rename_catalog.json"))
                .map_err(|error| format!("invalid compiled Service tool names: {error}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn json_numbers_equal(left: &Number, right: &Number) -> bool {
    if left == right {
        return true;
    }
    let decimal = |number: &Number| number.to_string().contains(['.', 'e', 'E']);
    match (decimal(left), decimal(right)) {
        (false, false) => {
            left.to_string() == "-0" && right.to_string() == "0"
                || right.to_string() == "-0" && left.to_string() == "0"
        }
        (true, true) => left
            .as_f64()
            .zip(right.as_f64())
            .is_some_and(|(a, b)| a == b),
        (true, false) | (false, true) => {
            let (float, integer) = if decimal(left) {
                (left, right)
            } else {
                (right, left)
            };
            float.as_f64().is_some_and(|value| {
                value.fract() == 0.0
                    && (integer.to_string() == format!("{value:.0}")
                        || value == 0.0 && matches!(integer.to_string().as_str(), "0" | "-0"))
            })
        }
    }
}

fn legacy_json_equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => json_numbers_equal(a, b),
        (Value::Bool(flag), Value::Number(number)) | (Value::Number(number), Value::Bool(flag)) => {
            json_numbers_equal(number, &Number::from(u8::from(*flag)))
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| legacy_json_equal(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter().all(|(key, value)| {
                    b.get(key)
                        .is_some_and(|other| legacy_json_equal(value, other))
                })
        }
        _ => left == right,
    }
}

/// Read a persisted tool reference. This does not resolve an account,
/// grant authority, change an argument expression or invoke the tool.
pub(crate) fn canonical_persisted_tool_call(
    name: &str,
    arguments: Option<&mut Map<String, Value>>,
) -> Result<String, String> {
    let catalogue = names()?;
    let canonical = match name.strip_prefix("tool_admin_") {
        Some(suffix) => format!("service_admin_{suffix}"),
        None => match name {
            "tools_list" => "services_list".into(),
            "agent_tool_list" => "agent_service_list".into(),
            name => name.into(),
        },
    };
    let canonical = catalogue
        .domains
        .iter()
        .find_map(|domain| domain.names.get(&canonical))
        .map_or(canonical.as_str(), String::as_str);
    let canonical = if canonical == "task_stop" {
        "task_cancel"
    } else {
        canonical
    };
    let alias = if catalogue.persisted_arguments.service_id.contains(canonical) {
        Some(("tool_id", "service_id"))
    } else if catalogue
        .persisted_arguments
        .service_code
        .contains(canonical)
    {
        Some(("tool_code", "service_code"))
    } else {
        None
    };
    if let Some((old, new)) = alias
        && let Some(arguments) = arguments.filter(|values| !values.contains_key("$expr"))
        && let Some(value) = arguments.get(old)
    {
        if arguments
            .get(new)
            .is_some_and(|current| !legacy_json_equal(current, value))
        {
            return Err("Conflicting legacy and current service references".into());
        }
        let value = arguments.remove(old).expect("checked historical argument");
        arguments.insert(new.into(), value);
    }
    Ok(canonical.into())
}
