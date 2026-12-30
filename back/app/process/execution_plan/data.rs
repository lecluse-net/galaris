//! Convert plain JSON at the boundary, keeping typed values in the dossier,
//! launch snapshot and execution history. A nested object is never authority
//! to access a resource, even if a model supplies a resource-shaped envelope.
use super::{Kind, Value, json};
use crate::app::process::bpmn_linear_compiler::call_profile;

pub(super) fn valid(kind: Kind, raw: &Value) -> bool {
    let value = json!({"type":kind.code(),"value":raw});
    call_profile::envelope(&value) && plain_data(&value)
}

pub(in crate::app::process) fn plain_data(value: &Value) -> bool {
    let raw = &value["value"];
    match value["type"].as_str() {
        Some("string") => raw.as_str().is_none_or(|s| !s.contains('\0')),
        Some("array") => raw
            .as_array()
            .is_none_or(|items| items.iter().all(plain_data)),
        Some("object") => raw.as_object().is_none_or(|fields| {
            fields
                .iter()
                .all(|(name, item)| !name.contains('\0') && plain_data(item))
        }),
        Some("int" | "float" | "bool" | "date" | "datetime") => true,
        _ => false,
    }
}

fn inferred(raw: &Value) -> Option<Value> {
    let kind = match raw {
        Value::Bool(_) => Kind::Bool,
        Value::Number(number) if number.is_f64() => Kind::Float,
        Value::Number(_) => Kind::Integer,
        Value::String(_) => Kind::String,
        Value::Array(_) => Kind::Array,
        Value::Object(_) => Kind::Object,
        // A null within a collection has no declared type. Require an
        // explicit typed value to preserve its meaning.
        Value::Null => return None,
    };
    pack(kind, raw)
}

pub(super) fn pack(kind: Kind, value: &Value) -> Option<Value> {
    let raw = match (kind, value) {
        (Kind::Array, Value::Array(items)) => {
            Value::Array(items.iter().map(inferred).collect::<Option<_>>()?)
        }
        (Kind::Object, Value::Object(fields)) => Value::Object(
            fields
                .iter()
                .map(|(name, v)| Some((name.clone(), inferred(v)?)))
                .collect::<Option<_>>()?,
        ),
        _ => value.clone(),
    };
    Some(json!({"type":kind.code(),"value":raw}))
}

/// Values given to a calculation or an agent should have the same shape as
/// those supplied by a caller using ordinary JSON.
pub(in crate::app::process) fn plain(value: &Value) -> Option<Value> {
    let raw = value.get("value")?;
    Some(match raw {
        Value::Array(items) => Value::Array(items.iter().map(plain).collect::<Option<_>>()?),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(name, v)| Some((name.clone(), plain(v)?)))
                .collect::<Option<_>>()?,
        ),
        _ => raw.clone(),
    })
}

#[cfg(test)]
#[path = "../tests/execution_plan/data/mod.rs"]
mod tests;
