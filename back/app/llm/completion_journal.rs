//! Project non-streaming provider responses without a second SDK invocation.

use std::io::{BufRead, Write};

use galaris_runtime_protocol::{receive, send};
use serde_json::{Value, json};

use crate::responses::is_reasoning_phase;

fn text(messages: &mut Vec<Value>, content: &Value, reasoning: bool, stream: String) {
    if let Some(content) = content.as_str().filter(|content| !content.is_empty()) {
        messages.push(json!({
            "type":if reasoning {"tool"} else {"text"}, "tool_name":reasoning.then_some("thinking"),
            "content":content,"stream_id":stream,"stream_mode":"snapshot",
        }));
    }
}

fn tool(messages: &mut Vec<Value>, id: &Value, name: &Value, arguments: &Value, stream: String) {
    if let (Some(id), Some(name), Some(arguments)) =
        (id.as_str(), name.as_str(), arguments.as_str())
    {
        messages.push(json!({
            "type":"tool","tool_name":name,"tool_call_external_id":id,
            "tool_arguments":serde_json::from_str::<Value>(arguments).ok().filter(Value::is_object),
            "content":arguments,"stream_id":stream,"stream_mode":"snapshot",
        }));
    }
}

fn project(protocol: &str, body: &Value) -> Result<Vec<Value>, &'static str> {
    let mut messages = Vec::new();
    match protocol {
        "chat" => {
            let choices = body["choices"].as_array().ok_or("missing Chat choices")?;
            let choice = choices
                .iter()
                .find(|item| item["index"] == 0)
                .or_else(|| choices.first())
                .ok_or("missing Chat choice")?;
            let message = &choice["message"];
            if !message.is_object() {
                return Err("missing Chat message");
            }
            text(
                &mut messages,
                message
                    .get("reasoning_content")
                    .filter(|value| value.is_string())
                    .unwrap_or(&message["reasoning"]),
                true,
                "thinking".into(),
            );
            text(&mut messages, &message["content"], false, "text".into());
            if let Some(calls) = message["tool_calls"].as_array() {
                for (index, call) in calls.iter().enumerate() {
                    if call["type"] == "function" {
                        tool(
                            &mut messages,
                            &call["id"],
                            &call["function"]["name"],
                            &call["function"]["arguments"],
                            format!("tool:{index}"),
                        );
                    }
                }
            }
        }
        "responses" => {
            let items = body["output"]
                .as_array()
                .ok_or("missing Responses output")?;
            for (index, item) in items.iter().enumerate() {
                match item["type"].as_str() {
                    Some("message") => {
                        let reasoning = is_reasoning_phase(&item["phase"]);
                        let kind = if reasoning { "thinking" } else { "text" };
                        for (part, section) in
                            item["content"].as_array().into_iter().flatten().enumerate()
                        {
                            if section["type"] == "output_text" {
                                text(
                                    &mut messages,
                                    &section["text"],
                                    reasoning,
                                    format!("{kind}:{index}:{part}"),
                                );
                            }
                        }
                    }
                    Some("reasoning") => {
                        let blocks = |key: &str| {
                            item[key]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|part| part["text"].as_str())
                                .collect::<Vec<_>>()
                                .join("\n\n")
                        };
                        let raw = blocks("content");
                        let reasoning = if raw.is_empty() {
                            blocks("summary")
                        } else {
                            raw
                        };
                        text(
                            &mut messages,
                            &json!(reasoning),
                            true,
                            format!("thinking:{index}"),
                        );
                    }
                    Some("function_call") => tool(
                        &mut messages,
                        &item["call_id"],
                        &item["name"],
                        &item["arguments"],
                        format!("tool:{index}"),
                    ),
                    _ => {}
                }
            }
        }
        _ => return Err("unknown completion protocol"),
    }
    Ok(messages)
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let frame = receive(input)?;
    match project(
        frame["protocol"].as_str().unwrap_or_default(),
        &frame["body"],
    ) {
        Ok(messages) => send(output, json!({"kind":"complete","messages":messages})),
        Err(message) => send(output, json!({"kind":"error","message":message})),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_primary_choice_and_preserves_unparseable_tool_arguments() {
        let body = json!({"choices":[
            {"index":1,"message":{"content":"other"}},
            {"index":0,"message":{"reasoning_content":"think","content":"answer","tool_calls":[{
                "id":"call_1","type":"function","function":{"name":"lookup","arguments":"{"}
            }]}}
        ]});
        let messages = project("chat", &body).unwrap();
        assert_eq!(messages[0]["tool_name"], "thinking");
        assert_eq!(messages[1]["content"], "answer");
        assert_eq!(messages[2]["tool_call_external_id"], "call_1");
        assert_eq!(messages[2]["content"], "{");
        assert!(messages[2]["tool_arguments"].is_null());
    }

    #[test]
    fn responses_uses_call_identity_and_ignores_encrypted_payloads() {
        let body = json!({"output":[
            {"type":"reasoning","encrypted_content":"opaque","summary":[{"text":"think"}]},
            {"type":"message","phase":"commentary","content":[{"type":"output_text","text":"internal"}]},
            {"type":"message","content":[{"type":"output_text","text":"answer"}]},
            {"type":"function_call","id":"item","call_id":"call_2","name":"read","arguments":"{\"q\":2}"}
        ]});
        let messages = project("responses", &body).unwrap();
        assert_eq!(messages[0]["content"], "think");
        assert_eq!(messages[1]["tool_name"], "thinking");
        assert_eq!(messages[1]["content"], "internal");
        assert_eq!(messages[2]["content"], "answer");
        assert_eq!(messages[3]["tool_call_external_id"], "call_2");
        assert_eq!(messages[3]["tool_arguments"], json!({"q":2}));
    }
}
