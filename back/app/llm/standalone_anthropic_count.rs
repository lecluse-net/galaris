//! Estimate the historical Anthropic preflight without a transport, tokenizer
//! dependency, or billing authority. Blocks are counted, never executed.

use std::borrow::Cow;

use serde_json::{Number, Value};

type Checked<T> = Result<T, &'static str>;

pub struct MessagesEstimate {
    pub model: String,
    pub input_tokens: usize,
}

// Quarter tokens keep the Python heuristic exact without floating rounding.
fn weight(value: &str) -> usize {
    value
        .chars()
        .map(|c| match c as u32 {
            0x3400..=0x4dbf
            | 0x4e00..=0x9fff
            | 0xf900..=0xfaff
            | 0x3040..=0x30ff
            | 0xac00..=0xd7af => 4,
            _ => 1,
        })
        .sum()
}

fn tokens(value: &str) -> usize {
    weight(value).div_ceil(4)
}

fn scalar(number: &Number, json: bool) -> String {
    let raw = number.to_string();
    if !raw.contains(['.', 'e', 'E']) {
        return if raw == "-0" { "0".into() } else { raw };
    }
    let Some(value) = number.as_f64().or_else(|| raw.parse().ok()) else {
        return raw;
    };
    if value.is_infinite() {
        let word = if json { "Infinity" } else { "inf" };
        return if value.is_sign_negative() {
            format!("-{word}")
        } else {
            word.into()
        };
    }
    let scientific = format!("{value:e}");
    if let Some((mantissa, exponent)) = scientific.split_once('e')
        && let Ok(exponent) = exponent.parse::<i32>()
        && !(-4..16).contains(&exponent)
    {
        return format!(
            "{mantissa}e{}{:02}",
            if exponent < 0 { '-' } else { '+' },
            exponent.unsigned_abs()
        );
    }
    let mut rendered = value.to_string();
    if !rendered.contains('.') {
        rendered.push_str(".0");
    }
    rendered
}

fn quote_python(value: &str) -> String {
    use std::fmt::Write as _;
    let quote = if value.contains('\'') && !value.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut encoded = String::new();
    encoded.push(quote);
    for c in value.chars() {
        match c {
            '\n' => encoded.push_str("\\n"),
            '\r' => encoded.push_str("\\r"),
            '\t' => encoded.push_str("\\t"),
            c if c == '\\' || c == quote => {
                encoded.push('\\');
                encoded.push(c);
            }
            c if c.is_control() => {
                let _ = write!(encoded, "\\x{:02x}", c as u32);
            }
            c => encoded.push(c),
        }
    }
    encoded.push(quote);
    encoded
}

fn encode(value: &Value, json: bool) -> String {
    let comma = if json { "," } else { ", " };
    let colon = if json { ":" } else { ": " };
    let quote = |value: &str| {
        if json {
            serde_json::to_string(value).unwrap_or_default()
        } else {
            quote_python(value)
        }
    };
    match value {
        Value::Null => if json { "null" } else { "None" }.into(),
        Value::Bool(true) => if json { "true" } else { "True" }.into(),
        Value::Bool(false) => if json { "false" } else { "False" }.into(),
        Value::Number(number) => scalar(number, json),
        Value::String(value) => quote(value),
        Value::Array(values) => format!(
            "[{}]",
            values
                .iter()
                .map(|value| encode(value, json))
                .collect::<Vec<_>>()
                .join(comma)
        ),
        Value::Object(values) => format!(
            "{{{}}}",
            values
                .iter()
                .map(|(key, value)| { format!("{}{colon}{}", quote(key), encode(value, json)) })
                .collect::<Vec<_>>()
                .join(comma)
        ),
    }
}

fn as_text(value: &Value) -> Cow<'_, str> {
    match value {
        Value::String(text) => Cow::Borrowed(text),
        other => Cow::Owned(encode(other, false)),
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
    }
}

fn raw_text(value: &Value) -> Cow<'_, str> {
    if value.is_object() {
        let text = &value["text"];
        if value["type"] != "text" || !truthy(text) {
            return Cow::Borrowed("");
        }
        as_text(text)
    } else {
        as_text(value)
    }
}

fn boolean(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(flag) => Some(*flag),
        Value::Number(number) if number.as_f64() == Some(0.0) => Some(false),
        Value::Number(number) if number.as_f64() == Some(1.0) => Some(true),
        Value::String(text) => match text.to_ascii_lowercase().as_str() {
            "1" | "true" | "t" | "yes" | "y" | "on" => Some(true),
            "0" | "false" | "f" | "no" | "n" | "off" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn fields_are_strings(value: &Value, fields: &[&str]) -> bool {
    fields
        .iter()
        .all(|field| value.get(field).is_none_or(Value::is_string))
}

struct Block<'a> {
    kind: &'a str,
    text: Cow<'a, str>,
    raw: &'a Value,
    is_error: bool,
}

fn text_block(value: &Value) -> Block<'_> {
    Block {
        kind: "text",
        text: as_text(value),
        raw: &Value::Null,
        is_error: false,
    }
}

fn typed_block(value: &Value) -> Checked<Block<'_>> {
    if !value.is_object() {
        return Ok(text_block(value));
    }
    let source = &value["source"];
    if !fields_are_strings(value, &["type", "text", "name", "id", "tool_use_id"])
        || value.get("input").is_some_and(|field| !field.is_object())
        || value
            .get("extra_fields")
            .is_some_and(|field| !field.is_object())
        || (!source.is_null()
            && (!source.is_object()
                || !fields_are_strings(source, &["type", "media_type", "data"])))
    {
        return Err("Invalid Anthropic content block.");
    }
    let is_error = match value.get("is_error") {
        None => false,
        Some(value) => boolean(value).ok_or("Invalid Anthropic tool-error flag.")?,
    };
    Ok(Block {
        kind: value["type"].as_str().unwrap_or_default(),
        text: Cow::Borrowed(value["text"].as_str().unwrap_or_default()),
        raw: value,
        is_error,
    })
}

fn blocks(content: &Value) -> Checked<Vec<Block<'_>>> {
    if let Some(entries) = content.as_array() {
        entries.iter().map(typed_block).collect()
    } else if content.is_null() {
        Ok(Vec::new())
    } else {
        Ok(vec![text_block(content)])
    }
}

fn visible<'a>(blocks: impl Iterator<Item = &'a Block<'a>>) -> usize {
    let (mut text, mut parts, mut structured, mut media) = (0, 0, false, 0);
    for block in blocks {
        let source = &block.raw["source"];
        match block.kind {
            "text" if !block.text.is_empty() => {
                let part = weight(&block.text);
                text += part;
                parts += part.div_ceil(4);
                structured |= block.raw["cache_control"]["type"] == "ephemeral";
            }
            "image" if source["data"].as_str().is_some_and(|data| !data.is_empty()) => {
                media += 300;
            }
            "document"
                if source["type"] == "base64"
                    && source["media_type"] == "application/pdf"
                    && source["data"].as_str().is_some_and(|data| !data.is_empty()) =>
            {
                media += 4096;
            }
            _ => {}
        }
    }
    if structured || media != 0 {
        parts + media
    } else {
        text.div_ceil(4)
    }
}

fn tool_result(block: &Block<'_>) -> usize {
    let result = &block.raw["content"];
    let (mut text, images) = match result {
        Value::String(text) => (weight(text), 0),
        Value::Array(values) => (
            values.iter().map(|value| weight(&raw_text(value))).sum(),
            values
                .iter()
                .filter(|value| value["type"] == "image" && truthy(&value["source"]["data"]))
                .count(),
        ),
        _ => (0, 0),
    };
    if block.is_error && text != 0 {
        text += weight("[tool_error] ");
    }
    text.div_ceil(4) + images * 300
}

fn system(system: &Value) -> Checked<usize> {
    if let Some(text) = system.as_str() {
        return Ok(if text.is_empty() { 0 } else { 4 + tokens(text) });
    }
    let Some(values) = system.as_array() else {
        return Ok(0);
    };
    let simple: usize = values.iter().map(|value| weight(&raw_text(value))).sum();
    if simple == 0 {
        return Ok(0);
    }
    let typed = blocks(system)?;
    let cached = typed
        .iter()
        .filter(|part| part.kind == "text" && !part.text.is_empty());
    Ok(4 + if cached
        .clone()
        .any(|part| part.raw["cache_control"]["type"] == "ephemeral")
    {
        cached.map(|part| tokens(&part.text)).sum()
    } else {
        simple.div_ceil(4)
    })
}

fn number(value: &Value, integer: bool) -> bool {
    let numeric = value
        .as_f64()
        .or_else(|| {
            value
                .as_str()
                .and_then(|value| value.trim().parse::<f64>().ok())
        })
        .or_else(|| value.as_bool().map(|flag| if flag { 1.0 } else { 0.0 }));
    numeric.is_some_and(|number| !integer || (number.is_finite() && number.fract() == 0.0))
}

pub fn count_messages(body: &Value) -> Checked<MessagesEstimate> {
    if !body.is_object() || !fields_are_strings(body, &["model"]) {
        return Err("Expected an Anthropic Messages object.");
    }
    if body
        .get("stream")
        .is_some_and(|value| boolean(value).is_none())
        || body
            .get("max_tokens")
            .is_some_and(|value| !number(value, true))
        || body
            .get("top_k")
            .is_some_and(|value| !value.is_null() && !number(value, true))
        || ["top_p", "temperature"].iter().any(|key| {
            body.get(key)
                .is_some_and(|value| !value.is_null() && !number(value, false))
        })
        || body.get("stop_sequences").is_some_and(|value| {
            !value
                .as_array()
                .is_some_and(|items| items.iter().all(Value::is_string))
        })
    {
        return Err("Invalid Anthropic Messages parameters.");
    }
    let mut count = 3 + system(&body["system"])?;
    let list = |key| match body.get(key) {
        None => Ok([].as_slice()),
        Some(value) => value
            .as_array()
            .map(Vec::as_slice)
            .ok_or("Expected an Anthropic list."),
    };
    for message in list("messages")? {
        let role = message["role"].as_str().ok_or("Messages require a role.")?;
        let blocks = blocks(&message["content"])?;
        if role == "assistant" {
            count += 4 + visible(blocks.iter());
            for block in blocks.iter().filter(|part| part.kind == "tool_use") {
                let arguments = block
                    .raw
                    .get("input")
                    .map(|value| encode(value, true))
                    .unwrap_or_else(|| "{}".into());
                count += 5
                    + (weight(block.raw["name"].as_str().unwrap_or_default()) + weight(&arguments))
                        .div_ceil(4);
            }
        } else {
            let results = blocks.iter().filter(|block| block.kind == "tool_result");
            let regular = blocks.iter().filter(|block| block.kind != "tool_result");
            if results.clone().next().is_none() || regular.clone().next().is_some() {
                count += 4 + visible(regular);
            }
            count += results.map(|result| 4 + tool_result(result)).sum::<usize>();
        }
    }
    for tool in list("tools")? {
        let name = tool["name"]
            .as_str()
            .ok_or("Anthropic tools require a name.")?;
        if tool
            .get("input_schema")
            .is_some_and(|schema| !schema.is_object())
            || !fields_are_strings(tool, &["description"])
        {
            return Err("Invalid Anthropic tool declaration.");
        }
        let parameters = tool
            .get("input_schema")
            .map(|value| encode(value, true))
            .unwrap_or_else(|| "{}".into());
        count += (weight(name)
            + weight(tool["description"].as_str().unwrap_or_default())
            + weight(&parameters))
        .div_ceil(4);
    }
    Ok(MessagesEstimate {
        model: body["model"].as_str().unwrap_or_default().into(),
        input_tokens: count,
    })
}
