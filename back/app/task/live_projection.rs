//! Assemble the bounded, display-only view of a Task run.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

const TEXT_LIMIT: usize = 4_000;
const MESSAGE_LIMIT: usize = 40;
const TOOL_LIMIT: usize = 100;
const DETAIL_LIMIT: usize = 4_000;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct ResultView {
    prompt: String,
    system_prompt: String,
    pub(super) messages: Vec<Value>,
    execution_time: f64,
    result: String,
    cost: f64,
    usage: Usage,
    tools_used: Vec<String>,
    #[serde(default = "success")]
    success: bool,
}

fn success() -> bool {
    true
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Usage {
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    reasoning_tokens: u64,
    requests: u64,
    tool_calls: u64,
    cost: f64,
    token_quality: Quality,
    cost_quality: Quality,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
enum Quality {
    #[default]
    Unknown,
    Partial,
    Estimated,
    Exact,
}

impl Usage {
    fn measured(&self) -> bool {
        self.input_tokens != 0
            || self.output_tokens != 0
            || self.cache_read_tokens != 0
            || self.cache_write_tokens != 0
            || self.reasoning_tokens != 0
            || self.requests != 0
            || self.tool_calls != 0
            || self.cost != 0.0
    }

    fn accumulate(&mut self, incoming: &Self, replaced: &Self) {
        let quality = |left: Quality, right: Quality| {
            if left == Quality::Unknown && !self.measured() {
                right
            } else if right == Quality::Unknown && !incoming.measured() {
                left
            } else {
                left.min(right)
            }
        };
        let tokens = quality(self.token_quality, incoming.token_quality);
        let cost = quality(self.cost_quality, incoming.cost_quality);
        let total =
            |left: u64, right: u64, old: u64| left.saturating_add(right).saturating_sub(old);
        self.input_tokens = total(
            self.input_tokens,
            incoming.input_tokens,
            replaced.input_tokens,
        );
        self.output_tokens = total(
            self.output_tokens,
            incoming.output_tokens,
            replaced.output_tokens,
        );
        self.cache_read_tokens = total(
            self.cache_read_tokens,
            incoming.cache_read_tokens,
            replaced.cache_read_tokens,
        );
        self.cache_write_tokens = total(
            self.cache_write_tokens,
            incoming.cache_write_tokens,
            replaced.cache_write_tokens,
        );
        self.reasoning_tokens = total(
            self.reasoning_tokens,
            incoming.reasoning_tokens,
            replaced.reasoning_tokens,
        );
        self.requests = total(self.requests, incoming.requests, replaced.requests);
        self.tool_calls = total(self.tool_calls, incoming.tool_calls, replaced.tool_calls);
        self.cost = (self.cost + incoming.cost - replaced.cost).max(0.0);
        self.token_quality = tokens;
        self.cost_quality = cost;
    }
}

fn tail(text: &mut String, limit: usize) {
    if let Some((start, _)) = text.char_indices().rev().nth(limit.saturating_sub(1)) {
        text.drain(..start);
    }
}

fn keep_latest<T>(items: &mut Vec<T>, limit: usize) {
    items.drain(..items.len().saturating_sub(limit));
}

fn strip_nul(text: &mut String) {
    text.retain(|character| character != '\0');
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}

fn number(value: &Value) -> f64 {
    value.as_f64().unwrap_or(0.0)
}

pub(super) fn credential_key(key: &str) -> bool {
    let key = key.to_lowercase().replace('-', "_");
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
    ) || ["_token", "_secret", "_password", "_api_key"]
        .iter()
        .any(|suffix| key.ends_with(suffix))
}

fn word(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

pub(super) fn redact_bearer(input: &str) -> String {
    let mut output = String::new();
    let mut copied = 0;
    let mut previous_is_word = false;
    for (index, ch) in input.char_indices() {
        if index >= copied
            && !previous_is_word
            && matches!(ch, 'b' | 'B')
            && let Some(prefix) = input.get(index..index + 6)
            && prefix.eq_ignore_ascii_case("bearer")
        {
            let rest = &input[index + 6..];
            let credential = rest.trim_start_matches(char::is_whitespace);
            let whitespace = rest.len() - credential.len();
            let token_len = credential
                .bytes()
                .take_while(|byte| byte.is_ascii_alphanumeric() || b"._~+/=-".contains(byte))
                .count();
            if whitespace > 0 && token_len > 0 {
                output.push_str(&input[copied..index]);
                output.push_str("Bearer [REDACTED]");
                copied = index + 6 + whitespace + token_len;
            }
        }
        previous_is_word = word(ch);
    }
    output.push_str(&input[copied..]);
    output
}

fn safe_detail(value: Value, depth: usize) -> Value {
    if depth >= 8 {
        return json!("[truncated]");
    }
    match value {
        Value::Object(object) => {
            let truncated = object.len() > 64;
            let mut projected = object
                .into_iter()
                .take(64)
                .map(|(raw_key, value)| {
                    let mut key: String = raw_key.chars().take(256).collect();
                    strip_nul(&mut key);
                    let value = if credential_key(&key) {
                        json!("[REDACTED]")
                    } else {
                        safe_detail(value, depth + 1)
                    };
                    (key, value)
                })
                .collect::<Map<_, _>>();
            if truncated {
                projected.insert("_truncated".into(), Value::Bool(true));
            }
            Value::Object(projected)
        }
        Value::Array(values) => {
            let truncated = values.len() > 64;
            let mut projected: Vec<_> = values
                .into_iter()
                .take(64)
                .map(|v| safe_detail(v, depth + 1))
                .collect();
            if truncated {
                projected.push(json!("[truncated]"));
            }
            Value::Array(projected)
        }
        Value::String(mut value) => {
            strip_nul(&mut value);
            let projected: String = redact_bearer(&value).chars().take(8_000).collect();
            Value::String(projected)
        }
        _ => value,
    }
}

fn bound_message(message: &mut Value) {
    for field in ["tool_arguments", "tool_result"] {
        if let Some(detail) = message.get_mut(field)
            && !detail.is_null()
        {
            let safe = safe_detail(detail.take(), 0);
            let encoded = safe.to_string();
            *detail = if encoded.len() <= DETAIL_LIMIT {
                safe
            } else {
                let boundary = encoded.floor_char_boundary((DETAIL_LIMIT - 128) / 2);
                json!({"truncated": true, "preview": &encoded[..boundary]})
            };
        }
    }
    trim_message(message);
}

fn trim_message(message: &mut Value) {
    if let Some(Value::String(content)) = message.get_mut("content") {
        strip_nul(content);
        tail(content, TEXT_LIMIT);
    }
}

impl ResultView {
    pub(super) fn empty() -> Self {
        Self {
            success: true,
            ..Default::default()
        }
    }

    pub(super) fn bound(&mut self) {
        self.prompt.clear();
        self.system_prompt.clear();
        strip_nul(&mut self.result);
        tail(&mut self.result, TEXT_LIMIT);
        keep_latest(&mut self.messages, MESSAGE_LIMIT);
        keep_latest(&mut self.tools_used, TOOL_LIMIT);
        for message in &mut self.messages {
            bound_message(message);
        }
    }

    pub(super) fn add(&mut self, mut message: Value) -> Result<(), &'static str> {
        if !message.is_object() {
            return Err("Invalid Task activity message.");
        }
        let stream_id = message["stream_id"]
            .as_str()
            .filter(|value| !value.is_empty());
        let position = stream_id.and_then(|id| {
            self.messages
                .iter()
                .position(|item| item["stream_id"] == id)
        });
        let snapshot = message["stream_mode"] == "snapshot";
        let kind = text(&message["type"]);
        let usage = message
            .get("usage")
            .filter(|value| !value.is_null())
            .and_then(|v| serde_json::from_value::<Usage>(v.clone()).ok());
        if let Some(position) = position {
            let previous = &self.messages[position];
            let same_tool = snapshot
                && kind == "tool"
                && previous["type"] == "tool"
                && message["tool_call_external_id"].is_string()
                && previous["tool_call_external_id"] == message["tool_call_external_id"];
            if previous["type"] != kind
                || (previous["tool_name"] != message["tool_name"] && !same_tool)
            {
                return Err("A streamed Task activity message cannot change its type or tool.");
            }
            if snapshot {
                if let Some(tool) = message["tool_name"].as_str()
                    && previous["tool_name"] != tool
                {
                    for name in &mut self.tools_used {
                        if previous["tool_name"] == name.as_str() {
                            *name = tool.to_owned();
                        }
                    }
                }
                self.cost += number(&message["cost"]) - number(&previous["cost"]);
                self.execution_time +=
                    number(&message["execution_time"]) - number(&previous["execution_time"]);
                if let Some(usage) = usage {
                    let old = serde_json::from_value(previous["usage"].clone()).unwrap_or_default();
                    self.usage.accumulate(&usage, &old);
                }
                let is_text = kind == "text";
                let untrimmed_text = is_text.then(|| text(&message["content"]).to_owned());
                bound_message(&mut message);
                self.messages[position] = message;
                if let Some(raw) = untrimmed_text {
                    self.result = self
                        .messages
                        .iter()
                        .enumerate()
                        .filter(|(_, message)| message["type"] == "text")
                        .map(|(index, message)| {
                            if index == position {
                                raw.as_str()
                            } else {
                                text(&message["content"])
                            }
                        })
                        .collect();
                    strip_nul(&mut self.result);
                    tail(&mut self.result, TEXT_LIMIT);
                }
                return Ok(());
            }
        }
        self.cost += number(&message["cost"]);
        self.execution_time += number(&message["execution_time"]);
        if let Some(usage) = usage {
            self.usage.accumulate(&usage, &Usage::default());
        }
        if kind == "text" {
            self.result.push_str(text(&message["content"]));
            strip_nul(&mut self.result);
            tail(&mut self.result, TEXT_LIMIT);
        }
        if let Some(tool) = message["tool_name"]
            .as_str()
            .filter(|value| !value.is_empty())
            && position.is_none()
        {
            self.tools_used.push(tool.to_owned());
            keep_latest(&mut self.tools_used, TOOL_LIMIT);
        }
        let visible_tool = kind == "tool"
            && (message["tool_arguments"]
                .as_object()
                .is_some_and(|object| !object.is_empty())
                || (stream_id.is_some() && message["tool_call_external_id"].is_string()));
        if position.is_none() && !visible_tool && text(&message["content"]).trim().is_empty() {
            return Ok(());
        }
        let aggregate = position.or_else(|| {
            let last = self.messages.last()?;
            (kind == "text"
                && stream_id.is_none()
                && last["type"] == "text"
                && last["stream_id"].is_null())
            .then(|| self.messages.len() - 1)
        });
        if let Some(index) = aggregate {
            let existing = &mut self.messages[index];
            let mut content = text(&existing["content"]).to_owned();
            content.push_str(text(&message["content"]));
            existing["content"] = json!(content);
            existing["cost"] = json!(number(&existing["cost"]) + number(&message["cost"]));
            existing["execution_time"] =
                json!(number(&existing["execution_time"]) + number(&message["execution_time"]));
            if message["stream_complete"].is_boolean() {
                existing["stream_complete"] = message["stream_complete"].clone();
            }
            if message["success"] == false {
                existing["success"] = Value::Bool(false);
            }
            trim_message(existing);
        } else {
            bound_message(&mut message);
            self.messages.push(message);
            keep_latest(&mut self.messages, MESSAGE_LIMIT);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snapshot_replaces_a_tool_block_instead_of_counting_it_twice() {
        let mut view = ResultView::empty();
        view.add(json!({
            "type": "tool", "tool_name": "draft", "stream_id": "id", "tool_call_external_id": "call",
            "content": "Queued", "cost": 3.0, "execution_time": 1.0,
            "usage": {"tool_calls": 1, "cost": 3.0, "cost_quality": "exact"},
        })).unwrap();
        view.add(json!({
            "type": "tool", "tool_name": "final", "stream_id": "id", "tool_call_external_id": "call",
            "stream_mode": "snapshot", "content": "Finished", "cost": 7.0, "execution_time": 2.0,
            "usage": {"tool_calls": 1, "cost": 7.0, "cost_quality": "exact"},
        })).unwrap();
        assert_eq!(view.messages.len(), 1);
        assert_eq!(view.messages[0]["content"], "Finished");
        assert_eq!(view.tools_used, ["final"]);
        assert_eq!((view.cost, view.execution_time), (7.0, 2.0));
        assert_eq!(
            (
                view.usage.tool_calls,
                view.usage.cost,
                view.usage.cost_quality
            ),
            (1, 7.0, Quality::Exact)
        );
        assert!(
            view.add(json!({"type": "text", "content": "wrong kind", "stream_id": "id"}))
                .is_err()
        );
    }

    #[test]
    fn bounded_previews_are_redacted_before_any_truncation() {
        let mut view = ResultView::empty();
        view.add(json!({
            "type": "tool", "tool_name": "synthetic", "content": "é".repeat(4_001),
            "tool_arguments": {"description": "(bEaReR\0 synthetic.token)",
                               "nested": {"db-secret": "sensitive_value"}, "reply": vec!["a".repeat(1000); 80]},
        })).unwrap();
        let detail = view.messages[0]["tool_arguments"].to_string();
        assert!(detail.len() <= DETAIL_LIMIT);
        assert!(!detail.contains("sensitive_value") && !detail.contains("synthetic.token"));
        assert_eq!(
            view.messages[0]["content"]
                .as_str()
                .unwrap()
                .chars()
                .count(),
            4_000
        );
    }
}
