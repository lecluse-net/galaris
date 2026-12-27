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
mod tests {
    use super::super::scalar_reply;
    use super::*;

    #[test]
    fn process_inputs_preserve_dates_and_structured_data_without_nested_references() {
        let date = json!({"name":"day","type":"date","nullable":false});
        assert!(scalar_reply(&date, &json!("2024-02-29"), false).is_some());
        assert!(scalar_reply(&date, &json!("2026-02-29"), false).is_none());
        let items = json!({"name":"items","type":"array","nullable":false});
        let raw = json!([{"active":false,"quantity":0,"price":1.5}, [], "item"]);
        let value = scalar_reply(&items, &raw, false).unwrap();
        assert_eq!(plain(&value), Some(raw));
        assert_eq!(scalar_reply(&items, &value, true), Some(value));
        let nested = |item: Value| json!({"type":"array","value":[item]});
        assert!(scalar_reply(&items, &nested(json!({"type":"date","value":null})), true).is_some());
        let large = nested(json!({"type":"int","value":9_007_199_254_740_993_u64}));
        assert_eq!(scalar_reply(&items, &large, true), Some(large));
        for invalid in [
            json!({"type":"File","value":"file://00000000-0000-4000-8000-000000000001"}),
            json!({"type":"string","value":"invalid\0text"}),
            json!({"type":"int","value":1.5}),
        ] {
            assert!(scalar_reply(&items, &nested(invalid), true).is_none());
        }
    }
}
