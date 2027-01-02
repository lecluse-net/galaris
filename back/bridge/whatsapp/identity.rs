use std::collections::BTreeMap;
use serde_json::Value;
pub fn identifier(raw: &Value) -> Option<String> {
    match raw {
        Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
        Value::Number(n) => n.as_u64().map(|value| value.to_string()),
        _ => None,
    }
}

pub fn scoped_id(raw: &str) -> bool {
    let Some((country, value)) = raw.split_once('.') else {
        return false;
    };
    let id = value.strip_prefix("ENT.").unwrap_or(value);
    country.len() == 2
        && country.bytes().all(|c| c.is_ascii_alphabetic())
        && !id.is_empty()
        && id.bytes().all(|c| c.is_ascii_alphanumeric())
}

pub fn address(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if scoped_id(raw) {
        return Some(raw.to_owned());
    }
    // A provider-scoped user ID must never collapse to a different user's
    // phone number when matching the configured list or the delivery proof.
    if raw.chars().any(|c| c.is_alphabetic()) {
        return None;
    }
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    (!digits.is_empty()).then_some(digits)
}

pub fn peer(number: &Value, scoped: &Value) -> Option<String> {
    if let Some(raw) = identifier(number) {
        address(&raw)
    } else {
        scoped.as_str().filter(|s| scoped_id(s)).map(str::to_owned)
    }
}

pub fn contacts(value: &Value) -> BTreeMap<String, &str> {
    value["contacts"].as_array().into_iter().flatten().filter_map(|item| {
        Some((peer(&item["wa_id"], &item["user_id"])?, item["profile"]["name"].as_str()?))
    }).collect()
}
