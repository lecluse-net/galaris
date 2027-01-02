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

pub fn normalize(schema: &Value, arguments: &mut Map<String, Value>) {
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

/// Do not let a domain deserializer silently discard an effect modifier.
/// Recurse only into declared, closed objects. Provider payloads and open
/// dictionaries keep their exact user-supplied contents.
pub fn unknown_fields(schema: &Value, arguments: &Map<String, Value>) -> bool {
    unknown_object(schema, schema, arguments)
}

fn unknown_object(root: &Value, schema: &Value, arguments: &Map<String, Value>) -> bool {
    let closed =
        schema["additionalProperties"] == false && schema.get("patternProperties").is_none();
    arguments
        .iter()
        .any(|(name, value)| match schema["properties"].get(name) {
            Some(field) => unknown_value(root, field, value),
            None => closed,
        })
}

fn unknown_value(root: &Value, schema: &Value, value: &Value) -> bool {
    let Some(field) = unambiguous(root, schema)
        .or_else(|| declared(root, schema).filter(|field| field["properties"].is_object()))
    else {
        return false;
    };
    match value {
        Value::Object(object) => unknown_object(root, field, object),
        Value::Array(values) => field
            .get("items")
            .is_some_and(|item| values.iter().any(|entry| unknown_value(root, item, entry))),
        _ => false,
    }
}

/// Explain a rejection using only declaration keys and constraints. Never
/// interpolate argument values, unknown keys or a validator's raw error.
/// This is advice after rejection, not an extra gate on a successful call.
pub fn issue(schema: &Value, arguments: &Map<String, Value>) -> Option<String> {
    object_issue(schema, schema, arguments, "")
}

fn object_issue(
    root: &Value,
    schema: &Value,
    arguments: &Map<String, Value>,
    prefix: &str,
) -> Option<String> {
    let fields = schema["properties"].as_object()?;
    for key in schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if fields.contains_key(key) && !arguments.contains_key(key) {
            return Some(format!("Supply the required field {prefix}{key}."));
        }
    }
    if schema["additionalProperties"] == false
        && schema.get("patternProperties").is_none()
        && arguments.keys().any(|k| !fields.contains_key(k))
    {
        return Some(if prefix.is_empty() {
            "Remove unknown fields. Use only the parameters declared for this tool.".into()
        } else {
            format!(
                "Remove unknown fields from {}.",
                prefix.trim_end_matches('.')
            )
        });
    }
    for (name, field) in fields {
        if let Some(value) = arguments.get(name)
            && let Some(message) = value_issue(root, field, value, &format!("{prefix}{name}"))
        {
            return Some(message);
        }
    }
    None
}

fn value_issue(root: &Value, schema: &Value, value: &Value, path: &str) -> Option<String> {
    let field = unambiguous(root, schema)?;
    if value.is_null()
        && (schema
            .get("anyOf")
            .or_else(|| schema.get("oneOf"))
            .and_then(Value::as_array)
            .is_some_and(|branches| branches.iter().any(|s| s["type"] == "null"))
            || field["type"]
                .as_array()
                .is_some_and(|types| types.iter().any(|v| v == "null")))
    {
        return None;
    }
    if field["enum"]
        .as_array()
        .is_some_and(|items| !items.contains(value))
        || field.get("const").is_some_and(|expected| expected != value)
    {
        if let Some(choices) = field["enum"].as_array()
            && !choices.is_empty()
            && choices.iter().all(Value::is_number)
        {
            return Some(format!("For {path}, use one of {}.", field["enum"]));
        }
        return Some(format!(
            "Use an allowed value for {path} from the tool schema."
        ));
    }
    let expected = kind(field)?;
    let valid = match expected {
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        "string" => value.is_string(),
        _ => return None,
    };
    if !valid {
        return Some(format!("Supply {path} as a JSON {expected}."));
    }
    if let Some(number) = value.as_f64() {
        if let Some(bound) = field["exclusiveMinimum"].as_f64()
            && number <= bound
        {
            return Some(format!(
                "Supply {path} as a JSON {expected} greater than {bound}."
            ));
        }
        if let Some(bound) = field["exclusiveMaximum"].as_f64()
            && number >= bound
        {
            return Some(format!(
                "Supply {path} as a JSON {expected} less than {bound}."
            ));
        }
        let min = field["minimum"].as_f64();
        let max = field["maximum"].as_f64();
        if min.is_some_and(|v| number < v) || max.is_some_and(|v| number > v) {
            let range = match (min, max) {
                (Some(a), Some(b)) => format!("between {a} and {b} inclusive"),
                (Some(a), None) => format!("at least {a}"),
                (_, Some(b)) => format!("at most {b}"),
                _ => return None,
            };
            return Some(format!("Supply {path} as a JSON {expected} {range}."));
        }
    }
    if let Some(text) = value.as_str() {
        if let Some(min) = field["minLength"].as_u64()
            && (text.chars().count() as u64) < min
        {
            return Some(format!("Supply at least {min} characters for {path}."));
        }
        if let Some(max) = field["maxLength"].as_u64()
            && text.chars().count() as u64 > max
        {
            return Some(format!("Use at most {max} characters for {path}."));
        }
        if field["format"] == "uuid" && uuid::Uuid::parse_str(text).is_err() {
            return Some(format!(
                "Use the exact UUID for {path} from an authorized listing."
            ));
        }
    }
    if let Some(items) = value.as_array() {
        if let Some(min) = field["minItems"].as_u64()
            && (items.len() as u64) < min
        {
            return Some(format!("Supply at least {min} items for {path}."));
        }
        if let Some(max) = field["maxItems"].as_u64()
            && items.len() as u64 > max
        {
            return Some(format!("Supply at most {max} items for {path}."));
        }
        for (index, item) in items.iter().enumerate() {
            if let Some(message) =
                value_issue(root, &field["items"], item, &format!("{path}[{index}]"))
            {
                return Some(message);
            }
        }
    }
    value
        .as_object()
        .and_then(|object| object_issue(root, field, object, &format!("{path}.")))
}
