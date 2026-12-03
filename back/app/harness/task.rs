use std::io::{BufRead, Write};

use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct TaskReadTurn {
    messages: Vec<Value>,
    tool: Value,
    task_uri: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskSelector {
    task_id: String,
}

fn choice(response: &Value) -> Result<&Value, &'static str> {
    match response["choices"].as_array().map(Vec::as_slice) {
        Some([choice]) if choice["message"]["role"] == "assistant" => Ok(choice),
        _ => Err("expected one assistant choice"),
    }
}

fn complete(choice: &Value) -> bool {
    choice["finish_reason"] == "stop"
        && choice["message"]["tool_calls"]
            .as_array()
            .is_none_or(Vec::is_empty)
        && choice["message"]["content"]
            .as_str()
            .is_some_and(|text| !text.trim().is_empty())
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let mut turn: TaskReadTurn =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid read turn inputs")?;
    send(
        output,
        json!({"kind":"infer", "body": {
            "messages":turn.messages, "tools":[turn.tool], "tool_choice":"auto"
        }}),
    )?;
    let response = receive(input)?;
    let first = choice(&response)?;
    if !complete(first) {
        let assistant = &first["message"];
        let call = match assistant["tool_calls"].as_array().map(Vec::as_slice) {
            Some([call]) if first["finish_reason"] == "tool_calls" => call,
            _ => return Err("expected one read request or a complete answer"),
        };
        let call_id = call["id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 128)
            .ok_or("invalid read identity")?;
        if call["type"] != "function" || call["function"]["name"] != turn.tool["function"]["name"] {
            return Err("tool outside the mounted read");
        }
        let arguments = call["function"]["arguments"]
            .as_str()
            .ok_or("missing read arguments")?;
        let selector: TaskSelector =
            serde_json::from_str(arguments).map_err(|_| "invalid read arguments")?;
        if selector.task_id != turn.task_uri {
            return Err("read outside the current task");
        }
        send(
            output,
            json!({"kind":"read", "call_id":call_id, "task_uri":selector.task_id}),
        )?;
        let receipt = receive(input)?;
        let content = receipt["content"].as_str().ok_or("invalid read receipt")?;
        // Keep the provider's original assistant message, including reasoning
        // fields DeepSeek expects in the corresponding continuation.
        turn.messages.push(assistant.clone());
        turn.messages
            .push(json!({"role":"tool", "tool_call_id":call_id, "content":content}));
        send(
            output,
            json!({"kind":"infer", "body":{
                "messages":turn.messages, "tools":[turn.tool], "tool_choice":"none"
            }}),
        )?;
        if !complete(choice(&receive(input)?)?) {
            return Err("expected a terminal text answer after the read");
        }
    }
    send(output, json!({"kind":"complete"}))
}
