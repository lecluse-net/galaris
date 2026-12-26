//! Adapt native calls to the declaration actually mounted for this caller.
//! Neither a provider-supplied schema nor the administrative inventory is an
//! execution contract. Domain validation and authorization still apply.
use serde_json::{Map, Value};

/// Only resolve a definition local to the mounted schema. Reference chains,
/// cycles without a data step and ambiguous alternatives are left untouched.
fn declared<'a>(root: &'a Value, schema: &'a Value) -> Option<&'a Value> {
    let Some(reference) = schema.get("$ref") else {
        return Some(schema);
    };
    let path = reference.as_str()?.strip_prefix('#')?;
    if !path.starts_with("/$defs/") && !path.starts_with("/definitions/") {
        return None;
    }
    if schema.as_object()?.keys().any(|key| {
        !matches!(
            key.as_str(),
            "$ref" | "description" | "title" | "default" | "examples"
        )
    }) {
        return None;
    }
    let field = root.pointer(path)?;
    field.get("$ref").is_none().then_some(field)
}

/// A nullable scalar often appears as either a type array or two alternatives.
/// Never pick a branch when the value could itself be a string, e.g. a locator.
fn unambiguous<'a>(root: &'a Value, schema: &'a Value) -> Option<&'a Value> {
    let schema = declared(root, schema)?;
    if schema.get("allOf").is_some() {
        return None;
    }
    if let Some(alternatives) = schema.get("anyOf").or_else(|| schema.get("oneOf")) {
        if schema.get("type").is_some() {
            return None;
        }
        let mut branches = alternatives
            .as_array()?
            .iter()
            .filter(|v| v["type"] != "null");
        let branch = declared(root, branches.next()?)?;
        if branches.next().is_some()
            || ["anyOf", "allOf", "oneOf"]
                .iter()
                .any(|key| branch.get(key).is_some())
        {
            return None;
        }
        return Some(branch);
    }
    Some(schema)
}

fn kind(schema: &Value) -> Option<&str> {
    match &schema["type"] {
        Value::String(kind) => Some(kind),
        Value::Array(types) => {
            let mut types = types.iter().filter(|t| *t != "null");
            let first = types.next()?.as_str()?;
            types.next().is_none().then_some(first)
        }
        _ => None,
    }
}

pub(crate) fn normalize(schema: &Value, arguments: &mut Map<String, Value>) {
    normalize_object(schema, schema, arguments)
}

fn normalize_object(root: &Value, schema: &Value, arguments: &mut Map<String, Value>) {
    let Some(fields) = schema["properties"].as_object() else {
        return;
    };
    for (key, value) in arguments {
        if let Some(field) = fields.get(key) {
            normalize_value(root, field, value);
        }
    }
}

fn normalize_value(root: &Value, schema: &Value, value: &mut Value) {
    let Some(field) = unambiguous(root, schema) else {
        return;
    };
    match value {
        Value::String(text) => {
            let text = text.trim();
            match kind(field) {
                // Parse directly, without rounding via f64 or accepting a
                // prefix, exponent, sign-only string or zero-padded code.
                Some("integer" | "number")
                    if let Ok(number) = text.parse::<i64>()
                        && number.to_string() == text =>
                {
                    *value = Value::from(number)
                }
                Some("number")
                    if text.contains('.')
                        && !text.contains(['e', 'E'])
                        && let Ok(parsed) = text.parse::<f64>()
                        && let Some(number) = serde_json::Number::from_f64(parsed)
                        && number.to_string() == text =>
                {
                    *value = Value::Number(number)
                }
                Some("boolean") if let Ok(flag) = text.parse::<bool>() => {
                    *value = Value::Bool(flag)
                }
                _ => {}
            }
        }
        Value::Object(object) => normalize_object(root, field, object),
        Value::Array(items) if let Some(item) = field.get("items") => {
            for value in items {
                normalize_value(root, item, value);
            }
        }
        _ => {}
    }
}
