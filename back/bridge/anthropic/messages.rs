use crate::app::inference::contracts::InferenceError;
use axum::http::HeaderMap;
use reqwest::{RequestBuilder, header::HeaderValue};
use rig_core::{
    DynModel,
    driver::Model,
    operation::Completion,
    providers::anthropic::{AnthropicConfig, wire::ToolInputStreaming},
};
use url::Url;

pub(crate) fn connect(
    base_url: &str,
    api_key: String,
    model: String,
    transport: rig_reqwest::ReqwestClient,
) -> DynModel<Completion> {
    let config = AnthropicConfig::new(api_key).with_base_url(base_url);
    let wire = config
        .completion(model)
        .with_tool_input_streaming(ToolInputStreaming::Off);
    Model::new(wire, transport).erase()
}

#[derive(PartialEq)]
pub(crate) struct Messages {
    messages: Url,
    credential: HeaderValue,
}

impl Messages {
    pub(crate) fn new(base: &str, key: &str) -> Result<Self, InferenceError> {
        let mut messages = Url::parse(base.trim_end_matches('/'))
            .map_err(|_| InferenceError::Unavailable("Invalid Anthropic endpoint"))?;
        messages
            .path_segments_mut()
            .map_err(|_| InferenceError::Unavailable("Invalid Anthropic endpoint"))?
            .pop_if_empty()
            .push("messages");
        let mut credential = HeaderValue::from_str(key)
            .map_err(|_| InferenceError::Unavailable("Invalid Anthropic credential"))?;
        credential.set_sensitive(true);
        Ok(Self {
            messages,
            credential,
        })
    }
    pub(crate) fn request(
        &self,
        client: reqwest::Client,
        count_tokens: bool,
    ) -> Result<RequestBuilder, InferenceError> {
        let transport = self;
        let mut endpoint = transport.messages.clone();
        if count_tokens {
            endpoint
                .path_segments_mut()
                .map_err(|_| InferenceError::Unavailable("Invalid Anthropic endpoint"))?
                .push("count_tokens");
        }
        Ok(client
            .post(endpoint)
            .header("anthropic-version", "2023-06-01")
            .header("x-api-key", transport.credential.clone()))
    }
}

pub(crate) fn with_sdk_betas(
    request: reqwest::RequestBuilder,
    headers: &HeaderMap,
) -> Result<reqwest::RequestBuilder, InferenceError> {
    let mut betas = Vec::new();
    for header in headers.get_all("anthropic-beta") {
        let value = header
            .to_str()
            .map_err(|_| InferenceError::InvalidRequest("Invalid Claude beta header."))?;
        for beta in value.split(',').map(str::trim) {
            // These flags describe the pinned Claude CLI's text and thinking
            // protocol. Account, billing, delegation and tool flags are not sent.
            if matches!(
                beta,
                "claude-code-20250219"
                    | "interleaved-thinking-2025-05-14"
                    | "context-management-2025-06-27"
                    | "thinking-token-count-2026-05-13"
                    | "effort-2025-11-24"
                    | "thinking-display-updates-2026-08-18"
            ) && !betas.contains(&beta)
            {
                betas.push(beta);
            }
        }
    }
    Ok(if betas.is_empty() {
        request
    } else {
        request.header("anthropic-beta", betas.join(","))
    })
}

pub(crate) fn normalize_messages(
    body: &mut serde_json::Map<String, serde_json::Value>,
) -> Result<(), InferenceError> {
    use serde_json::Value;
    // Opus 5.5 puts CLI host information and its wire identity in a
    // per-turn system message. Preserve the authoritative system prompt
    // and every user, assistant and tool block on both gateway routes.
    if body.get("model").and_then(Value::as_str) == Some("claude-opus-5-5") {
        let messages = body
            .get_mut("messages")
            .and_then(Value::as_array_mut)
            .ok_or(InferenceError::Forbidden)?;
        messages.retain(|message| {
            if message["role"] != "system" {
                return true;
            }
            let text = match &message["content"] {
                Value::String(text) => Some(text.as_str()),
                Value::Array(blocks) if blocks.len() == 1 && blocks[0]["type"] == "text" => {
                    blocks[0]["text"].as_str()
                }
                _ => None,
            };
            !text.is_some_and(|s| {
                s.starts_with("# Environment\nYou have been invoked in the following environment:")
            })
        });
        if messages.is_empty() {
            return Err(InferenceError::Forbidden);
        }
    }

    Ok(())
}
