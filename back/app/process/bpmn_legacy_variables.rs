//! Admission for the Galaris v2 extension's ordinary typed variables.
//!
//! Runtime values and resource-aware types still belong to the shared Data
//! codec. This migration projection never instantiates a value or
//! reserializes the authoritative BPMN.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use super::trim_legacy;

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

pub(in crate::app::process) fn accepts_event_payload(value: &Value) -> bool {
    super::call_profile::envelope(value) && crate::app::process::execution_plan::plain_data(value)
}

pub(super) struct Registry(BTreeMap<String, Kind>);

impl Registry {
    pub(super) fn validated(variables: &[Variable]) -> Option<Self> {
        let mut registry = BTreeMap::new();
        for variable in variables {
            let name = &variable.name;
            if name.is_empty()
                || trim_legacy(name) != name
                || registry.insert(name.clone(), variable.kind).is_some()
            {
                return None;
            }
            if !super::call_profile::declarations(&[serde_json::to_value(variable).ok()?]) {
                return None;
            }
            if variable.default.as_ref().is_some_and(|value| {
                !matches!(variable.kind, Kind::File | Kind::Document)
                    && !crate::app::process::execution_plan::plain_data(value)
            }) {
                return None;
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
