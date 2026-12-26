//! Admission for the Galaris v2 extension's ordinary typed variables.
//!
//! Runtime values and resource-aware types still belong to the shared Data
//! codec. This bounded migration projection never instantiates a value or
//! reserializes the authoritative BPMN.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use super::{MAX_EXACT_INTEGER, timers, trim_legacy};

#[derive(Clone, Copy, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    #[serde(rename = "int")]
    Integer,
    Float,
    String,
    Bool,
    Array,
    Object,
    Date,
    Datetime,
    #[serde(rename = "File")]
    File,
    #[serde(rename = "Document")]
    Document,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Variable {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(rename = "type")]
    kind: Kind,
    nullable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    mime_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    document_format: Option<String>,
    #[serde(
        default,
        deserialize_with = "declared_default",
        skip_serializing_if = "Option::is_none"
    )]
    default: Option<Value>,
}

fn declared_default<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    if value.is_null() {
        return Err(serde::de::Error::custom(
            "a declared default requires a typed envelope",
        ));
    }
    Ok(Some(value))
}

fn safe_integer(value: &Value) -> bool {
    value
        .as_i64()
        .is_some_and(|number| number.unsigned_abs() <= MAX_EXACT_INTEGER)
}

pub(in crate::app::process) fn accepts_event_payload(value: &Value) -> bool {
    fn storable(value: &Value) -> bool {
        match value {
            Value::String(s) => !s.contains('\0'),
            Value::Object(o) => o.iter().all(|(k, v)| !k.contains('\0') && storable(v)),
            Value::Array(a) => a.iter().all(storable),
            _ => true,
        }
    }
    let mut remaining = 20_000;
    typed_value(value, 0, &mut remaining).is_some()
        && storable(value)
        && serde_json::to_vec(value).is_ok_and(|bytes| bytes.len() <= 2_000_000)
}

fn typed_value(value: &Value, depth: u8, remaining: &mut usize) -> Option<Kind> {
    if depth > 32 || *remaining == 0 {
        return None;
    }
    *remaining -= 1;
    let envelope = value.as_object()?;
    if envelope.len() != 2 {
        return None;
    }
    let kind = match envelope.get("type")?.as_str()? {
        "int" => Kind::Integer,
        "float" => Kind::Float,
        "string" => Kind::String,
        "bool" => Kind::Bool,
        "array" => Kind::Array,
        "object" => Kind::Object,
        "datetime" => Kind::Datetime,
        _ => return None,
    };
    let raw = envelope.get("value")?;
    if raw.is_null() {
        return Some(kind);
    }
    let valid = match kind {
        Kind::Integer => safe_integer(raw),
        Kind::Float => safe_integer(raw) || raw.as_number().is_some_and(|number| number.is_f64()),
        Kind::String => raw.is_string(),
        Kind::Bool => raw.is_boolean(),
        Kind::Datetime => raw.as_str().is_some_and(timers::data_datetime),
        // These declarations use the shared Process validator below.
        Kind::Date | Kind::File | Kind::Document => false,
        Kind::Array => raw
            .as_array()?
            .iter()
            .all(|item| typed_value(item, depth + 1, remaining).is_some()),
        Kind::Object => raw
            .as_object()?
            .values()
            .all(|field| typed_value(field, depth + 1, remaining).is_some()),
    };
    valid.then_some(kind)
}

pub(super) struct Registry(BTreeMap<String, Kind>);

impl Registry {
    pub(super) fn validated(variables: &[Variable]) -> Option<Self> {
        if variables.len() > 500 {
            return None;
        }
        let mut registry = BTreeMap::new();
        for variable in variables {
            let name = &variable.name;
            if name.is_empty()
                || name.chars().count() > 200
                || trim_legacy(name) != name
                || variable
                    .label
                    .as_ref()
                    .is_some_and(|value| value.chars().count() > 200)
                || variable
                    .description
                    .as_ref()
                    .is_some_and(|value| value.chars().count() > 4000)
                || registry.insert(name.clone(), variable.kind).is_some()
            {
                return None;
            }
            if matches!(variable.kind, Kind::Date | Kind::File | Kind::Document) {
                if !super::call_profile::declarations(&[serde_json::to_value(variable).ok()?]) {
                    return None;
                }
            } else if variable.mime_type.is_some() || variable.document_format.is_some() {
                return None;
            } else if let Some(default) = &variable.default {
                // Conservative below the owner's 2 MB envelope after JSON
                // formatting. The compact and node/depth ceilings are both
                // independent of the total XML admission ceiling.
                let mut remaining = 20_000;
                if serde_json::to_string(default).ok()?.len() > 500_000
                    || typed_value(default, 0, &mut remaining)? != variable.kind
                    || default.get("value")?.is_null() && !variable.nullable
                {
                    return None;
                }
            }
        }
        Some(Self(registry))
    }

    pub(super) fn selects(&self, names: &[String]) -> bool {
        let mut unique = HashSet::new();
        names
            .iter()
            .all(|name| self.0.contains_key(name) && unique.insert(name))
    }

    pub(super) fn is_integer(&self, name: &str) -> bool {
        self.0.get(name) == Some(&Kind::Integer)
    }

    pub(super) fn is_string(&self, name: &str) -> bool {
        self.0.get(name) == Some(&Kind::String)
    }

    pub(super) fn is_datetime(&self, name: &str) -> bool {
        self.0.get(name) == Some(&Kind::Datetime)
    }

    pub(super) fn is_array(&self, name: &str) -> Option<bool> {
        self.0.get(name).map(|kind| *kind == Kind::Array)
    }
}
