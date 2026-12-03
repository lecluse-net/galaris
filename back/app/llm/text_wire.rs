//! Render an admitted, tool-free text request for the provider gateway.

use std::io::{BufRead, Write};

use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Map, Value, json};

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Protocol {
    Chat,
    Responses,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum SystemRole {
    System,
    Developer,
    User,
}

#[derive(Deserialize)]
struct Request {
    protocol: Protocol,
    model: String,
    prompt: String,
    system_prompt: String,
    system_role: SystemRole,
    parameters: Map<String, Value>,
    store: Option<bool>,
    reasoning_summary: Option<String>,
}

fn build(request: Request) -> Value {
    let responses = matches!(request.protocol, Protocol::Responses);
    let mut body = Map::new();
    for (name, value) in request.parameters {
        // The text port cannot grant tools, select a different model or switch protocols.
        let key = match name.as_str() {
            "temperature" | "top_p" => &name,
            "max_tokens" if responses => "max_output_tokens",
            "max_tokens" | "presence_penalty" | "frequency_penalty" | "seed" | "stop_sequences"
                if !responses =>
            {
                if name == "stop_sequences" {
                    "stop"
                } else {
                    &name
                }
            }
            _ => continue,
        };
        if !value.is_null() {
            body.insert(key.into(), value);
        }
    }
    let mut messages = Vec::new();
    if !request.system_prompt.is_empty() {
        let role = match request.system_role {
            SystemRole::System => "system",
            SystemRole::Developer => "developer",
            SystemRole::User => "user",
        };
        messages.push(json!({"role": role, "content": request.system_prompt}));
    }
    messages.push(json!({"role": "user", "content": request.prompt}));
    body.insert("model".into(), json!(request.model));
    body.insert("stream".into(), true.into());
    body.insert(
        if responses { "input" } else { "messages" }.into(),
        json!(messages),
    );
    if responses {
        if let Some(store) = request.store {
            body.insert("store".into(), store.into());
        }
        if let Some(summary) = request.reasoning_summary {
            body.insert("reasoning".into(), json!({"summary": summary}));
        }
    } else {
        body.insert("stream_options".into(), json!({"include_usage": true}));
    }
    Value::Object(body)
}

pub(crate) fn standalone_openai_body(
    model: String, prompt: String, instructions: String, effort: Option<&str>,
) -> Value {
    let mut body = build(Request {
        protocol: Protocol::Responses,
        model,
        prompt,
        system_prompt: instructions,
        system_role: SystemRole::System,
        parameters: Map::new(),
        store: Some(false),
        reasoning_summary: None,
    });
    if let Some(effort) = effort {
        body["reasoning"] = json!({"effort": effort});
    }
    body
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let request =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid native text request")?;
    send(output, json!({"kind": "request", "body": build(request)}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(protocol: &str) -> Value {
        build(serde_json::from_value(json!({
            "protocol":protocol, "model":"admitted", "prompt":"bonjour", "system_prompt":"instructions",
            "system_role":"developer", "store":false, "reasoning_summary":"auto",
            "parameters":{"model":"other","stream":false,"tools":[{}],"max_tokens":64,"temperature":0.2,"seed":5}
        })).unwrap())
    }

    #[test]
    fn renders_both_protocols_without_allowing_parameters_to_override_the_envelope() {
        let chat = body("chat");
        let responses = body("responses");
        for (body, messages) in [(&chat, "messages"), (&responses, "input")] {
            assert_eq!(body["model"], "admitted");
            assert_eq!(body["stream"], true);
            assert!(body.get("tools").is_none());
            assert_eq!(body[messages][0]["role"], "developer");
            assert_eq!(body[messages][1]["content"], "bonjour");
            assert_eq!(body["temperature"], 0.2);
        }
        assert_eq!(chat["max_tokens"], 64);
        assert_eq!(chat["seed"], 5);
        assert_eq!(chat["stream_options"]["include_usage"], true);
        assert_eq!(responses["max_output_tokens"], 64);
        assert!(responses.get("seed").is_none());
        assert_eq!(responses["store"], false);
        assert_eq!(responses["reasoning"]["summary"], "auto");
    }
}
