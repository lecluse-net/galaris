//! Bounded inference and callback loop for effect-free recording tools.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, Write},
};

use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::structured::{Call, OUTPUT_TOOL};
use crate::structured_wire::{History, Wire};

#[derive(Deserialize)]
struct Request {
    wire: Wire,
    tools: Vec<Value>,
    request_limit: usize,
    tool_limit: usize,
    #[serde(default)]
    output_tool: Option<Value>,
}

fn retry(counts: &mut BTreeMap<String, usize>, key: &str) -> Result<(), &'static str> {
    let count = counts.entry(key.to_owned()).or_default();
    if *count > 0 {
        return Err("The recording tool exhausted its correction budget.");
    }
    *count += 1;
    Ok(())
}

fn validate_output(
    input: &mut impl BufRead,
    output: &mut impl Write,
    call: &Call,
) -> Result<Result<Value, String>, &'static str> {
    let arguments = serde_json::from_str::<Value>(&call.serialized_arguments())
        .ok()
        .filter(Value::is_object);
    let Some(arguments) = arguments else {
        return Ok(Err("Return a JSON object matching the final result schema.".to_owned()));
    };
    send(output, json!({"kind":"validate","id":call.id,"output":arguments}))?;
    let verdict = receive(input)?;
    if verdict["id"] != call.id {
        return Err("The final result verdict does not match the provider call.");
    }
    match verdict["kind"].as_str() {
        Some("accepted") if verdict["output"].is_object() => Ok(Ok(verdict["output"].clone())),
        Some("invalid") => Ok(Err(verdict["feedback"]
            .as_str()
            .unwrap_or("Correct the final result arguments.")
            .chars()
            .take(2000)
            .collect())),
        _ => Err("The recording loop received no final result verdict."),
    }
}

fn run_loop(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let mut request: Request =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid recording tool request")?;
    let mut names = BTreeSet::new();
    for tool in &request.tools {
        let name = tool["name"]
            .as_str()
            .filter(|name| !name.is_empty())
            .ok_or("invalid recording tool name")?;
        if !names.insert(name.to_owned()) || !tool["parameters"].is_object() {
            return Err("invalid or duplicate recording tool");
        }
    }
    let structured = if let Some(output_tool) = request.output_tool {
        if names.contains(OUTPUT_TOOL)
            || output_tool["name"] != OUTPUT_TOOL
            || output_tool["parameters"]["type"] != "object"
        {
            return Err("invalid recording output tool");
        }
        request.tools.push(output_tool);
        true
    } else {
        false
    };
    let mut history = History::default();
    let mut observed = Vec::new();
    let mut used_ids = BTreeSet::new();
    let mut remaining = request.tool_limit;
    let mut retries = BTreeMap::new();
    for _ in 0..request.request_limit {
        send(output, json!({"kind":"infer"}))?;
        let reply = history.reply_with_tools(input, output, &request.wire, &request.tools)?;
        if reply.calls.is_empty() {
            if !structured
                && let Some(text) = reply.text.filter(|text| !text.trim().is_empty())
            {
                return send(
                    output,
                    json!({
                        "kind":"complete","output":text,"calls":observed,"transcript":history.transcript(),
                    }),
                );
            }
            let (key, guidance) = if structured {
                (OUTPUT_TOOL, "Call final_result or an available recording tool.")
            } else {
                ("", "Return a text answer or call an available recording tool.")
            };
            retry(&mut retries, key)?;
            history.answer(None, guidance, false);
            continue;
        }
        for call in &reply.calls {
            if call.id.is_empty() || !used_ids.insert(call.id.clone()) {
                return Err(
                    "The provider returned an invalid or repeated recording tool identity.",
                );
            }
        }
        if structured && let Some(call) = reply.calls.iter().find(|call| call.name == OUTPUT_TOOL) {
            if reply.calls.len() != 1 {
                retry(&mut retries, OUTPUT_TOOL)?;
                history.answer(None, "Call final_result alone, after all reads are complete.", true);
                continue;
            }
            match validate_output(input, output, call)? {
                Ok(result) => return send(output, json!({
                    "kind":"complete","output":result,"calls":observed,
                    "transcript":history.transcript(),
                })),
                Err(feedback) => {
                    retry(&mut retries, OUTPUT_TOOL)?;
                    history.receipt(&call.id, feedback);
                    continue;
                }
            }
        }
        let mut batch = Vec::new();
        for call in &reply.calls {
            let raw = call.serialized_arguments();
            let parsed = serde_json::from_str::<Value>(&raw).ok();
            observed.push(json!({"name":call.name,"arguments":parsed.as_ref().cloned().unwrap_or_else(|| json!({"raw":raw}))}));
            let correction = if !names.contains(call.name.as_str()) {
                retry(&mut retries, "")?;
                Some("Unknown tool. Select one of the available recording tools.".to_owned())
            } else if let Some(arguments) = parsed.filter(Value::is_object) {
                send(
                    output,
                    json!({"kind":"prepare","id":call.id,"name":call.name,"arguments":arguments}),
                )?;
                let prepared = receive(input)?;
                if prepared["id"] != call.id {
                    return Err("The recording preparation does not match the admitted tool call.");
                }
                match prepared["kind"].as_str() {
                    Some("prepared") => None,
                    Some("invalid") => {
                        retry(&mut retries, &call.name)?;
                        Some(
                            prepared["feedback"]
                                .as_str()
                                .unwrap_or("Correct the arguments.")
                                .chars()
                                .take(2000)
                                .collect(),
                        )
                    }
                    _ => return Err("The recording tool returned no argument verdict."),
                }
            } else {
                retry(&mut retries, &call.name)?;
                Some(
                    "Correct the arguments. Provide a JSON object matching the tool schema."
                        .to_owned(),
                )
            };
            batch.push((call, correction));
        }
        // Check the validated batch before spending its budget or invoking a callback.
        if batch
            .iter()
            .filter(|(_, correction)| correction.is_none())
            .count()
            > remaining
        {
            return Err("The recording tool call budget was exceeded.");
        }
        for (call, correction) in batch {
            let content = if let Some(correction) = correction {
                correction
            } else {
                send(output, json!({"kind":"tool","id":call.id,"name":call.name}))?;
                let result = receive(input)?;
                if result["id"] != call.id
                    || result["kind"] != "accepted"
                    || result.get("output").is_none()
                {
                    return Err("The recording receipt does not match the admitted tool call.");
                }
                remaining -= 1;
                match &result["output"] {
                    Value::String(text) => text.clone(),
                    value => value.to_string(),
                }
            };
            history.receipt(&call.id, content);
        }
    }
    Err("The recording inference request budget was exhausted.")
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    match run_loop(input, output) {
        Ok(()) => Ok(()),
        Err(error) => send(output, json!({"kind":"failed","error":error})),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_frames(frames: Vec<Value>, limit: usize) -> Vec<Value> {
        run_request(json!({
            "wire":{"prompt":"Record","system_prompt":"","schema":{},"parameters":{}},
            "tools":[{"name":"record","parameters":{"type":"object"}}],
            "request_limit":3,"tool_limit":limit,
        }), frames)
    }

    fn run_request(request: Value, frames: Vec<Value>) -> Vec<Value> {
        let mut input = Vec::new();
        for frame in std::iter::once(request).chain(frames) {
            send(&mut input, frame).unwrap();
        }
        let mut output = Vec::new();
        run(&mut input.as_slice(), &mut output).unwrap();
        String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn route() -> Value {
        json!({"kind":"route","protocol":"chat","model":"synthetic","system_role":"system",
            "force_tool":false,"thinking_tags":["<think>","</think>"]})
    }

    #[test]
    fn an_over_budget_batch_never_dispatches_its_first_tool() {
        let frames = run_frames(
            vec![
                route(),
                json!({"kind":"response","text":null,"calls":[
                    {"id":"1","name":"record","arguments":{}},{"id":"2","name":"record","arguments":{}}
                ]}),
                json!({"kind":"prepared","id":"1"}),
                json!({"kind":"prepared","id":"2"}),
            ],
            1,
        );
        assert!(frames.iter().all(|frame| frame["kind"] != "tool"));
        assert_eq!(frames.last().unwrap()["kind"], "failed");
    }

    #[test]
    fn rejected_proposals_keep_their_receipts_but_never_dispatch() {
        let frames = run_frames(
            vec![
                route(),
                json!({"kind":"response","text":null,"calls":[
                    {"id":"unknown","name":"invented","arguments":{}},{"id":"bad","name":"record","arguments":"{"}
                ]}),
                route(),
                json!({"kind":"response","text":null,"calls":[{"id":"ok","name":"record","arguments":{"value":7}}]}),
                json!({"kind":"prepared","id":"ok"}),
                json!({"kind":"accepted","id":"ok","output":{"recorded":true}}),
                route(),
                json!({"kind":"response","text":"Done.","calls":[]}),
            ],
            1,
        );
        let dispatched: Vec<_> = frames
            .iter()
            .filter(|frame| frame["kind"] == "tool")
            .collect();
        assert_eq!(dispatched.len(), 1);
        assert_eq!(dispatched[0]["id"], "ok");
        let terminal = frames.last().unwrap();
        assert_eq!(terminal["kind"], "complete");
        assert_eq!(terminal["calls"].as_array().unwrap().len(), 3);
        assert_eq!(
            terminal["transcript"][0]["tool_receipts"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn structured_answer_completes_only_alone_after_host_validation() {
        let request = json!({
            "wire":{"prompt":"Record","system_prompt":"","schema":{},"parameters":{"max_tokens":20}},
            "tools":[{"name":"record","parameters":{"type":"object"}}],
            "output_tool":{"name":"final_result","parameters":{"type":"object"}},
            "request_limit":2,"tool_limit":0,
        });
        let frames = run_request(request, vec![
            route(),
            json!({"kind":"response","text":"ignored","calls":[
                {"id":"1","name":"record","arguments":{}},{"id":"2","name":"final_result","arguments":{}}
            ]}),
            route(),
            json!({"kind":"response","text":null,"calls":[
                {"id":"3","name":"final_result","arguments":{"value":"raw"}}
            ]}),
            json!({"kind":"accepted","id":"3","output":{"value":"validated"}}),
        ]);
        assert!(frames.iter().all(|frame| frame["kind"] != "tool" && frame["kind"] != "prepare"));
        let validations: Vec<_> = frames.iter().filter(|frame| frame["kind"] == "validate").collect();
        assert_eq!(validations.len(), 1);
        assert_eq!(validations[0]["output"], json!({"value":"raw"}));
        let terminal = frames.last().unwrap();
        assert_eq!(terminal["kind"], "complete");
        assert_eq!(terminal["output"], json!({"value":"validated"}));
        assert_eq!(terminal["calls"], json!([]));
    }
}
