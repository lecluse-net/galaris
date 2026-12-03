//! Provider request and response framing shared by native agent turns.

use std::{
    collections::BTreeMap,
    io::{BufRead, Write},
};

use galaris_llm::{chat_journal, responses};
use galaris_runtime_protocol::send;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::reply_filter::{ReplyFilter, invented_turn, project};

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Protocol {
    Chat,
    #[default]
    Responses,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ChatReasoningMode {
    Auto,
    Tags,
    Reasoning,
    ReasoningContent,
    Omit,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChatLoopProfile {
    system_role: String,
    thinking_tags: (String, String),
    reasoning_mode: ChatReasoningMode,
    requires_reasoning_field: bool,
}

pub(crate) struct ChatThought {
    text: String,
    field: Option<&'static str>,
}

impl ChatLoopProfile {
    fn project_reasoning(&self, message: &mut Value, thought: &ChatThought) {
        let field = match self.reasoning_mode {
            ChatReasoningMode::Auto => thought.field.unwrap_or("tags"),
            ChatReasoningMode::Tags => "tags",
            ChatReasoningMode::Reasoning => "reasoning",
            ChatReasoningMode::ReasoningContent => "reasoning_content",
            ChatReasoningMode::Omit => return,
        };
        if field == "tags" {
            if !thought.text.is_empty() {
                let mut content = format!(
                    "{}\n{}\n{}",
                    self.thinking_tags.0, thought.text, self.thinking_tags.1
                );
                if let Some(text) = message["content"]
                    .as_str()
                    .filter(|value| !value.is_empty())
                {
                    content.push_str("\n\n");
                    content.push_str(text);
                }
                message["content"] = json!(content);
            }
        } else if !thought.text.is_empty() || self.requires_reasoning_field {
            message[field] = json!(thought.text);
        }
    }

    pub(crate) fn valid(&self) -> bool {
        matches!(self.system_role.as_str(), "system" | "developer" | "user")
            && [&self.thinking_tags.0, &self.thinking_tags.1]
                .iter()
                .all(|tag| !tag.is_empty() && tag.len() <= 64)
            && (!self.requires_reasoning_field
                || matches!(
                    self.reasoning_mode,
                    ChatReasoningMode::Reasoning | ChatReasoningMode::ReasoningContent
                ))
    }
}

impl Protocol {
    /// Convert only public, settled history when a new physical provider uses
    /// another wire format. Provider output IDs and private state are not portable.
    pub(crate) fn switch_history(
        self,
        target: Self,
        mut history: Vec<Value>,
        portable: bool,
    ) -> Result<Vec<Value>, &'static str> {
        history.retain(|item| !responses::is_private_response_item(item));
        for item in &mut history {
            if let Some(fields) = item.as_object_mut() {
                fields.remove("reasoning_content");
                fields.remove("reasoning");
            }
        }
        if self == Self::Responses && (portable || target == Self::Chat) {
            history = responses::portable_cross_provider_history(history)?;
        }
        match (self, target) {
            (Self::Chat, Self::Responses) => chat_to_responses(history),
            (Self::Responses, Self::Chat) => responses_to_chat(history),
            _ => Ok(history),
        }
    }

    pub(crate) fn body(&self, history: &[Value], instructions: &str, tools: &[Value]) -> Value {
        let mut body = match self {
            Self::Responses => {
                json!({"input":history,"instructions":instructions,"store":false,"stream":true})
            }
            Self::Chat => {
                let messages: Vec<_> =
                    std::iter::once(json!({"role":"system","content":instructions}))
                        .chain(history.iter().cloned())
                        .collect();
                json!({"messages":messages,"stream":true,"stream_options":{"include_usage":true}})
            }
        };
        if !tools.is_empty() {
            body["tools"] = match self {
                Self::Responses => json!(tools),
                Self::Chat => json!(tools.iter().map(|tool| json!({"type":"function","function":{
                    "name":tool["name"],"description":tool["description"],"parameters":tool["parameters"],
                }})).collect::<Vec<_>>()),
            };
            body["tool_choice"] = json!("auto");
            body["parallel_tool_calls"] = json!(false);
        }
        body
    }

    pub(crate) fn routed_body(
        &self,
        history: &[Value],
        instructions: &str,
        tools: &[Value],
        openai: bool,
        chat_profile: Option<&ChatLoopProfile>,
        thoughts: &BTreeMap<usize, ChatThought>,
    ) -> Value {
        let mut body = self.body(history, instructions, tools);
        if openai {
            apply_openai_stateless(&mut body);
        }
        if let (Self::Chat, Some(profile)) = (self, chat_profile) {
            body["messages"][0]["role"] = json!(profile.system_role);
            for (index, thought) in thoughts {
                profile.project_reasoning(&mut body["messages"][index + 1], thought);
            }
        }
        body
    }

    pub(crate) fn collect(
        &self,
        input: &mut impl BufRead,
        output: &mut impl Write,
        tool_limit: usize,
        reasoning_events: bool,
    ) -> Result<ProviderTurn, &'static str> {
        self.collect_profiled(input, output, tool_limit, reasoning_events, None)
    }

    pub(crate) fn collect_profiled(
        &self,
        input: &mut impl BufRead,
        output: &mut impl Write,
        tool_limit: usize,
        reasoning_events: bool,
        profile: Option<&ChatLoopProfile>,
    ) -> Result<ProviderTurn, &'static str> {
        self.collect_events(
            input,
            |event| send(output, event),
            tool_limit,
            reasoning_events,
            profile,
        )
    }

    fn collect_events(
        &self,
        input: &mut impl BufRead,
        emit: impl FnMut(Value) -> Result<(), &'static str>,
        tool_limit: usize,
        reasoning_events: bool,
        profile: Option<&ChatLoopProfile>,
    ) -> Result<ProviderTurn, &'static str> {
        match self {
            Self::Responses => {
                let (calls, text) =
                    responses::collect_turn_events(input, emit, tool_limit, reasoning_events)?;
                Ok(ProviderTurn {
                    assistant: None,
                    thought: None,
                    calls,
                    text,
                })
            }
            Self::Chat => {
                let reply = chat_journal::collect_profiled_turn_events(
                    input,
                    emit,
                    reasoning_events,
                    profile.map(|profile| profile.thinking_tags.clone()),
                )?;
                if reply.calls.len() > tool_limit {
                    return Err("Chat exceeded the admitted tool budget");
                }
                let calls = reply
                    .calls
                    .iter()
                    .map(|call| {
                        json!({
                            "type":"function_call","status":"completed","id":call.id,
                            "call_id":call.id,"name":call.name,"arguments":call.arguments,
                        })
                    })
                    .collect();
                let content =
                    if profile.is_some() && reply.text.is_empty() && !reply.calls.is_empty() {
                        Value::Null
                    } else {
                        json!(reply.text)
                    };
                let mut assistant = json!({"role":"assistant","content":content});
                let thought = profile.map(|_| ChatThought {
                    text: reply.reasoning.clone(),
                    field: reply.reasoning_field,
                });
                if thought.is_none() && !reply.reasoning.is_empty() {
                    assistant["reasoning_content"] = json!(reply.reasoning);
                }
                assistant["tool_calls"] = json!(
                    reply
                        .calls
                        .iter()
                        .map(|call| json!({
                            "type":"function","id":call.id,
                            "function":{"name":call.name,"arguments":call.arguments},
                        }))
                        .collect::<Vec<_>>()
                );
                Ok(ProviderTurn {
                    assistant: Some(assistant),
                    thought,
                    calls,
                    text: reply.text,
                })
            }
        }
    }

    pub(crate) fn collect_reply(
        &self,
        input: &mut impl BufRead,
        output: &mut impl Write,
        tool_limit: usize,
        reasoning_events: bool,
    ) -> Result<(ProviderTurn, ReplyProjection), &'static str> {
        self.collect_profiled_reply(input, output, tool_limit, reasoning_events, None)
    }

    pub(crate) fn collect_profiled_reply(
        &self,
        input: &mut impl BufRead,
        output: &mut impl Write,
        tool_limit: usize,
        reasoning_events: bool,
        profile: Option<&ChatLoopProfile>,
    ) -> Result<(ProviderTurn, ReplyProjection), &'static str> {
        let mut filter = ReplyFilter::default();
        let reply = self.collect_events(
            input,
            |mut event| {
                if event["kind"] == "delta" && event.get("reasoning_id").is_none() {
                    let fragment = event["text"]
                        .as_str()
                        .ok_or("invalid conversation reply fragment")?;
                    let visible = filter.feed(fragment);
                    if visible.is_empty() {
                        return Ok(());
                    }
                    event["text"] = json!(visible);
                }
                send(output, event)
            },
            tool_limit,
            reasoning_events,
            profile,
        )?;
        let projection = ReplyProjection {
            tail: filter.finish(),
            invented_turn: invented_turn(&reply.text).is_some(),
        };
        Ok((reply, projection))
    }

    pub(crate) fn receipt(&self, call_id: &str, content: &str) -> Value {
        match self {
            Self::Responses => {
                json!({"type":"function_call_output","call_id":call_id,"output":content})
            }
            Self::Chat => json!({"role":"tool","tool_call_id":call_id,"content":content}),
        }
    }
}

fn required_text<'a>(item: &'a Value, key: &str) -> Result<&'a str, &'static str> {
    item[key].as_str().ok_or("invalid public provider history")
}

fn chat_to_responses(history: Vec<Value>) -> Result<Vec<Value>, &'static str> {
    let mut portable = Vec::new();
    for mut item in history {
        match item["role"].as_str() {
            Some("user") if item["content"].is_string() => portable.push(item),
            Some("assistant") => {
                let calls = item
                    .as_object_mut()
                    .and_then(|fields| fields.remove("tool_calls"));
                if item["content"].is_string() {
                    portable.push(item);
                } else if !item["content"].is_null() {
                    return Err("unsupported assistant content in Chat provider history");
                }
                if let Some(calls) = calls {
                    for call in calls.as_array().ok_or("invalid settled Chat tool batch")? {
                        if call["type"] != "function" {
                            return Err("unsupported tool in published Chat history");
                        }
                        portable.push(json!({
                            "type":"function_call", "call_id":required_text(call, "id")?,
                            "name":required_text(&call["function"], "name")?,
                            "arguments":required_text(&call["function"], "arguments")?,
                        }));
                    }
                }
            }
            Some("tool") => portable.push(json!({
                "type":"function_call_output", "call_id":required_text(&item, "tool_call_id")?,
                "output":required_text(&item, "content")?,
            })),
            _ => return Err("unsupported Chat provider history"),
        }
    }
    Ok(portable)
}

fn responses_to_chat(history: Vec<Value>) -> Result<Vec<Value>, &'static str> {
    let mut portable: Vec<Value> = Vec::new();
    for item in history {
        match item["type"].as_str() {
            Some("function_call") => {
                if portable
                    .last()
                    .is_none_or(|entry| entry["role"] != "assistant")
                {
                    portable.push(json!({"role":"assistant", "content":null}));
                }
                let assistant = portable
                    .last_mut()
                    .ok_or("missing settled assistant turn")?;
                if !assistant["tool_calls"].is_array() {
                    assistant["tool_calls"] = json!([]);
                }
                assistant["tool_calls"].as_array_mut().ok_or("missing settled tool batch")?.push(json!({
                    "type":"function", "id":required_text(&item, "call_id")?,
                    "function":{"name":required_text(&item, "name")?, "arguments":required_text(&item, "arguments")?},
                }));
            }
            Some("function_call_output") => portable.push(json!({
                "role":"tool", "tool_call_id":required_text(&item, "call_id")?,
                "content":required_text(&item, "output")?,
            })),
            None if matches!(item["role"].as_str(), Some("assistant" | "user"))
                && item["content"].is_string() =>
            {
                portable.push(item)
            }
            _ => return Err("unsupported Responses provider history"),
        }
    }
    Ok(portable)
}

pub(crate) fn apply_openai_stateless(body: &mut Value) {
    body["include"] = json!(["reasoning.encrypted_content"]);
    // The provider-owned parameter policy filters unsupported reasoning
    // controls for the selected model before the physical request.
    body["reasoning"] = json!({"context":"all_turns", "summary":"auto"});
    if let Some(tools) = body.get_mut("tools").and_then(Value::as_array_mut) {
        for tool in tools {
            // Mounted MCP schemas can legitimately have optional fields.
            tool["strict"] = json!(false);
        }
    }
}

pub(crate) struct ReplyProjection {
    tail: String,
    pub(crate) invented_turn: bool,
}

impl ReplyProjection {
    pub(crate) fn send(
        self,
        output: &mut impl Write,
        terminal_text: Option<&str>,
    ) -> Result<(), &'static str> {
        send(
            output,
            json!({"kind":"reply-projection","tail":self.tail,"reply":terminal_text.map(project)}),
        )
    }
}

pub(crate) struct ProviderTurn {
    pub(crate) assistant: Option<Value>,
    pub(crate) thought: Option<ChatThought>,
    pub(crate) calls: Vec<Value>,
    pub(crate) text: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(mode: ChatReasoningMode, required: bool) -> ChatLoopProfile {
        ChatLoopProfile {
            system_role: "user".to_owned(),
            thinking_tags: ("<thinking>".to_owned(), "</thinking>".to_owned()),
            reasoning_mode: mode,
            requires_reasoning_field: required,
        }
    }

    #[test]
    fn chat_profile_projects_reasoning_separately_from_public_history() {
        let history = [json!({"role":"assistant","content":"public","tool_calls":[]})];
        let private = BTreeMap::from([(
            0,
            ChatThought {
                text: "private".to_owned(),
                field: Some("reasoning"),
            },
        )]);
        let auto = profile(ChatReasoningMode::Auto, false);
        let body = Protocol::Chat.routed_body(&history, "rules", &[], false, Some(&auto), &private);
        assert_eq!(body["messages"][0]["role"], "user");
        assert_eq!(body["messages"][1]["content"], "public");
        assert_eq!(body["messages"][1]["reasoning"], "private");
        assert!(body["messages"][1].get("reasoning_content").is_none());
        let tagged = profile(ChatReasoningMode::Tags, false);
        let body =
            Protocol::Chat.routed_body(&history, "rules", &[], false, Some(&tagged), &private);
        assert_eq!(
            body["messages"][1]["content"],
            "<thinking>\nprivate\n</thinking>\n\npublic"
        );
        let secondary = Protocol::Chat.routed_body(
            &history,
            "rules",
            &[],
            false,
            Some(&tagged),
            &BTreeMap::new(),
        );
        assert_eq!(secondary["messages"][1], history[0]);
    }

    #[test]
    fn current_chat_requires_empty_reasoning_but_historical_chat_does_not() {
        let tool_turn = [json!({"role":"assistant","content":"","tool_calls":[{"id":"call-1"}]})];
        let empty = BTreeMap::from([(
            0,
            ChatThought {
                text: String::new(),
                field: None,
            },
        )]);
        let required = profile(ChatReasoningMode::ReasoningContent, true);
        assert!(required.valid());
        let body =
            Protocol::Chat.routed_body(&tool_turn, "rules", &[], false, Some(&required), &empty);
        assert_eq!(body["messages"][1]["reasoning_content"], "");
        let body = Protocol::Chat.routed_body(&tool_turn, "rules", &[], false, None, &empty);
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1], tool_turn[0]);
    }

    #[test]
    fn protocol_switch_preserves_settled_tool_identities_and_drops_private_state() {
        let chat = vec![
            json!({"role":"user","content":"Synthetic request"}),
            json!({"role":"assistant","content":"Observe",
                "reasoning_content":"private-chat",
                "tool_calls":[{"type":"function","id":"c1","function":{"name":"read","arguments":"{}"}},
                              {"type":"function","id":"c2","function":{"name":"read","arguments":"{}"}}]}),
            json!({"role":"tool","tool_call_id":"c1","content":"receipt-one"}),
            json!({"role":"tool","tool_call_id":"c2","content":"receipt-two"}),
        ];
        let mut responses = Protocol::Chat
            .switch_history(Protocol::Responses, chat, false)
            .unwrap();
        assert_eq!(responses[2]["call_id"], "c1");
        assert_eq!(responses[3]["call_id"], "c2");
        assert_eq!(responses[4]["output"], "receipt-one");
        assert_eq!(responses[5]["output"], "receipt-two");
        assert!(
            !serde_json::to_string(&responses)
                .unwrap()
                .contains("private-chat")
        );
        responses.insert(1, json!({"type":"reasoning","id":"private-responses"}));
        responses.insert(2, json!({"type":"message","phase":"commentary","id":"private-commentary",
                                   "role":"assistant","content":[{"type":"output_text","text":"Never share"}]}));
        let chat = Protocol::Responses
            .switch_history(Protocol::Chat, responses, true)
            .unwrap();
        assert_eq!(chat[1]["content"], "Observe");
        assert_eq!(chat[1]["tool_calls"][1]["id"], "c2");
        assert_eq!(chat[2]["content"], "receipt-one");
        assert_eq!(chat[3]["tool_call_id"], "c2");
        assert!(!serde_json::to_string(&chat).unwrap().contains("private"));
    }
}
