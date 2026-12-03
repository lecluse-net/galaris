//! Shared parsing of selections submitted by the personal and admin forms.

use serde_json::{Map, Value};

use super::{Preferences, VoiceMode};

const INTEGER_TEXT: &str = "Input should be a valid integer, unable to parse string as an integer";

pub struct ValidationIssue {
    pub field: Option<String>,
    pub kind: &'static str,
    pub message: String,
}

fn issue(field: Option<&str>, kind: &'static str, message: impl Into<String>) -> ValidationIssue {
    ValidationIssue {
        field: field.map(str::to_owned),
        kind,
        message: message.into(),
    }
}

pub fn parse_selection(object: &Map<String, Value>) -> Result<Preferences, Vec<ValidationIssue>> {
    let mut errors = Vec::new();
    let mut id = |key| match object.get(key) {
        None | Some(Value::Null) => None,
        Some(raw) => match parse_integer(raw) {
            Ok(id) if id > 0 => Some(id),
            Ok(_) => {
                errors.push(issue(
                    Some(key),
                    "greater_than",
                    "Input should be greater than 0",
                ));
                None
            }
            Err((kind, message)) => {
                errors.push(issue(Some(key), kind, message));
                None
            }
        },
    };
    let profile_id = id("profile_id");
    let voice_llm_id = id("voice_llm_id");
    let voice_mode = match object.get("voice_mode") {
        None => VoiceMode::Tts,
        Some(Value::String(mode)) if mode == "tts" => VoiceMode::Tts,
        Some(Value::String(mode)) if mode == "realtime" => VoiceMode::Realtime,
        Some(input) => {
            let msg = "Input should be 'tts' or 'realtime'";
            errors.push(issue(
                Some("voice_mode"),
                "literal_error",
                redact(msg, std::iter::once(input)),
            ));
            VoiceMode::Tts
        }
    };
    let voice_code = match object.get("voice_code") {
        None | Some(Value::Null) => None,
        Some(Value::String(code)) if code.chars().count() > 300 => {
            errors.push(issue(
                Some("voice_code"),
                "string_too_long",
                "String should have at most 300 characters",
            ));
            None
        }
        Some(Value::String(code)) if code.contains('\0') => {
            errors.push(issue(
                Some("voice_code"),
                "value_error",
                "Value error, invalid voice code",
            ));
            None
        }
        Some(Value::String(code)) => Some(code.clone()),
        Some(_) => {
            errors.push(issue(
                Some("voice_code"),
                "string_type",
                "Input should be a valid string",
            ));
            None
        }
    };
    for key in object.keys().filter(|key| {
        !matches!(
            key.as_str(),
            "profile_id" | "voice_llm_id" | "voice_mode" | "voice_code"
        )
    }) {
        errors.push(issue(
            Some(key),
            "extra_forbidden",
            "Extra inputs are not permitted",
        ));
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let mut result = Preferences {
        profile_id,
        voice_llm_id,
        voice_mode,
        voice_code,
    };
    result.normalize_voice().map_err(|error| {
        vec![issue(
            None,
            "value_error",
            redact(&format!("Value error, {error}"), object.values()),
        )]
    })?;
    Ok(result)
}

fn redact<'a>(message: &str, submitted: impl IntoIterator<Item = &'a Value>) -> String {
    fn strings<'a>(value: &'a Value, found: &mut Vec<&'a str>) {
        match value {
            Value::String(value) if !value.is_empty() => found.push(value),
            Value::Object(object) => object.values().for_each(|value| strings(value, found)),
            Value::Array(values) => values.iter().for_each(|value| strings(value, found)),
            _ => {}
        }
    }
    let mut values = Vec::new();
    for value in submitted {
        strings(value, &mut values);
    }
    values.sort_unstable_by_key(|value| std::cmp::Reverse(value.chars().count()));
    values.dedup();
    values
        .into_iter()
        .fold(message.to_owned(), |message, value| {
            message.replace(value, "<redacted>")
        })
}

pub fn parse_integer(value: &Value) -> Result<i64, (&'static str, &'static str)> {
    fn from_ascii(value: &str) -> Option<i64> {
        let value = value.trim();
        let digits = match value.split_once('.') {
            Some((head, fractional))
                if !fractional.is_empty() && fractional.bytes().all(|c| c == b'0') =>
            {
                head
            }
            Some(_) => return None,
            None => value,
        };
        let bytes = digits.as_bytes();
        if bytes.iter().enumerate().any(|(i, c)| {
            *c == b'_'
                && (i == 0
                    || !bytes[i - 1].is_ascii_digit()
                    || !bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
        }) {
            return None;
        }
        digits
            .replace('_', "")
            .parse()
            .or_else(|error: std::num::ParseIntError| match error.kind() {
                std::num::IntErrorKind::PosOverflow => Ok(i64::MAX),
                std::num::IntErrorKind::NegOverflow => Ok(i64::MIN),
                _ => Err(error),
            })
            .ok()
    }
    match value {
        Value::Bool(value) => Ok(i64::from(*value)),
        Value::String(value) => from_ascii(value).ok_or(("int_parsing", INTEGER_TEXT)),
        Value::Number(number) => {
            if let Some(value) = number.as_i64().or_else(|| from_ascii(&number.to_string())) {
                return Ok(value);
            }
            let float = number
                .as_f64()
                .ok_or(("finite_number", "Input should be a finite number"))?;
            if float.fract() != 0.0 {
                return Err((
                    "int_from_float",
                    "Input should be a valid integer, got a number with a fractional part",
                ));
            }
            Ok(float as i64)
        }
        _ => Err(("int_type", "Input should be a valid integer")),
    }
}
