//! Request rendering and retry history for the structured inference loop.

use std::io::{BufRead, Write};

use galaris_runtime_protocol::{receive, send};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::structured::{Mode, OUTPUT_TOOL, Reply};

#[derive(Deserialize)]
pub(crate) struct Wire {
    prompt: String,
    system_prompt: String,
    schema: Value,
    description: Option<String>,
    parameters: Map<String, Value>,
    #[serde(default)]
    pub(crate) output_key: Option<String>,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Protocol {
    Chat,
    Responses,
}

#[derive(Deserialize)]
struct Route {
    protocol: Protocol,
    model: String,
    system_role: String,
    store: Option<bool>,
    force_tool: bool,
    thinking_tags: (String, String),
    #[serde(default)]
    unsupported_parameters: Vec<String>,
    #[serde(default)]
    reasoning_fields: Map<String, Value>,
    #[serde(default)]
    encrypted_reasoning: bool,
    #[serde(default)]
    replay_response_items: bool,
    #[serde(default)]
    chat_reasoning_field: Option<String>,
    #[serde(default)]
    chat_requires_reasoning_field: bool,
    #[serde(default)]
    omit_strict_tool_definition: bool,
}

#[derive(Serialize)]
struct Turn {
    reply: Reply,
    tool_output: Option<(String, String)>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    rejected_tools: Vec<(String, String)>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tool_receipts: Vec<(String, String)>,
    correction: Option<String>,
    #[serde(skip)]
    source: (Protocol, String),
}

#[derive(Default)]
pub(crate) struct History {
    turns: Vec<Turn>,
}

impl History {
    fn body(&self, wire: &Wire, mode: &Mode, route: &Route) -> Value {
        let responses = route.protocol == Protocol::Responses;
        let mut prompt = wire.prompt.clone();
        if matches!(mode, Mode::Prompted) {
            let shape = if wire.schema["type"] == "object" {
                "a JSON object"
            } else {
                "JSON"
            };
            prompt.push_str(&format!(
                "\n\nReturn {shape} matching this schema:\n{}",
                wire.schema
            ));
        }
        let mut input = Vec::new();
        if !wire.system_prompt.is_empty() {
            input.push(json!({"role":route.system_role,"content":wire.system_prompt}));
        }
        input.push(json!({"role":"user","content":prompt}));
        for turn in &self.turns {
            let same_model = turn.source.0 == route.protocol && turn.source.1 == route.model;
            let text = turn.reply.text.as_deref().filter(|text| !text.is_empty());
            if same_model
                && responses
                && route.replay_response_items
                && !turn.reply.response_items.is_empty()
            {
                input.extend(
                    turn.reply
                        .response_items
                        .iter()
                        .filter_map(|item| crate::responses::replay_item(item, route.store)),
                );
            } else if responses {
                if same_model && turn.reply.response_items.is_empty() {
                    input.extend(
                        turn.reply
                            .reasoning_items
                            .iter()
                            .filter_map(|item| response_reasoning(item, &route.thinking_tags)),
                    );
                }
                if let Some(text) = text {
                    input.push(json!({"role":"assistant","content":text}));
                }
                input.extend(turn.reply.calls.iter().map(|call| json!({
                    "type":"function_call","call_id":call.id,"name":call.name,"arguments":call.serialized_arguments(),
                })));
            } else if text.is_some()
                || !turn.reply.calls.is_empty()
                || (same_model
                    && route.chat_reasoning_field.as_deref() != Some("")
                    && !turn.reply.reasoning.is_empty())
            {
                let mut assistant = json!({"role":"assistant","content":text});
                route.add_chat_reasoning(&mut assistant, turn, same_model);
                if !turn.reply.calls.is_empty() {
                    assistant["tool_calls"] = json!(turn.reply.calls.iter().map(|call| json!({
                        "type":"function","id":call.id,
                        "function":{"name":call.name,"arguments":call.serialized_arguments()},
                    })).collect::<Vec<_>>());
                }
                input.push(assistant);
            }
            for (id, content) in turn
                .tool_output
                .iter()
                .chain(&turn.rejected_tools)
                .chain(&turn.tool_receipts)
            {
                input.push(if responses {
                    json!({"type":"function_call_output","call_id":id,"output":content})
                } else {
                    json!({"role":"tool","tool_call_id":id,"content":content})
                });
            }
            if let Some(feedback) = &turn.correction {
                input.push(json!({"role":"user","content":feedback}));
            }
        }
        let mut body = Value::Object(
            wire.parameters
                .iter()
                .filter(|(key, value)| {
                    matches!(
                        key.as_str(),
                        "temperature"
                            | "max_tokens"
                            | "top_p"
                            | "presence_penalty"
                            | "frequency_penalty"
                            | "seed"
                    ) && !value.is_null()
                        && !route.unsupported_parameters.contains(key)
                })
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        );
        body["model"] = json!(route.model);
        body["stream"] = json!(true);
        if responses {
            body["input"] = json!(input);
            if let Some(max_tokens) = body
                .as_object_mut()
                .and_then(|body| body.remove("max_tokens"))
            {
                body["max_output_tokens"] = max_tokens;
            }
            if let Some(store) = route.store {
                body["store"] = json!(store);
            }
            if !route.reasoning_fields.is_empty() {
                body["reasoning"] = Value::Object(route.reasoning_fields.clone());
            }
            if route.encrypted_reasoning {
                body["include"] = json!(["reasoning.encrypted_content"]);
            }
        } else {
            body["messages"] = json!(input);
            body["stream_options"] = json!({"include_usage":true});
        }
        if matches!(mode, Mode::Tool) {
            let mut function = json!({"name":OUTPUT_TOOL,"parameters":wire.schema});
            if !route.omit_strict_tool_definition {
                function["strict"] = json!(false);
            }
            if let Some(description) = &wire.description {
                function["description"] = json!(description);
            }
            if responses {
                function["type"] = json!("function");
                body["tools"] = json!([function]);
                body["tool_choice"] = json!({"type":"function","name":OUTPUT_TOOL});
            } else {
                body["tools"] = json!([{"type":"function","function":function}]);
                body["tool_choice"] = json!({"type":"function","function":{"name":OUTPUT_TOOL}});
            }
            if !route.force_tool {
                body["tool_choice"] = json!("auto");
            }
            body["parallel_tool_calls"] = json!(false);
        }
        body
    }

    pub(crate) fn reply(
        &mut self,
        input: &mut impl BufRead,
        output: &mut impl Write,
        wire: &Wire,
        mode: &Mode,
    ) -> Result<Reply, &'static str> {
        self.exchange(input, output, |history, route| {
            history.body(wire, mode, route)
        })
    }

    pub(crate) fn reply_with_tools(
        &mut self,
        input: &mut impl BufRead,
        output: &mut impl Write,
        wire: &Wire,
        tools: &[Value],
    ) -> Result<Reply, &'static str> {
        self.exchange(input, output, |history, route| {
            let mut body = history.body(wire, &Mode::Text, route);
            if !tools.is_empty() {
                let tools: Vec<_> = tools
                    .iter()
                    .map(|tool| {
                        let mut tool = tool.clone();
                        if route.omit_strict_tool_definition
                            && let Some(definition) = tool.as_object_mut()
                        {
                            definition.remove("strict");
                        }
                        if route.protocol == Protocol::Responses {
                            tool["type"] = json!("function");
                            tool
                        } else {
                            json!({"type":"function","function":tool})
                        }
                    })
                    .collect();
                body["tools"] = json!(tools);
                body["parallel_tool_calls"] = json!(false);
            }
            body
        })
    }

    fn exchange(
        &mut self,
        input: &mut impl BufRead,
        output: &mut impl Write,
        body: impl Fn(&Self, &Route) -> Value,
    ) -> Result<Reply, &'static str> {
        loop {
            let frame = receive(input)?;
            if frame["kind"] != "route" {
                return Err("missing structured provider route");
            }
            let route: Route =
                serde_json::from_value(frame).map_err(|_| "invalid structured route")?;
            send(output, json!({"kind":"request","body":body(self, &route)}))?;
            let frame = receive(input)?;
            if frame["kind"] == "fallback" {
                continue;
            }
            let reply = super::structured::decode_reply(frame)?;
            self.turns.push(Turn {
                reply: reply.clone(),
                tool_output: None,
                rejected_tools: Vec::new(),
                tool_receipts: Vec::new(),
                correction: None,
                source: (route.protocol, route.model),
            });
            return Ok(reply);
        }
    }

    pub(crate) fn receipt(&mut self, id: &str, content: String) {
        if let Some(turn) = self.turns.last_mut() {
            turn.tool_receipts.push((id.to_owned(), content));
        }
    }

    pub(crate) fn answer(&mut self, id: Option<&str>, feedback: &str, recover_tools: bool) {
        if let Some(turn) = self.turns.last_mut() {
            if let Some(id) = id {
                turn.tool_output = Some((id.to_owned(), feedback.to_owned()));
            } else if recover_tools && !turn.reply.calls.is_empty() {
                turn.rejected_tools.extend(
                    turn.reply
                        .calls
                        .iter()
                        .map(|call| (call.id.clone(), feedback.to_owned())),
                );
            } else {
                turn.correction = Some(feedback.to_owned());
            }
        }
    }

    pub(crate) fn transcript(&self) -> Value {
        json!(self.turns)
    }
}

impl Route {
    fn add_chat_reasoning(&self, assistant: &mut Value, turn: &Turn, same_model: bool) {
        let field = match self.chat_reasoning_field.as_deref() {
            None => "reasoning_content",
            Some("auto") => turn.reply.reasoning_field.as_deref().unwrap_or("tags"),
            Some(field) => field,
        };
        let reasoning = if same_model {
            turn.reply.reasoning.as_str()
        } else {
            ""
        };
        if field == "tags" && !reasoning.is_empty() {
            let mut content = format!(
                "{}\n{reasoning}\n{}",
                self.thinking_tags.0, self.thinking_tags.1
            );
            if let Some(text) = assistant["content"].as_str() {
                content.push_str("\n\n");
                content.push_str(text);
            }
            assistant["content"] = json!(content);
        } else if matches!(field, "reasoning" | "reasoning_content")
            && (!reasoning.is_empty()
                || self.chat_requires_reasoning_field && !turn.reply.calls.is_empty())
        {
            assistant[field] = json!(reasoning);
        }
    }
}

fn response_reasoning(item: &Value, tags: &(String, String)) -> Option<Value> {
    let summary = item["summary"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| part["text"].as_str())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if let Some(content) = item["content"].as_array().filter(|parts| !parts.is_empty())
        && let Some(id) = item["id"].as_str()
    {
        return Some(json!({
            "type":"reasoning","id":id,"content":content,
            "summary":item["summary"].as_array().cloned().unwrap_or_default(),
        }));
    }
    (!summary.is_empty()).then(|| {
        json!({
            "role":"assistant","content":format!("{}\n{summary}\n{}", tags.0, tags.1),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_keeps_reasoning_identity_inside_its_original_provider_route() {
        let wire: Wire = serde_json::from_value(json!({
            "prompt":"prompt", "system_prompt":"", "schema":{"type":"object"}, "parameters":{}
        }))
        .unwrap();
        let reply = serde_json::from_value(json!({
            "text":"", "calls":[{"id":"call-1","name":"final_result","arguments":"{}"}],
            "response_items":[
                {"type":"reasoning","id":"opaque","encrypted_content":"synthetic-state"},
                {"type":"reasoning","id":"not-stored","summary":[]},
                {"type":"function_call","id":"fc-1","call_id":"call-1","name":"final_result","arguments":"{}"}
            ],
        })).unwrap();
        let history = History {
            turns: vec![Turn {
                reply,
                tool_output: Some(("call-1".into(), "Try again.".into())),
                rejected_tools: vec![],
                tool_receipts: vec![],
                correction: None,
                source: (Protocol::Responses, "primary".into()),
            }],
        };
        let route = |model| {
            serde_json::from_value(json!({
            "protocol":"responses","model":model,"store":false,"force_tool":true,
            "system_role":"system","thinking_tags":["<think>","</think>"],"replay_response_items":true,
        })).unwrap()
        };
        let retry = history.body(&wire, &Mode::Tool, &route("primary"));
        assert_eq!(retry["input"][1]["encrypted_content"], "synthetic-state");
        assert_eq!(retry["input"][2]["id"], "fc-1");
        assert_eq!(retry["input"][3]["call_id"], "call-1");
        let fallback = history.body(&wire, &Mode::Tool, &route("secondary"));
        assert_eq!(fallback["input"][1]["call_id"], "call-1");
        assert!(fallback["input"][1].get("id").is_none());
        assert_eq!(fallback["input"].as_array().unwrap().len(), 3);
    }
}
