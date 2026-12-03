//! Durable result/accounting projection from already normalized message events.

use galaris_database::{Error, PgRow, Row};
use galaris_runtime_protocol::ai_execution::AIResult;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;

const COUNTERS: [&str; 7] = [
    "input_tokens",
    "output_tokens",
    "cache_read_tokens",
    "cache_write_tokens",
    "reasoning_tokens",
    "requests",
    "tool_calls",
];

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Quality {
    #[default]
    Unknown,
    Partial,
    Estimated,
    Exact,
}

#[derive(Clone, Default)]
pub(crate) struct Usage {
    counters: [i64; 7],
    pub(crate) cost: f64,
    token_quality: Quality,
    cost_quality: Quality,
}

pub(crate) const CALL_USAGE_FIELDS: &str =
    "cost, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens,
     usage <> '{}'::jsonb AS measured, is_subscription, cost_estimated, inference_cost";

impl Usage {
    pub(crate) fn for_call(row: &PgRow) -> Result<Self, Error> {
        let mut counters = [0; 7];
        for (target, key) in counters.iter_mut().zip(COUNTERS).take(5) {
            *target = i64::from(row.try_get::<i32, _>(key)?);
        }
        counters[5] = 1;
        Ok(Self {
            counters,
            cost: row.try_get("cost")?,
            token_quality: if row.try_get("measured")? {
                Quality::Exact
            } else {
                Quality::Unknown
            },
            cost_quality: if row.try_get::<bool, _>("is_subscription")?
                || !row.try_get::<bool, _>("cost_estimated")?
            {
                Quality::Exact
            } else if row.try_get::<f64, _>("inference_cost")? != 0.0 {
                Quality::Estimated
            } else {
                Quality::Unknown
            },
        })
    }

    pub(crate) fn from_message(value: &Value) -> Self {
        fn quality(value: &Value) -> Quality {
            match value.as_str() {
                Some("exact") => Quality::Exact,
                Some("estimated") => Quality::Estimated,
                Some("partial") => Quality::Partial,
                _ => Quality::Unknown,
            }
        }
        Self {
            counters: COUNTERS.map(|key| value[key].as_i64().unwrap_or_default()),
            cost: value["cost"].as_f64().unwrap_or_default(),
            token_quality: quality(&value["token_quality"]),
            cost_quality: quality(&value["cost_quality"]),
        }
    }

    pub(crate) fn value(&self) -> Value {
        let mut value = json!({
            "cost": self.cost, "token_quality": self.token_quality, "cost_quality": self.cost_quality,
        });
        for (key, counter) in COUNTERS.into_iter().zip(self.counters) {
            value[key] = json!(counter);
        }
        value
    }

    fn measured(&self) -> bool {
        self.cost != 0.0 || self.counters.iter().any(|count| *count != 0)
    }

    pub(crate) fn merge(&mut self, other: &Self) {
        let least = |left, right| {
            if left == Quality::Unknown && !self.measured() {
                right
            } else if right == Quality::Unknown && !other.measured() {
                left
            } else {
                std::cmp::min(left, right)
            }
        };
        let token_quality = least(self.token_quality, other.token_quality);
        self.cost_quality = least(self.cost_quality, other.cost_quality);
        self.token_quality = token_quality;
        self.cost += other.cost;
        for (left, right) in self.counters.iter_mut().zip(other.counters) {
            *left += right;
        }
    }

    fn subtract(&mut self, other: &Self) {
        self.cost = (self.cost - other.cost).max(0.0);
        for (left, right) in self.counters.iter_mut().zip(other.counters) {
            *left = (*left - right).max(0);
        }
    }
}

pub(crate) fn blank(prompt: &str, system_prompt: &str) -> Value {
    json!(inference_result(prompt, system_prompt))
}

pub(crate) fn inference_result<'a>(prompt: &'a str, system_prompt: &'a str) -> AIResult<'a, Value> {
    AIResult::inference(prompt, system_prompt, Usage::default().value())
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn number(value: &Value) -> f64 {
    value.as_f64().unwrap_or_default()
}

fn stripped_tool_name(mut name: &str) -> &str {
    const PREFIXES: [&str; 3] = ["mcp__galaris__", "mcp_galaris_", "galaris_"];
    while let Some(rest) = PREFIXES.iter().find_map(|prefix| name.strip_prefix(prefix)) {
        name = rest;
    }
    name
}

#[derive(Default)]
pub(crate) struct Messages {
    messages: Vec<Value>,
    positions: HashMap<String, usize>,
    tools: Vec<String>,
    answer: String,
    cost: f64,
    time: f64,
    usage: Usage,
}

impl Messages {
    pub(crate) fn add(&mut self, mut message: Value) -> Result<(), &'static str> {
        if !message.is_object() {
            return Err("Invalid inference journal message.");
        }
        if let Some(name) = message["tool_name"].as_str() {
            message["tool_name"] = json!(stripped_tool_name(name));
        }
        let stream_id = message["stream_id"].as_str().filter(|id| !id.is_empty());
        let position = stream_id.and_then(|id| self.positions.get(id).copied());
        let snapshot = message["stream_mode"] == "snapshot";
        let is_text = message["type"] == "text";
        let is_tool = message["type"] == "tool";
        let content = text(&message["content"]);
        let cost = number(&message["cost"]);
        let time = number(&message["execution_time"]);
        let tool = text(&message["tool_name"]);
        let message_usage =
            (!message["usage"].is_null()).then(|| Usage::from_message(&message["usage"]));

        if let Some(position) = position {
            let existing = &self.messages[position];
            let same_tool = snapshot
                && is_tool
                && !message["tool_call_external_id"].is_null()
                && message["tool_call_external_id"] == existing["tool_call_external_id"];
            if existing["type"] != message["type"]
                || (existing["tool_name"] != message["tool_name"] && !same_tool)
            {
                return Err("A streamed AIMessage cannot change its type or tool.");
            }
            if snapshot {
                if !tool.is_empty() && existing["tool_name"] != message["tool_name"] {
                    for name in &mut self.tools {
                        if name == text(&existing["tool_name"]) {
                            *name = tool.to_owned();
                        }
                    }
                }
                self.cost += cost - number(&existing["cost"]);
                self.time += time - number(&existing["execution_time"]);
                if let Some(usage) = message_usage {
                    self.usage.merge(&usage);
                    self.usage
                        .subtract(&Usage::from_message(&existing["usage"]));
                }
                self.messages[position] = message;
                if is_text {
                    self.answer = self
                        .messages
                        .iter()
                        .filter(|item| item["type"] == "text")
                        .map(|item| text(&item["content"]))
                        .collect();
                }
                return Ok(());
            }
        }
        self.cost += cost;
        self.time += time;
        if let Some(usage) = message_usage {
            self.usage.merge(&usage);
        }
        if is_text {
            self.answer.push_str(content);
        }
        if !tool.is_empty() && position.is_none() {
            self.tools.push(tool.to_owned());
        }
        let visible = !content
            .trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
            .is_empty()
            || (is_tool
                && message["tool_arguments"]
                    .as_object()
                    .is_some_and(|args| !args.is_empty()));
        let pending_tool = is_tool
            && !message["stream_id"].is_null()
            && !message["tool_call_external_id"].is_null();
        if !visible && position.is_none() && !pending_tool {
            return Ok(());
        }
        if let Some(last) = if let Some(index) = position {
            self.messages.get_mut(index)
        } else if is_text && message["stream_id"].is_null() {
            self.messages
                .last_mut()
                .filter(|item| item["type"] == "text" && item["stream_id"].is_null())
        } else {
            None
        } {
            let mut merged = text(&last["content"]).to_owned();
            merged.push_str(content);
            last["content"] = json!(merged);
            last["cost"] = json!(number(&last["cost"]) + cost);
            last["execution_time"] = json!(number(&last["execution_time"]) + time);
            if !message["stream_complete"].is_null() {
                last["stream_complete"] = message["stream_complete"].clone();
            }
            if message["success"] == false {
                last["success"] = json!(false);
            }
            return Ok(());
        }
        if let Some(id) = stream_id {
            self.positions.insert(id.to_owned(), self.messages.len());
        }
        self.messages.push(message);
        Ok(())
    }

    pub(crate) fn with_usage(usage: Usage) -> Self {
        Self {
            cost: usage.cost,
            usage,
            ..Self::default()
        }
    }

    pub(crate) fn apply(self, target: &mut Value, aggregate: bool) {
        target["messages"] = json!(self.messages);
        target["result"] = json!(self.answer);
        target["tools_used"] = json!(self.tools);
        if aggregate {
            target["execution_time"] = json!(self.time);
            target["cost"] = json!(self.cost);
            target["usage"] = self.usage.value();
        }
    }

    pub(crate) fn apply_to_inference(self, target: &mut AIResult<'_, Value>) {
        target.messages = self.messages;
        target.result = self.answer.into();
        target.tools_used = self.tools.into_iter().map(Into::into).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_preserves_delta_snapshot_tool_rename_and_usage() {
        let mut result = blank("Prompt", "");
        let mut messages = Messages::default();
        for event in [
            json!({"type":"text","content":"one","stream_id":"a","usage":{"input_tokens":2,"token_quality":"exact"}}),
            json!({"type":"tool","content":"","tool_name":"galaris_initial","stream_id":"t","tool_call_external_id":"x"}),
            json!({"type":"text","content":"two","stream_id":"a","stream_mode":"snapshot","usage":{"input_tokens":3,"token_quality":"estimated"}}),
            json!({"type":"tool","content":"output","tool_name":"mcp__galaris__final","stream_id":"t",
                "stream_mode":"snapshot","tool_call_external_id":"x"}),
            json!({"type":"text","content":" three","stream_id":"a","stream_complete":true}),
        ] {
            messages.add(event).unwrap();
        }
        messages.apply(&mut result, true);
        assert_eq!(result["result"], "two three");
        assert_eq!(result["messages"][0]["stream_complete"], true);
        assert_eq!(result["messages"][1]["content"], "output");
        assert_eq!(result["tools_used"], json!(["final"]));
        assert_eq!(result["usage"]["input_tokens"], 3);
        assert_eq!(result["usage"]["token_quality"], "estimated");
    }
}
