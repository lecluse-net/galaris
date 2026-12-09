use std::{borrow::Cow, collections::BTreeSet, fmt::Write, sync::LazyLock};

use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::capture::{FailureEvent, Kind};

const TRACE_MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_TRACE_DEPTH: usize = 64;

static BEARER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bBearer\s+[A-Za-z0-9._~+/=-]+").unwrap());
static UUID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-5][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}\b").unwrap()
});
static LONG_NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b\d{5,}\b").unwrap());
static HEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[0-9a-fA-F]{16,}\b").unwrap());
static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(error reference|référence d[’']erreur)\s*:\s*[0-9a-f-]{8,64}").unwrap()
});
static HTTP_STATUS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\b(?:http(?: status)?|status(?:_code)?|(?:error\s+)?code)["']?\s*[:=]?\s*["']?(401|403|429|502|503|504)\b"#).unwrap()
});
static INLINE_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?ix)\b((?:[\w-]+[-_])?(?:api[-_]?key|authorization|cookie|password|passwd|private[-_]key|token|secret)["']?\s*[:=]\s*)(?:"(?:\\.|[^"\\\r\n])*"|'(?:\\.|[^'\\\r\n])*'|[^&;,\s<>'"}\]\[]+)"#,
    )
    .unwrap()
});
static URL_CREDENTIALS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b([a-z][a-z0-9+.-]*://)[^\s/@]+:[^\s/@]+@").unwrap());

pub(super) fn clean_text(text: &str) -> String {
    let text = text.replace('\0', "");
    let redacted = BEARER.replace_all(&text, "Bearer [REDACTED]");
    let redacted = URL_CREDENTIALS.replace_all(&redacted, "${1}[REDACTED]@");
    INLINE_SECRET
        .replace_all(&redacted, "${1}[REDACTED]")
        .into_owned()
}

fn structured_category(code: &str) -> Option<&'static str> {
    Some(match code {
        "invalid_arguments" | "not_found" | "already_exists" | "unsupported" => "validation",
        "permission_denied" | "403" => "permission",
        "authentication" | "401" => "authentication",
        "timeout" | "504" => "timeout",
        "connection" | "capacity" | "provider" | "502" | "503" => "unavailable",
        "rate_limited" | "429" => "rate_limit",
        _ => return None,
    })
}

pub(super) fn category(event: &FailureEvent<'_>) -> String {
    if let Some(category) = event.category.filter(|value| !value.is_empty()) {
        return category.to_owned();
    }
    if let Some(category) = event.error_code.and_then(structured_category) {
        return category.to_owned();
    }
    let message = envelope_message(event.error_message);
    let message = REFERENCE.replace_all(&message, "");
    let message = UUID.replace_all(&message, "");
    let message = HEX.replace_all(&message, "");
    let text = format!("{} {}", event.error_type, message).to_lowercase();
    const RULES: &[(&str, &[&str])] = &[
        ("rate_limit", &["rate limit", "too many requests"]),
        (
            "authentication",
            &["unauthorized", "authentication", "invalid api key"],
        ),
        (
            "permission",
            &["forbidden", "permission", "non-public network"],
        ),
        ("timeout", &["timeout", "timed out", "deadline"]),
        (
            "validation",
            &[
                "validation",
                "valueerror",
                "resourceurierror",
                "resourcerevisionconflict",
                "richtexterror",
                "memoryconflicterror",
                "invalid argument",
                "schema",
                "retry prompt",
            ],
        ),
        (
            "model_output",
            &[
                "reasoningdegenerationerror",
                "unexpectedmodelbehavior",
                "max retries",
                "content_filter",
                "finish_reason=length",
            ],
        ),
        (
            "protocol",
            &[
                "protocol",
                "malformed",
                "decode",
                "parse",
                "stream ended before its terminal event",
            ],
        ),
        ("unavailable", &["unavailable", "connection"]),
    ];
    RULES
        .iter()
        .find_map(|&(category, needles)| {
            needles
                .iter()
                .any(|needle| text.contains(needle))
                .then_some(category)
        })
        .or_else(|| {
            HTTP_STATUS
                .captures(&text)
                .and_then(|capture| structured_category(&capture[1]))
        })
        .unwrap_or(match event.kind {
            Kind::Tool => "tool_runtime",
            Kind::Llm => "unknown",
        })
        .to_owned()
}

fn envelope_message(message: &str) -> Cow<'_, str> {
    if !message.trim_start().starts_with('{') {
        return message.into();
    }
    if let Ok(value) = serde_json::from_str::<Value>(message) {
        if value["schema"] == "galaris.tool-error/v1" {
            let error = value.get("error");
            return match error {
                Some(Value::String(text)) => text.clone().into(),
                Some(other) => other.to_string().into(),
                None => "".into(),
            };
        }
    } else if let Some(legacy) = legacy_envelope(message) {
        return legacy.into();
    }
    message.into()
}

// Historical traces can contain a Python repr, not JSON. Read only the
// top-level schema and error strings and never evaluate arbitrary literals.
fn legacy_envelope(message: &str) -> Option<String> {
    let inner = message.trim().strip_prefix('{')?.strip_suffix('}')?;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut depth = 0usize;
    let mut start = 0;
    let mut schema = None;
    let mut error = None;
    for (index, character) in inner.char_indices().chain([(inner.len(), ',')]) {
        if let Some(terminator) = quote {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == terminator {
                quote = None;
            }
            continue;
        }
        match character {
            '\'' | '"' => quote = Some(character),
            '{' | '[' | '(' => depth += 1,
            '}' | ']' | ')' => depth = depth.checked_sub(1)?,
            ',' if depth == 0 => {
                let entry = inner[start..index].trim();
                if !entry.is_empty() {
                    let (key, value) = entry.split_once(':')?;
                    match key.trim() {
                        "'schema'" | "\"schema\"" => schema = quoted_repr(value.trim()),
                        "'error'" | "\"error\"" => error = quoted_repr(value.trim()),
                        _ => {}
                    }
                }
                start = index + 1;
            }
            _ => {}
        }
    }
    (quote.is_none() && depth == 0 && schema.as_deref() == Some("galaris.tool-error/v1"))
        .then(|| error.unwrap_or_default())
}

fn quoted_repr(input: &str) -> Option<String> {
    let delimiter = input.chars().next()?.to_string();
    if !matches!(delimiter.as_str(), "'" | "\"") {
        return None;
    }
    let inner = input.strip_prefix(&delimiter)?.strip_suffix(&delimiter)?;
    let mut chars = inner.chars();
    let mut output = String::new();
    while let Some(character) = chars.next() {
        if character == '\\' {
            output.push(match chars.next()? {
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                other => other,
            });
        } else {
            output.push(character);
        }
    }
    Some(output)
}

pub(super) fn fingerprint(event: &FailureEvent<'_>, category: &str, message: &str) -> String {
    let lower = message.to_lowercase();
    let reference = REFERENCE.replace_all(&lower, "${1}: <reference>");
    let uuid = UUID.replace_all(&reference, "<uuid>");
    let hex = HEX.replace_all(&uuid, "<hex>");
    let number = LONG_NUMBER.replace_all(&hex, "<number>");
    let normalized = number
        .split(|c: char| c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}'))
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let normalized: String = normalized.chars().take(2_000).collect();
    // Field order and ASCII escaping match Python's fingerprint version 2.
    let fields = [
        ("category", category),
        ("driver", event.driver_code.unwrap_or_default()),
        ("error_code", event.error_code.unwrap_or_default()),
        ("error_type", event.error_type),
        ("kind", event.kind.as_str()),
        ("message", &normalized),
        ("model", event.model_code.unwrap_or_default()),
        ("phase", event.phase),
        ("provider", event.provider_code.unwrap_or_default()),
        ("tool", event.tool_name.unwrap_or_default()),
    ];
    let mut material = String::from("{");
    for (key, value) in fields {
        write!(&mut material, "\"{key}\":{},", ascii_json(value)).expect("write to string");
    }
    material.push_str("\"version\":2}");
    hash(material.as_bytes())
}

fn ascii_json(value: &str) -> String {
    let encoded = Value::String(value.to_owned()).to_string();
    let mut ascii = String::new();
    for unit in encoded.encode_utf16() {
        if unit < 0x7f {
            ascii.push(char::from_u32(u32::from(unit)).expect("ASCII code unit"));
        } else {
            write!(&mut ascii, "\\u{unit:04x}").expect("write to string");
        }
    }
    ascii
}

pub(super) struct Trace {
    pub payload: Value,
    pub redacted: BTreeSet<String>,
    pub truncated: Vec<String>,
    pub hash: String,
    pub bytes: i32,
}

pub(super) fn trace(payload: Map<String, Value>) -> Trace {
    let mut redacted = BTreeSet::new();
    let mut truncated = Vec::new();
    let mut payload = sanitize(
        Value::Object(payload),
        "$",
        0,
        &mut redacted,
        &mut truncated,
    );
    let mut encoded = payload.to_string();
    if encoded.len() > TRACE_MAX_BYTES {
        // JSON escaping can enlarge previews. Reserve a factor of six, the
        // longest escape for a one-byte source character, plus metadata.
        let length = (TRACE_MAX_BYTES - 1024) / 12;
        let prefix = encoded.floor_char_boundary(length);
        let suffix = encoded.ceil_char_boundary(encoded.len() - length);
        payload = json!({
            "trace_truncated": true,
            "original_byte_size": encoded.len(),
            "prefix": &encoded[..prefix],
            "suffix": &encoded[suffix..],
        });
        truncated.clear();
        truncated.push("$".into());
        payload = sort_objects(payload);
        encoded = payload.to_string();
    }
    Trace {
        payload,
        redacted,
        truncated,
        hash: hash(encoded.as_bytes()),
        bytes: encoded.len().try_into().expect("bounded trace size"),
    }
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn sanitize(
    payload: Value,
    path: &str,
    depth: usize,
    redacted: &mut BTreeSet<String>,
    truncated: &mut Vec<String>,
) -> Value {
    if depth > MAX_TRACE_DEPTH {
        truncated.push(path.to_owned());
        return Value::String("[TRUNCATED]".into());
    }
    match payload {
        Value::Object(object) => {
            let sorted: std::collections::BTreeMap<_, _> = object.into_iter().collect();
            Value::Object(
                sorted
                    .into_iter()
                    .map(|(key, value)| {
                        let key = clean_text(&key);
                        let child = format!("{path}.{key}");
                        let value = if secret_key(&key) {
                            redacted.insert(child);
                            Value::String("[REDACTED]".into())
                        } else {
                            sanitize(value, &child, depth + 1, redacted, truncated)
                        };
                        (key, value)
                    })
                    .collect(),
            )
        }
        Value::Array(values) => Value::Array(
            values
                .into_iter()
                .enumerate()
                .map(|(index, value)| {
                    sanitize(
                        value,
                        &format!("{path}[{index}]"),
                        depth + 1,
                        redacted,
                        truncated,
                    )
                })
                .collect(),
        ),
        Value::String(value) => {
            if matches!(value.trim_start().chars().next(), Some('{' | '['))
                && value.len() <= TRACE_MAX_BYTES
                && let Ok(json) = serde_json::from_str::<Value>(&value)
            {
                let marks = (redacted.len(), truncated.len());
                let clean = sanitize(json, path, depth + 1, redacted, truncated);
                if (redacted.len(), truncated.len()) != marks {
                    return Value::String(clean.to_string());
                }
                return Value::String(value);
            }
            let clean = clean_text(&value);
            if clean != value {
                redacted.insert(path.to_owned());
            }
            Value::String(clean)
        }
        value => value,
    }
}

fn secret_key(key: &str) -> bool {
    let key = key.trim().to_ascii_lowercase().replace('-', "_");
    matches!(
        key.as_str(),
        "api_key"
            | "apikey"
            | "authorization"
            | "cookie"
            | "password"
            | "passwd"
            | "private_key"
            | "secret"
            | "token"
            | "access_token"
            | "refresh_token"
    ) || ["_token", "_secret", "_api_key", "_password", "_private_key", "_authorization", "_cookie"]
        .iter().any(|suffix| key.ends_with(suffix))
}

fn sort_objects(value: Value) -> Value {
    match value {
        Value::Object(object) => {
            let keys: std::collections::BTreeMap<_, _> = object.into_iter().collect();
            Value::Object(
                keys.into_iter()
                    .map(|(key, value)| (key, sort_objects(value)))
                    .collect(),
            )
        }
        Value::Array(values) => Value::Array(values.into_iter().map(sort_objects).collect()),
        value => value,
    }
}

#[cfg(test)]
mod tests;
