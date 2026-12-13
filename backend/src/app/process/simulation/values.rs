//! Simulations manipulate typed data only. References stay opaque and are never opened.
use super::list;
use crate::app::process::bpmn_linear_compiler::call_profile;
use serde_json::{Map, Value, json};

#[cfg(test)]
mod tests;

fn select(graph: &Value, names: &[Value]) -> Vec<Value> {
    let fields = list(&graph["variables"]);
    names
        .iter()
        .filter_map(|name| fields.iter().find(|f| f["name"] == *name).cloned())
        .collect()
}

pub(super) fn declarations(graph: &Value, node: &Value) -> Vec<Value> {
    if node["kind"] == "if"
        && matches!(
            node["config"]["mode"].as_str(),
            Some("ai" | "code" | "human")
        )
    {
        return vec![json!({"name":"decision","type":"bool","nullable":false})];
    }
    select(graph, list(&node["outputs"]))
}

pub(super) fn initial(
    graph: &Value,
    entry: &Value,
    supplied: &Value,
    ordinary: bool,
) -> Result<Value, String> {
    let ports = if graph["io_specification"].is_null() {
        list(&entry["inputs"]).to_vec()
    } else {
        list(&graph["io_specification"]["inputs"])
            .iter()
            .map(|p| p["name"].clone())
            .collect()
    };
    let mut values = patch(&select(graph, &ports), supplied, "process.input", ordinary)?;
    for field in list(&graph["variables"]) {
        if let (Some(name), Some(default)) = (field["name"].as_str(), field.get("default"))
            && values.get(name).is_none()
        {
            values[name] = default.clone();
        }
    }
    validate(&values, "process.input", false)?;
    let missing: Vec<_> = ports
        .iter()
        .filter_map(Value::as_str)
        .filter(|name| values.get(*name).is_none())
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "process.input: missing selected process inputs: {}",
            missing.join(", ")
        ));
    }
    Ok(values)
}

pub(super) fn patch(
    declarations: &[Value],
    raw: &Value,
    path: &str,
    ordinary: bool,
) -> Result<Value, String> {
    let fields = raw
        .as_object()
        .ok_or_else(|| format!("{path}: expected an object of named values"))?;
    // Editor comparison cases can name fields available in only one revision.
    if !ordinary
        && let Some(name) = fields
            .keys()
            .find(|name| !declarations.iter().any(|d| d["name"] == name.as_str()))
    {
        return Err(format!("{path}: undeclared variable {name}"));
    }
    let mut result = json!({});
    let mut remaining = 20_000;
    for field in declarations {
        let name = field["name"].as_str().ok_or("Invalid variable name")?;
        let Some(value) = fields.get(name) else {
            continue;
        };
        let kind = field["type"].as_str().ok_or("Invalid variable type")?;
        let location = format!("{path}.{name}");
        let typed = if ordinary {
            wrap(value, Some(kind), 0, &mut remaining)?
        } else {
            value.clone()
        };
        if !typed.is_object() {
            return Err(format!(
                "{location}: expected a typed {{type, value}} envelope"
            ));
        }
        if typed
            .as_object()
            .is_none_or(|o| o.len() != 2 || !o.contains_key("type") || !o.contains_key("value"))
        {
            return Err(format!(
                "{location}: an envelope requires exactly type and value"
            ));
        }
        if typed["type"] != kind {
            return Err(format!("{location}: expected type {kind}"));
        }
        if typed["value"].is_null() && field["nullable"] != true {
            return Err(format!("{location}: null is not allowed"));
        }
        if let (Some(format), Some(uri)) =
            (field["document_format"].as_str(), typed["value"].as_str())
            && (format == "data") != uri.starts_with("data://")
        {
            return Err(format!("{location}: expected a {format} document"));
        }
        result[name] = typed;
    }
    validate(&result, path, ordinary)?;
    Ok(result)
}

// Only nested JSON values are inferred. Even an object with keys "type" and
// "value" remains ordinary object data when supplied through the editor.
fn wrap(
    raw: &Value,
    declared: Option<&str>,
    depth: usize,
    remaining: &mut usize,
) -> Result<Value, String> {
    if depth > 32 || *remaining == 0 {
        return Err("value: typed values exceed the depth or item limit".into());
    }
    *remaining -= 1;
    let kind = match declared {
        Some(kind) => kind,
        None => match raw {
            Value::Null => {
                return Err(
                    "output: a nested null requires an explicit typed output mapping".into(),
                );
            }
            Value::Number(n) if n.is_f64() => "float",
            Value::Number(_) => "int",
            Value::String(_) => "string",
            Value::Bool(_) => "bool",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        },
    };
    let value = match (kind, raw) {
        ("array", Value::Array(items)) => Value::Array(
            items
                .iter()
                .map(|item| wrap(item, None, depth + 1, remaining))
                .collect::<Result<_, _>>()?,
        ),
        ("object", Value::Object(fields)) => Value::Object(
            fields
                .iter()
                .map(|(key, item)| Ok((key.clone(), wrap(item, None, depth + 1, remaining)?)))
                .collect::<Result<Map<_, _>, String>>()?,
        ),
        _ => raw.clone(),
    };
    let mut output = json!({"type":kind});
    output["value"] = value;
    Ok(output)
}

fn validate(values: &Value, path: &str, ordinary: bool) -> Result<(), String> {
    let fields = values.as_object().ok_or("Invalid variable map")?;
    let mut remaining = 20_000;
    let mut spaces = fields.len() + fields.len().saturating_sub(1);
    for (name, item) in fields {
        if !call_profile::envelope(item, 0, &mut remaining, &mut spaces) {
            let reason = match item["type"].as_str() {
                _ if remaining == 0 => "typed values exceed the depth or item limit",
                Some("int") => "int requires an exact safe integer",
                Some("float") if item["value"].is_number() => {
                    "integer representation exceeds the exact transport range"
                }
                Some("float") => "float requires a finite number",
                Some("bool") => "bool requires a JSON boolean",
                Some("string") => "string requires text",
                Some("array") if !item["value"].is_array() => "array requires a JSON array",
                Some("object") if !item["value"].is_object() => "object requires a JSON object",
                _ => "invalid typed value",
            };
            if ordinary {
                return Err(format!("value: {reason}"));
            }
            return Err(format!("{path}.{name}: {reason}"));
        }
    }
    if values.to_string().len() + spaces > 2_000_000 {
        return Err(format!("{path}: values exceed the JSON size limit"));
    }
    Ok(())
}
