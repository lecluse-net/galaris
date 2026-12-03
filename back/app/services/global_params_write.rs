//! Write planning for inherited Service values, separate from the public projection.

use std::collections::BTreeMap;

use galaris_database::{Error, Postgres, Row, Transaction, query};
use galaris_params::ParameterEncryption;
use serde::{Deserialize, Deserializer, de};
use serde_json::{Map, Value, json};
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

use super::management_read::{
    COLUMNS, effective_parameter_schema, field, global_params, sealed_value,
};
use super::standard_dbadmin::MANAGEMENT;

const SECRET_MASK: &str = "********";
const LIMIT_BYTES: usize = 65_536;
const MAX_INTEGER_DIGITS: usize = 4_300;

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Replacement {
    params: BTreeMap<String, ParameterUpdate>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ParameterUpdate {
    value: Option<String>,
    #[serde(deserialize_with = "boolean_flag")]
    forced: bool,
    #[serde(deserialize_with = "boolean_flag")]
    clear: bool,
}

fn boolean_flag<'de, D: Deserializer<'de>>(input: D) -> Result<bool, D::Error> {
    match Value::deserialize(input)? {
        Value::Bool(value) => Ok(value),
        Value::Number(value) if value.as_f64() == Some(0.0) => Ok(false),
        Value::Number(value) if value.as_f64() == Some(1.0) => Ok(true),
        Value::String(value) => match value.to_ascii_lowercase().as_str() {
            "1" | "on" | "t" | "true" | "y" | "yes" => Ok(true),
            "0" | "off" | "f" | "false" | "n" | "no" => Ok(false),
            _ => Err(de::Error::custom("a boolean flag is required")),
        },
        _ => Err(de::Error::custom("a boolean flag is required")),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Rejection {
    SystemReadOnly,
    ManagementScope,
    UnknownParameters(Vec<String>),
    NoPreviousSecret,
    InvalidValue(&'static str),
    EncryptionUnavailable,
}

pub enum Outcome {
    Saved(Value),
    Rejected(Rejection),
}

/// Apply only after the composition has acquired the Service administration
/// fence and reauthorized its caller on this exact transaction.
pub async fn write_locked(
    transaction: &mut Transaction<'_, Postgres>,
    id: i32,
    replacement: Replacement,
    encryption: Option<&ParameterEncryption>,
) -> Result<Outcome, Error> {
    let row = query(&format!("{COLUMNS} WHERE id=$1"))
        .bind(id)
        .fetch_one(&mut **transaction)
        .await?;
    let can_disable: bool = row.try_get("can_disable")?;
    if !can_disable {
        return Ok(Outcome::Rejected(Rejection::SystemReadOnly));
    }
    let schema = effective_parameter_schema(&row)?;
    let definitions = schema["params"]
        .as_object()
        .ok_or_else(|| Error::Protocol("Invalid persisted Service parameter definitions".into()))?;
    let saved = field(&row, "global_params")?;
    let blank = Map::new();
    let current = if saved.is_null() {
        &blank
    } else {
        saved
            .as_object()
            .ok_or_else(|| Error::Protocol("Invalid persisted Service global parameters".into()))?
    };
    let next = match project_replacement(definitions, current, replacement, encryption) {
        Ok(next) => Value::Object(next),
        Err(reason) => return Ok(Outcome::Rejected(reason)),
    };
    query(
        "UPDATE public.services SET global_params=$2, updated_at=clock_timestamp()
        WHERE id=$1 AND global_params IS DISTINCT FROM $2",
    )
    .bind(id)
    .bind(&next)
    .execute(&mut **transaction)
    .await?;
    Ok(Outcome::Saved(
        json!({"service_id": id, "params": global_params(&schema, &next)}),
    ))
}

fn is_empty(value: &str) -> bool {
    value
        .trim_matches(|character: char| {
            character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character)
        })
        .is_empty()
}

fn integer(value: &str) -> bool {
    let value = value.trim();
    let value = value.strip_prefix(['+', '-']).unwrap_or(value);
    let mut digits = 0;
    for group in value.split('_') {
        if group.is_empty() {
            return false;
        }
        for character in group.chars() {
            if character.general_category() != GeneralCategory::DecimalNumber {
                return false;
            }
            digits += 1;
            if digits > MAX_INTEGER_DIGITS {
                return false;
            }
        }
    }
    true
}

fn validate(definition: &Value, value: &str) -> Result<(), Rejection> {
    if value.len() > LIMIT_BYTES {
        return Err(Rejection::InvalidValue(
            "Connection parameter exceeds the size limit",
        ));
    }
    match definition["type"].as_str() {
        Some("integer" | "user" | "agent") if !integer(value) => {
            return Err(Rejection::InvalidValue(
                "An integer connection parameter is required",
            ));
        }
        Some("boolean")
            if !matches!(
                value.to_ascii_lowercase().as_str(),
                "true" | "false" | "0" | "1"
            ) =>
        {
            return Err(Rejection::InvalidValue(
                "A boolean connection parameter is required",
            ));
        }
        _ => {}
    }
    if let Some(options) = definition["options"].as_array()
        && !options.is_empty()
        && !options.iter().any(|option| option["value"] == value)
    {
        return Err(Rejection::InvalidValue(
            "Connection parameter must be one of the fixed options",
        ));
    }
    Ok(())
}

fn next_entry(
    definition: &Value,
    previous: &Value,
    update: ParameterUpdate,
    encryption: Option<&ParameterEncryption>,
) -> Result<Value, Rejection> {
    let previous = previous["value"].as_str();
    let supplied = update.value.as_deref();
    let (value, retained) = if update.clear {
        (None, false)
    } else {
        match supplied {
            None => (previous, true),
            Some(SECRET_MASK) => (
                Some(
                    previous
                        .filter(|previous| !previous.is_empty())
                        .ok_or(Rejection::NoPreviousSecret)?,
                ),
                true,
            ),
            Some(value) => (Some(value).filter(|value| !is_empty(value)), false),
        }
    };
    let value = value
        .map(|value| -> Result<String, Rejection> {
            validate(definition, value)?;
            if definition["type"] != "password"
                || value.is_empty()
                || retained && sealed_value(value)
            {
                return Ok(value.to_owned());
            }
            // Persist an explicit credential as ciphertext. For either an
            // already authenticated token or an untouched historical token,
            // keep the exact saved bytes rather than rotating it during edits.
            let encryption = encryption.ok_or(Rejection::EncryptionUnavailable)?;
            Ok(encryption
                .seal_legacy_credential(value)
                .unwrap_or_else(|| value.to_owned()))
        })
        .transpose()?;
    Ok(json!({"forced": update.forced && value.is_some(), "value": value}))
}

fn project_replacement(
    definitions: &Map<String, Value>,
    current: &Map<String, Value>,
    replacement: Replacement,
    encryption: Option<&ParameterEncryption>,
) -> Result<Map<String, Value>, Rejection> {
    if replacement.params.contains_key(MANAGEMENT) {
        return Err(Rejection::ManagementScope);
    }
    let unknown: Vec<_> = replacement
        .params
        .keys()
        .filter(|name| !definitions.contains_key(*name))
        .cloned()
        .collect();
    if !unknown.is_empty() {
        return Err(Rejection::UnknownParameters(unknown));
    }

    let mut next = current.clone();
    for (name, update) in replacement.params {
        let previous = current.get(&name).unwrap_or(&Value::Null);
        let entry = next_entry(&definitions[&name], previous, update, encryption)?;
        next.insert(name, entry);
    }
    Ok(next)
}
