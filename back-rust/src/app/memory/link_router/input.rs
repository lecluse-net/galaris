use super::*;
use crate::core::editorial::safe_text;
use regex::Regex;
use std::sync::LazyLock;

#[derive(Deserialize)]
pub(super) struct Link {
    pub source_item_id: Uuid,
    pub target_item_id: Uuid,
    pub relation_type: String,
    #[serde(default = "certain", deserialize_with = "confidence")]
    pub confidence: f64,
    #[serde(default, deserialize_with = "suggested")]
    pub suggested: bool,
    #[serde(default = "empty")]
    pub metadata: Value,
}

fn certain() -> f64 {
    1.0
}

// Keep the input forms accepted by ManualMemoryLinkCreate during coexistence.
fn confidence<'de, D: serde::Deserializer<'de>>(input: D) -> Result<f64, D::Error> {
    match Value::deserialize(input)? {
        Value::Bool(v) => Some(if v { 1.0 } else { 0.0 }),
        Value::Number(v) => v.as_f64(),
        Value::String(v) => v.trim().parse().ok(),
        _ => None,
    }
    .ok_or_else(|| serde::de::Error::custom("Invalid confidence"))
}

fn suggested<'de, D: serde::Deserializer<'de>>(input: D) -> Result<bool, D::Error> {
    match Value::deserialize(input)? {
        Value::Bool(v) => Some(v),
        Value::Number(v) => match v.as_f64() {
            Some(0.0) => Some(false),
            Some(1.0) => Some(true),
            _ => None,
        },
        Value::String(v) => match v.to_ascii_lowercase().as_str() {
            "1" | "y" | "yes" | "t" | "true" | "on" => Some(true),
            "0" | "n" | "no" | "f" | "false" | "off" => Some(false),
            _ => None,
        },
        _ => None,
    }
    .ok_or_else(|| serde::de::Error::custom("Invalid suggested flag"))
}

fn empty() -> Value {
    serde_json::json!({})
}

impl Link {
    pub(super) fn validate(&self) -> Result<(), ApiError> {
        if self.source_item_id == self.target_item_id
            || !(0.0..=1.0).contains(&self.confidence)
            || !self.metadata.is_object()
            || !matches!(
                self.relation_type.as_str(),
                "related_to"
                    | "supports"
                    | "contradicts"
                    | "depends_on"
                    | "precedes"
                    | "supersedes"
            )
        {
            return Err(invalid());
        }
        if !safe(&self.metadata) {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Memory metadata contains credential-like material; redact it before storing.",
            ));
        }
        Ok(())
    }
}

static SECRET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:api[_ -]?key|password|passwd|token|secret)$").unwrap());

fn placeholder(value: &Value) -> bool {
    match value {
        Value::String(s) => matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "" | "[redacted]" | "<redacted>" | "***" | "xxxxx" | "example"
        ),
        Value::Bool(v) => !*v,
        Value::Number(n) => n.as_f64() == Some(0.0),
        Value::Array(values) => values.is_empty(),
        Value::Object(entries) => entries.is_empty(),
        Value::Null => true,
    }
}

fn safe(value: &Value) -> bool {
    match value {
        Value::String(s) => !s.contains('\0') && safe_text(s),
        Value::Array(values) => values.iter().all(safe),
        Value::Object(entries) => entries.iter().all(|(key, value)| {
            !key.contains('\0')
                && (!SECRET.is_match(key.trim()) || placeholder(value))
                && safe(value)
        }),
        _ => true,
    }
}
