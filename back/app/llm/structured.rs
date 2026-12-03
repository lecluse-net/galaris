//! Bounded model-output loop over the admitted provider gateway.

use std::io::{BufRead, Write};

use galaris_runtime_protocol::{receive, send};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::structured_wire::{History, Wire};

pub(crate) const OUTPUT_TOOL: &str = "final_result";

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Mode {
    Tool,
    Prompted,
    Text,
}

#[derive(Deserialize)]
pub struct Request {
    mode: Mode,
    request_limit: usize,
    output_retries: usize,
    wire: Option<Wire>,
    #[serde(default)]
    recover_unexpected_calls: bool,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Reply {
    pub(crate) text: Option<String>,
    pub(crate) calls: Vec<Call>,
    #[serde(default)]
    pub(crate) reasoning: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reasoning_field: Option<String>,
    #[serde(default)]
    pub(crate) reasoning_items: Vec<Value>,
    #[serde(default, skip_serializing)]
    pub(crate) response_items: Vec<Value>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Call {
    pub(crate) id: String,
    pub(crate) name: String,
    arguments: Value,
}

impl Call {
    pub(crate) fn serialized_arguments(&self) -> String {
        match &self.arguments {
            Value::String(raw) => raw.clone(),
            value => value.to_string(),
        }
    }
}

pub(crate) fn prompted_json(text: &str) -> Option<Value> {
    if let Ok(value) = serde_json::from_str(text) {
        return Some(value);
    }
    for frame in text.split("```").skip(1).step_by(2) {
        if let Some((language, body)) = frame.split_once('\n')
            && language
                .trim_end_matches('\r')
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_')
            && let Ok(value) = serde_json::from_str(body)
        {
            return Some(value);
        }
    }
    None
}

pub(crate) fn decode_reply(response: Value) -> Result<Reply, &'static str> {
    if response["kind"] != "response" {
        return Err("missing structured model response");
    }
    serde_json::from_value(response).map_err(|_| "invalid structured model response")
}

fn candidate(
    mode: &Mode,
    reply: &Reply,
    output_key: Option<&str>,
) -> Result<(Option<Value>, Option<String>), &'static str> {
    match (mode, reply.calls.as_slice()) {
        (Mode::Tool, [call]) if call.name == OUTPUT_TOOL && !call.id.is_empty() => {
            let value = match &call.arguments {
                Value::String(raw) => serde_json::from_str(raw).ok(),
                value => Some(value.clone()),
            };
            let value = match output_key {
                Some(key) => value.and_then(|value| {
                    let mut fields = match value {
                        Value::Object(fields) if fields.len() == 1 => fields,
                        _ => return None,
                    };
                    fields.remove(key)
                }),
                None => value,
            };
            Ok((value, Some(call.id.clone())))
        }
        (Mode::Prompted, []) => Ok((reply.text.as_deref().and_then(prompted_json), None)),
        (Mode::Text, []) => Ok((reply.text.clone().map(Value::String), None)),
        (_, []) => Ok((None, None)),
        _ => Err("unexpected tool calls in model output"),
    }
}

fn normalize(
    input: &mut impl BufRead,
    output: &mut impl Write,
    candidate: Value,
) -> Result<Result<Value, Option<String>>, &'static str> {
    send(output, json!({"kind":"validate","output":candidate}))?;
    let verdict = receive(input)?;
    match verdict["kind"].as_str() {
        Some("accepted") if verdict.get("output").is_some() => Ok(Ok(verdict["output"].clone())),
        Some("invalid") => Ok(Err(verdict["feedback"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(2000).collect()))),
        _ => Err("unexpected structured output validation result"),
    }
}

pub fn run(
    input: &mut impl BufRead,
    output: &mut impl Write,
    request: &Request,
    accept_candidate: impl Fn(&Value) -> bool,
    validate_output: impl Fn(&Value) -> Result<(), &'static str>,
    invalid_output: &'static str,
) -> Result<(), &'static str> {
    let attempts = request
        .request_limit
        .min(request.output_retries.saturating_add(1));
    let mut history = History::default();
    for index in 0..attempts {
        send(output, json!({"kind":"infer"}))?;
        let reply = if let Some(wire) = &request.wire {
            history.reply(input, output, wire, &request.mode)?
        } else {
            decode_reply(receive(input)?)?
        };
        let output_key = request
            .wire
            .as_ref()
            .and_then(|wire| wire.output_key.as_deref());
        let (candidate, identity) = match candidate(&request.mode, &reply, output_key) {
            Ok(result) => result,
            Err(_) if request.recover_unexpected_calls && request.wire.is_some() => (None, None),
            Err(error) => return Err(error),
        };
        let mut feedback = invalid_output.to_owned();
        if let Some(candidate) = candidate.filter(|value| accept_candidate(value)) {
            match normalize(input, output, candidate)? {
                Err(Some(reason)) => feedback = reason,
                Err(None) => {}
                Ok(result) => match validate_output(&result) {
                    Ok(()) => {
                        let mut terminal =
                            json!({"kind":"complete","output":result,"call_id":identity});
                        if request.wire.is_some() {
                            if identity.is_some() {
                                history.answer(
                                    identity.as_deref(),
                                    "Final result processed.",
                                    false,
                                );
                            }
                            terminal["transcript"] = history.transcript();
                        }
                        return send(output, terminal);
                    }
                    Err(error) => feedback = error.to_owned(),
                },
            }
        }
        if index + 1 < attempts {
            if request.wire.is_some() {
                history.answer(
                    identity.as_deref(),
                    &feedback,
                    request.recover_unexpected_calls,
                );
            } else {
                send(
                    output,
                    json!({"kind":"retry","call_id":identity,"feedback":feedback}),
                )?;
            }
        }
    }
    send(output, json!({"kind":"exhausted"}))
}

pub fn run_generic(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let mut request: Request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid structured inference request")?;
    if request.wire.is_none() {
        return Err("generic structured inference requires a provider wire");
    }
    request.recover_unexpected_calls = true;
    run(
        input,
        output,
        &request,
        |_| true,
        |_| Ok(()),
        "Return a single result matching the requested output contract. No other tools are available.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_null_is_a_value_but_a_missing_or_malformed_payload_is_not() {
        let decode = |arguments| Reply {
            text: None,
            calls: vec![Call {
                id: "output-1".into(),
                name: OUTPUT_TOOL.into(),
                arguments,
            }],
            reasoning: String::new(),
            reasoning_field: None,
            reasoning_items: vec![],
            response_items: vec![],
        };
        assert_eq!(
            candidate(
                &Mode::Tool,
                &decode(json!({"response":null})),
                Some("response")
            )
            .unwrap()
            .0,
            Some(Value::Null)
        );
        for missing in [
            json!({}),
            json!("not valid JSON"),
            json!({"response":null,"unexpected":true}),
        ] {
            assert_eq!(
                candidate(&Mode::Tool, &decode(missing), Some("response"))
                    .unwrap()
                    .0,
                None
            );
        }
        assert_eq!(
            prompted_json("Result:\n```json\n[1,2]\n```"),
            Some(json!([1, 2]))
        );
        assert_eq!(prompted_json("null"), Some(Value::Null));
    }
}
