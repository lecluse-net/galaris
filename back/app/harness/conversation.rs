use std::collections::BTreeSet;
use std::io::{BufRead, Write};

use galaris_llm::responses::{collect_items, exact_call};
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::provider_turn::{Protocol, apply_openai_stateless};

const MAX_OUTPUT_TOKENS: u64 = 512;

#[derive(Deserialize)]
struct Turn {
    input: Vec<Value>,
    instructions: String,
    #[serde(default)]
    task_uris: Vec<String>,
    replay: Option<Vec<Value>>,
    task_run: Option<NewTask>,
    #[serde(default)]
    protocol: Protocol,
    #[serde(default)]
    project_reply: bool,
    #[serde(default)]
    openai_responses: bool,
}

#[derive(Deserialize, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct NewTask {
    objective: String,
    label: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selector {
    task_id: String,
}

fn read_calls(
    items: &[Value],
    task_uris: &[String],
) -> Result<Vec<(String, String)>, &'static str> {
    let mut remaining: BTreeSet<&str> = task_uris.iter().map(String::as_str).collect();
    let mut item_ids = BTreeSet::new();
    let mut call_ids = BTreeSet::new();
    let mut calls = Vec::new();
    for call in items.iter().filter(|item| item["type"] == "function_call") {
        let item_id = call["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or("invalid tool item identity")?;
        let call_id = call["call_id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 128)
            .ok_or("invalid conversation read identity")?;
        if call["name"] != "task_get"
            || call["status"] != "completed"
            || !item_ids.insert(item_id)
            || !call_ids.insert(call_id)
        {
            return Err("expected a distinct completed task_get call");
        }
        let arguments: Selector =
            serde_json::from_str(call["arguments"].as_str().ok_or("missing read arguments")?)
                .map_err(|_| "invalid conversation read arguments")?;
        if !remaining.remove(arguments.task_id.as_str()) {
            return Err("task_get targeted an unrequested or repeated Task");
        }
        calls.push((call_id.to_owned(), arguments.task_id));
    }
    if !remaining.is_empty() {
        return Err("the model omitted a requested Task");
    }
    Ok(calls)
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let mut turn: Turn =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid conversation read turn")?;
    if turn.openai_responses
        && (!matches!(turn.protocol, Protocol::Responses) || turn.task_run.is_some())
    {
        return Err("The stateless OpenAI read route requires Responses");
    }
    if let Some(task) = &turn.task_run {
        return create_task(input, output, &turn, task);
    }
    if !(1..=2).contains(&turn.task_uris.len())
        || (turn.task_uris.len() == 2 && turn.task_uris[0] == turn.task_uris[1])
    {
        return Err("invalid conversation read targets");
    }
    let items = if let Some(items) = turn.replay.take() {
        items
    } else if matches!(turn.protocol, Protocol::Chat) {
        let tool = read_tool(&turn.task_uris);
        let mut body = turn.protocol.body(&turn.input, &turn.instructions, &[tool]);
        body["max_tokens"] = json!(MAX_OUTPUT_TOKENS);
        body["parallel_tool_calls"] = json!(turn.task_uris.len() == 2);
        send(output, json!({"kind":"infer","body":body}))?;
        let reply = turn
            .protocol
            .collect(input, output, turn.task_uris.len(), false)?;
        reply.assistant.into_iter().chain(reply.calls).collect()
    } else {
        let mut body = json!({
            "input":turn.input, "instructions":turn.instructions, "stream":true, "store":false,
            "max_output_tokens":MAX_OUTPUT_TOKENS,
            "tools":[read_tool(&turn.task_uris)],
            "tool_choice":{"type":"function","name":"task_get"}
        });
        if turn.task_uris.len() == 2 {
            body["tool_choice"] = json!("required");
            body["parallel_tool_calls"] = json!(true);
        }
        if turn.openai_responses {
            apply_openai_stateless(&mut body);
        }
        send(output, json!({"kind":"infer","body":body}))?;
        collect_items(input, output)?
    };
    let calls = read_calls(&items, &turn.task_uris)?;
    let chat_assistant = if matches!(turn.protocol, Protocol::Chat) {
        let mut messages = items.iter().filter(|item| item["role"] == "assistant");
        let message = messages.next().ok_or("missing saved Chat tool request")?;
        let sent = message["tool_calls"]
            .as_array()
            .ok_or("missing saved Chat tool calls")?;
        let correct = sent.len() == calls.len()
            && sent
                .iter()
                .zip(items.iter().filter(|item| item["type"] == "function_call"))
                .all(|(actual, expected)| {
                    actual["id"] == expected["call_id"]
                        && actual["type"] == "function"
                        && actual["function"]["name"] == expected["name"]
                        && actual["function"]["arguments"] == expected["arguments"]
                });
        if !correct || messages.next().is_some() {
            return Err("the saved Chat tool request differs from the admitted reads");
        }
        Some(message.clone())
    } else {
        None
    };
    let mut receipts = Vec::with_capacity(calls.len());
    for (index, (call_id, task_uri)) in calls.iter().enumerate() {
        let mut frame = json!({"kind":"read","call_id":call_id,"task_uri":task_uri});
        if index == 0 {
            frame["items"] = json!(items);
        }
        send(output, frame)?;
        let receipt = receive(input)?;
        let content = receipt["content"]
            .as_str()
            .ok_or("invalid conversation read receipt")?;
        receipts.push(turn.protocol.receipt(call_id, content));
    }
    if let Some(assistant) = chat_assistant {
        turn.input.push(assistant);
        turn.input.extend(receipts);
        let mut body = turn.protocol.body(&turn.input, &turn.instructions, &[]);
        body["max_tokens"] = json!(MAX_OUTPUT_TOKENS);
        send(output, json!({"kind":"infer","body":body}))?;
        return complete_read_reply(input, output, &turn);
    }
    if turn.openai_responses {
        turn.input.extend(
            items
                .iter()
                .filter_map(|item| galaris_llm::responses::replay_item(item, Some(false))),
        );
    } else {
        turn.input.extend(items);
    }
    turn.input.extend(receipts);
    let mut body = json!({
        "input":turn.input, "instructions":turn.instructions, "stream":true, "store":false,
        "max_output_tokens":MAX_OUTPUT_TOKENS,
    });
    if turn.openai_responses {
        apply_openai_stateless(&mut body);
    }
    send(output, json!({"kind":"infer","body":body}))?;
    complete_read_reply(input, output, &turn)
}

fn complete_read_reply(
    input: &mut impl BufRead,
    output: &mut impl Write,
    turn: &Turn,
) -> Result<(), &'static str> {
    let reply = if turn.project_reply {
        let (reply, projection) = turn.protocol.collect_reply(input, output, 0, false)?;
        projection.send(output, Some(&reply.text))?;
        reply
    } else {
        turn.protocol.collect(input, output, 0, false)?
    };
    if reply.text.trim().is_empty() {
        return Err("the conversation returned no final text");
    }
    send(output, json!({"kind":"complete","text":reply.text}))
}

fn read_tool(task_uris: &[String]) -> Value {
    json!({"type":"function","name":"task_get","description":"Read one of the exact Tasks requested.",
           "parameters":{"type":"object","properties":{"task_id":{"type":"string","enum":task_uris}},
                         "required":["task_id"],"additionalProperties":false}})
}

fn create_task(
    input: &mut impl BufRead,
    output: &mut impl Write,
    turn: &Turn,
    task: &NewTask,
) -> Result<(), &'static str> {
    if !turn.task_uris.is_empty() || task.label.is_empty() || task.objective.is_empty() {
        return Err("invalid Task creation input");
    }
    let response;
    let items = if let Some(items) = &turn.replay {
        items
    } else {
        send(
            output,
            json!({"kind":"infer","body":{
                "input":turn.input,"instructions":turn.instructions,"stream":true,"store":false,
                "max_output_tokens":MAX_OUTPUT_TOKENS,"parallel_tool_calls":false,
                "tools":[{"type":"function","name":"task_run","description":"Submit the requested new Task.",
                    "parameters":{"type":"object","properties":{
                        "objective":{"type":"string","enum":[task.objective]},
                        "label":{"type":"string","enum":[task.label]}},
                        "required":["objective","label"],"additionalProperties":false}}],
                "tool_choice":{"type":"function","name":"task_run"}
            }}),
        )?;
        response = collect_items(input, output)?;
        &response
    };
    let (call_id, arguments) = exact_call(items, "task_run")?;
    let arguments: NewTask =
        serde_json::from_str(arguments).map_err(|_| "invalid Task arguments")?;
    if arguments != *task {
        return Err("the model changed the authorized Task arguments");
    }
    send(
        output,
        json!({"kind":"create_task","call_id":call_id,"items":items}),
    )?;
    let result = receive(input)?;
    let kind = match result["kind"].as_str() {
        Some("awaiting_approval") => "awaiting_approval",
        Some("denied") => "denied",
        Some("created")
            if result["resource_uri"]
                .as_str()
                .is_some_and(|uri| uri.starts_with("galaris://task/")) =>
        {
            "created"
        }
        _ => return Err("missing Task creation outcome"),
    };
    send(output, json!({"kind":kind}))
}
