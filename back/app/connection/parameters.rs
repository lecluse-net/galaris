//! Shared parameter rules for Service defaults and per-account settings.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::params::crypto::Encryption;

pub(crate) const MANAGEMENT_SCOPE: &str = "services.management_scope";
pub(crate) const WORK_DELEGATION_SCOPE: &str = "services.work_delegation_scope";
const SECRET_MASK: &str = "********";

pub(crate) fn is_local_scope(name: &str) -> bool {
    matches!(name, MANAGEMENT_SCOPE | WORK_DELEGATION_SCOPE)
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(crate) struct GlobalParam {
    value: Option<String>,
    #[serde(default)]
    forced: bool,
}

#[derive(Deserialize)]
pub(crate) struct GlobalUpdate {
    pub(crate) value: Option<String>,
    #[serde(default)]
    pub(crate) forced: bool,
    #[serde(default)]
    pub(crate) clear: bool,
}

#[derive(Serialize)]
#[cfg(test)]
pub(crate) struct PublicGlobalParam {
    value: Option<String>,
    configured: bool,
    secret: bool,
    forced: bool,
}

pub(crate) type GlobalParams = BTreeMap<String, GlobalParam>;
pub(crate) type LocalParams = BTreeMap<String, Option<String>>;

fn definitions(schema: &Value) -> Option<&serde_json::Map<String, Value>> {
    schema.get("params")?.as_object()
}

pub(crate) fn definition<'a>(schema: &'a Value, name: &str) -> Option<&'a Value> {
    definitions(schema)?
        .get(name)
        .filter(|entry| entry.is_object())
}

pub(crate) fn is_password(definition: &Value) -> bool {
    definition.get("type").and_then(Value::as_str) == Some("password")
}

fn stored(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

fn looks_encrypted(value: &str) -> bool {
    // Fernet uses an authenticated version byte 0x80 followed by an 8-byte
    // timestamp. Current Fernet tokens start with this prefix.
    value.starts_with("gAAAAA")
}

fn is_encrypted(value: &str, encryption: Option<&Encryption>) -> bool {
    looks_encrypted(value) || encryption.is_some_and(|key| key.decrypt(value).is_ok())
}

fn validated<'a>(
    definition: &Value,
    raw: &'a str,
) -> Result<std::borrow::Cow<'a, str>, &'static str> {
    use std::borrow::Cow;
    let mut value = Cow::Borrowed(raw);
    match definition.get("type").and_then(Value::as_str) {
        Some("integer" | "user" | "agent") => {
            // The catalogue accepts Unicode decimal digits. Normalize them before
            // handing integer parameters to adapters that parse ASCII numbers.
            let cleaned = raw.trim();
            value = if cleaned.is_ascii() {
                Cow::Borrowed(cleaned)
            } else {
                Cow::Owned(
                    cleaned
                        .chars()
                        .map(|ch| {
                            crate::core::decimal_digit(ch)
                                .and_then(|digit| char::from_digit(digit, 10))
                                .unwrap_or(ch)
                        })
                        .collect(),
                )
            };
            let digits = value.strip_prefix(['-', '+']).unwrap_or(&value);
            if digits.is_empty()
                || !digits.split('_').all(|part| {
                    !part.is_empty() && part.bytes().all(|character| character.is_ascii_digit())
                })
            {
                return Err("An integer connection parameter is required");
            }
            if value.contains('_') {
                value.to_mut().retain(|ch| ch != '_');
            }
        }
        Some("boolean")
            if !["true", "false", "0", "1"]
                .iter()
                .any(|entry| value.eq_ignore_ascii_case(entry)) =>
        {
            return Err("A boolean connection parameter is required");
        }
        _ => {}
    }
    if let Some(options) = definition.get("options").and_then(Value::as_array)
        && !options.is_empty()
        && !options
            .iter()
            .any(|option| option.get("value").and_then(Value::as_str) == Some(value.as_ref()))
    {
        return Err("Connection parameter must be one of the fixed options");
    }
    Ok(value)
}

fn protect(
    definition: &Value,
    value: &str,
    encryption: Option<&Encryption>,
) -> Result<String, &'static str> {
    if value.is_empty() || !is_password(definition) {
        return Ok(value.to_owned());
    }
    let key = encryption.ok_or("The connection encryption key is unavailable")?;
    if key.decrypt(value).is_ok() {
        return Ok(value.to_owned());
    }
    Ok(key.encrypt(value))
}

pub(crate) fn reveal(
    definition: &Value,
    value: &str,
    encryption: Option<&Encryption>,
) -> Result<String, &'static str> {
    if !is_password(definition) {
        return Ok(value.to_owned());
    }
    let key = encryption.ok_or("The connection encryption key is unavailable")?;
    match key.decrypt(value) {
        Ok(value) => Ok(value),
        Err(_) if looks_encrypted(value) => Err("The connection secret cannot be authenticated"),
        // Historical rows can contain clear text. New writes always encrypt.
        Err(_) => Ok(value.to_owned()),
    }
}

pub(super) fn forced_global(entry: Option<&GlobalParam>) -> bool {
    entry.is_some_and(|entry| entry.forced && stored(entry.value.as_deref()).is_some())
}

/// Re-encrypting the same password produces different storage bytes. Compare
/// authenticated values here so callers receive only a change indicator.
pub(super) fn same_value(
    schema: &Value,
    name: &str,
    previous: Option<&str>,
    next: Option<&str>,
    encryption: Option<&Encryption>,
) -> bool {
    if previous == next {
        return true;
    }
    let (Some(field), Some(previous), Some(next)) =
        (definition(schema, name).filter(|field| is_password(field)), previous, next)
    else {
        return false;
    };
    matches!(
        (reveal(field, previous, encryption), reveal(field, next, encryption)),
        (Ok(previous), Ok(next)) if previous == next
    )
}

pub(crate) fn effective<'a>(
    local: Option<&'a str>,
    global: Option<&'a GlobalParam>,
) -> Option<&'a str> {
    let global_value = global.and_then(|entry| stored(entry.value.as_deref()));
    if forced_global(global) {
        global_value
    } else {
        stored(local).or(global_value)
    }
}

pub(crate) fn update_globals(
    schema: &Value,
    existing: &GlobalParams,
    updates: BTreeMap<String, GlobalUpdate>,
    encryption: Option<&Encryption>,
) -> Result<GlobalParams, &'static str> {
    let mut result = existing.clone();
    for (name, update) in updates {
        if is_local_scope(&name) {
            return Err("Scope is configured per connection only");
        }
        let definition = definition(schema, &name).ok_or("Unknown connection parameter")?;
        let previous = existing.get(&name).and_then(|entry| entry.value.as_deref());
        let value = if update.clear {
            None
        } else {
            match update.value.as_deref() {
                Some(SECRET_MASK) => {
                    Some(stored(previous).ok_or("A masked value requires an existing secret")?)
                }
                Some(value) => (!value.trim().is_empty()).then_some(value),
                None => previous,
            }
        };
        let value = value
            .map(|value| {
                let value = validated(definition, value)?;
                protect(definition, &value, encryption)
            })
            .transpose()?;
        let forced = update.forced && value.is_some();
        result.insert(name, GlobalParam { value, forced });
    }
    Ok(result)
}

/// Global updates preserve unspecified entries and represent a clear as
/// an empty assignment. A change of enforcement is a separate choice.
pub(crate) fn globals_changed(
    schema: &Value,
    previous: &GlobalParams,
    next: &GlobalParams,
    encryption: Option<&Encryption>,
) -> bool {
    next.iter().any(|(name, current)| {
        let prior = previous.get(name);
        forced_global(prior) != forced_global(Some(current))
            || !same_value(
                schema,
                name,
                prior.and_then(|entry| stored(entry.value.as_deref())),
                stored(current.value.as_deref()),
                encryption,
            )
    })
}

#[cfg(test)]
pub(crate) fn public_globals(
    schema: &Value,
    values: &GlobalParams,
    encryption: Option<&Encryption>,
) -> BTreeMap<String, PublicGlobalParam> {
    definitions(schema)
        .into_iter()
        .flatten()
        .filter_map(|(name, definition)| {
            if is_local_scope(name) {
                return None;
            }
            let entry = values.get(name);
            let value = entry.and_then(|entry| stored(entry.value.as_deref()));
            let secret = is_password(definition)
                || value.is_some_and(|value| is_encrypted(value, encryption));
            Some((
                name.clone(),
                PublicGlobalParam {
                    value: if secret {
                        None
                    } else {
                        value.map(str::to_owned)
                    },
                    configured: value.is_some(),
                    secret,
                    forced: forced_global(entry),
                },
            ))
        })
        .collect()
}

pub(crate) fn prepare_local_changes(
    schema: &Value,
    globals: &GlobalParams,
    existing: &LocalParams,
    updates: LocalParams,
    delegated: bool,
    bounded_integers: &[(&str, i64, i64)],
    encryption: Option<&Encryption>,
) -> Result<LocalParams, &'static str> {
    updates
        .into_iter()
        .map(|(name, value)| {
            if is_local_scope(&name) && !delegated {
                return Err("Scope requires explicit human global delegation");
            }
            let definition = definition(schema, &name).ok_or("Unknown connection parameter")?;
            let value = match value {
                Some(value) if !value.is_empty() => {
                    if !is_local_scope(&name) && forced_global(globals.get(&name)) {
                        return Err("Connection parameter is imposed globally");
                    }
                    let value = validated(definition, &value)?;
                    if let Some((_, min, max)) = bounded_integers
                        .iter()
                        .find(|(parameter, _, _)| *parameter == name)
                        && !value
                            .parse::<i64>()
                            .is_ok_and(|value| (*min..=*max).contains(&value))
                    {
                        return Err("Connection parameter is outside its permitted range");
                    }
                    if value == SECRET_MASK && is_password(definition) {
                        Some(
                            existing
                                .get(&name)
                                .and_then(|value| stored(value.as_deref()))
                                .ok_or("A masked value requires an existing secret")?
                                .to_owned(),
                        )
                    } else {
                        Some(protect(definition, &value, encryption)?)
                    }
                }
                empty => empty,
            };
            Ok((name, value))
        })
        .collect()
}

/// Local HTTP responses report configured secrets without returning them, even
/// if the current schema no longer declares a historical secret as a password.
pub(crate) fn public_locals(
    schema: &Value,
    values: LocalParams,
    encryption: Option<&Encryption>,
) -> (LocalParams, BTreeSet<String>) {
    let mut configured = BTreeSet::new();
    let public = values
        .into_iter()
        .map(|(name, value)| {
            let definition = definition(schema, &name);
            if definition.is_some_and(is_password)
                || value
                    .as_deref()
                    .is_some_and(|value| is_encrypted(value, encryption))
            {
                if stored(value.as_deref()).is_some() {
                    configured.insert(name.clone());
                }
                (name, None)
            } else {
                (name, value)
            }
        })
        .collect();
    (public, configured)
}

#[cfg(test)]
#[path = "tests/parameters/mod.rs"]
mod tests;
