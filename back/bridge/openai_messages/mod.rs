//! OpenAI Messages transport. The remote harness owns its model and billing.
//! Buffer untrusted deltas until the complete answer passes validation.
use crate::app::{
    inference::contracts::{
        AIMessage, AIResult, AgentEvent, AgentStream, InferenceError, PromptMessage, PromptRole,
        Usage, UsageQuality,
    },
    inference::transport::provider_transport,
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
mod control;
mod deep_stream;
mod trace;

fn deadline(started: Instant, seconds: Option<f64>) -> Option<tokio::time::Instant> {
    let duration = Duration::try_from_secs_f64(seconds?).ok()?;
    started
        .checked_add(duration)
        .map(tokio::time::Instant::from_std)
}

async fn before<T>(
    deadline: Option<tokio::time::Instant>,
    operation: impl Future<Output = T>,
) -> Option<T> {
    match deadline {
        Some(at) => tokio::time::timeout_at(at, operation).await.ok(),
        None => Some(operation.await),
    }
}

fn contains_token(value: &Value, token: &str) -> bool {
    match value {
        Value::String(s) => s.contains(token),
        Value::Array(values) => values.iter().any(|v| contains_token(v, token)),
        Value::Object(map) => map
            .iter()
            .any(|(key, value)| key.contains(token) || contains_token(value, token)),
        _ => false,
    }
}

pub(crate) struct DeepSession {
    pub id: uuid::Uuid,
    pub native: Option<String>,
    pub control: Option<(i32, String)>,
    pub inference: Option<String>,
}

pub(crate) struct WorkIdentity {
    pub run_scoped_llm: bool,
    pub agent: i32,
    pub work: uuid::Uuid,
    pub run: uuid::Uuid,
}
/// Only the wire limits and deadlines used by this transport.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ExecutionPolicy {
    pub stream_close_timeout_seconds: f64,
    pub execution_timeout_seconds: Option<f64>,
    pub idle_timeout_seconds: Option<f64>,
    pub max_message_bytes: u64,
    pub max_result_bytes: u64,
    pub max_stream_bytes: u64,
}

pub(crate) struct Transport {
    pub work_identity: Option<WorkIdentity>,
    pub base: String,
    pub model: String,
    pub token: Option<String>,
    pub policy: ExecutionPolicy,
}

impl Transport {
    pub(crate) fn stream(
        self,
        system: String,
        prompt: String,
        history: Vec<PromptMessage>,
        stream: bool,
        deep: Option<DeepSession>,
    ) -> AgentStream {
        Box::pin(futures_util::stream::once(async move {
            let result = self
                .complete(system, prompt, &history, stream, deep)
                .await
                .unwrap_or_else(|| {
                    let mut failure = AIResult::from_prompts(String::new(), String::new());
                    failure.fail(InferenceError::Protocol(
                        "External harness returned no usable answer.",
                    ));
                    failure
                });
            AgentEvent::Result {
                result: Box::new(result),
            }
        }))
    }

    async fn complete(
        self,
        system: String,
        prompt: String,
        history: &[PromptMessage],
        stream: bool,
        deep: Option<DeepSession>,
    ) -> Option<AIResult> {
        let mut messages = vec![json!({"role":"system","content":system})];
        for entry in history {
            let role = match entry.role {
                PromptRole::User => "user",
                PromptRole::Assistant => "assistant",
                _ => return None,
            };
            messages.push(json!({"role":role,"content":entry.content}));
        }
        messages.push(json!({"role":"user","content":prompt}));
        let transport = provider_transport().ok()?;
        let client = transport.inner()?;
        let started = Instant::now();
        let idle = deadline(started, self.policy.idle_timeout_seconds);
        let mut payload = json!({"model":self.model,"stream":stream,"messages":messages});
        if stream {
            payload["stream_options"] = json!({"include_usage":true});
        }
        let mut request = client
            .post(format!("{}/chat/completions", self.base))
            .header(
                "Accept",
                if stream {
                    "text/event-stream"
                } else {
                    "application/json"
                },
            )
            .header("Content-Type", "application/json")
            .body(payload.to_string());
        if let Some(limit) = self.policy.execution_timeout_seconds {
            request = request.timeout(Duration::try_from_secs_f64(limit).ok()?);
        }
        if let Some(token) = &self.token {
            request = request.bearer_auth(token);
        }
        if let Some(session) = &deep {
            request = request.header("X-Galaris-Deep-Session", session.id.to_string());
            if let Some(secret) = &session.inference {
                let capabilities = self.exchange("capabilities", None, None).await?;
                if session.control.is_none()
                    || capabilities["authorization_protocol"] != "galaris.runtime-authorization/v1"
                    || capabilities["resumable_runs"] != true
                    || capabilities["deep_sessions"] != true
                    || capabilities["run_scoped_llm"] != true
                {
                    return None;
                }
                request = request.header("X-Galaris-Deep-Context", secret);
            }
            if let Some((agent, secret)) = &session.control {
                request = request
                    .header("X-Galaris-Deep-Control", secret)
                    .header("X-Galaris-Agent-Id", agent.to_string())
                    .header("X-Galaris-Model-Code", &self.model)
                    .header("X-Galaris-Model-Name", &self.model)
                    .header("X-Galaris-Effort", "standard")
                    .header("X-Galaris-Approval-Action", "ask");
            }
            if let Some(native) = &session.native {
                request = request.header("X-Galaris-Deep-Native-Session", native);
            }
        }
        let mut response = before(idle, request.send()).await?.ok()?;
        if !response.status().is_success() {
            return None;
        }
        // Some compatible endpoints ignore stream=true and reply with JSON.
        // Consume that same response without ever repeating the POST.
        let is_sse = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(';')
                    .next()
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case("text/event-stream"))
            });
        let (text, raw, trace) = if stream && is_sse {
            deep_stream::receive(&mut response, &self.policy, idle).await?
        } else {
            let mut bytes = Vec::new();
            // A non-streamed result is one event, even when the JSON arrives
            // in fragments. Partial bytes do not reset the idle deadline.
            while let Some(chunk) = before(idle, response.chunk()).await?.ok()? {
                if (bytes.len() + chunk.len()) as u64 > self.policy.max_result_bytes {
                    return None;
                }
                bytes.extend_from_slice(&chunk);
            }
            let body: Value = serde_json::from_slice(&bytes).ok()?;
            let choice = &body["choices"][0];
            let message = &choice["message"];
            if !matches!(choice["finish_reason"].as_str(), None | Some("stop" | "length"))
                || !matches!(message["role"].as_str(), None | Some("assistant"))
                || !(message["tool_calls"].is_null() || message["tool_calls"] == json!([]))
                || !message["function_call"].is_null()
                || !body["error"].is_null()
                || body["galaris"]["success"] == false
            {
                return None;
            }
            let mut trace = trace::Trace::default();
            trace.length_limited = choice["finish_reason"] == "length";
            if !body["galaris"].is_null() {
                trace.conclude(body["galaris"].clone(), &self.policy)?;
            }
            (
                message["content"].as_str()?.to_owned(),
                body["usage"].clone(),
                trace,
            )
        };
        if deep
            .iter()
            .flat_map(|d| {
                d.control
                    .iter()
                    .map(|(_, secret)| secret)
                    .chain(d.inference.iter())
            })
            .any(|secret| {
                text.contains(secret)
                    || contains_token(
                        &json!([trace.messages, trace.terminal, trace.native_session]),
                        secret,
                    )
            })
        {
            return None;
        }
        if deep.is_none() && trace.native_session.is_some() {
            return None;
        }
        self.result(system, prompt, text, raw, trace, started)
    }
    fn result(
        &self,
        system: String,
        prompt: String,
        text: String,
        raw: Value,
        mut trace: trace::Trace,
        started: Instant,
    ) -> Option<AIResult> {
        if text.trim().is_empty()
            || text.len() as u64 > self.policy.max_message_bytes
            || self
                .token
                .as_ref()
                .is_some_and(|token| text.contains(token))
        {
            return None;
        }
        let terminal = trace.terminal.unwrap_or_default();
        let usage = usage(
            terminal
                .get("usage")
                .filter(|v| v.is_object())
                .unwrap_or(&raw),
        );
        let mut metadata = serde_json::Map::new();
        if trace.length_limited {
            metadata.insert("finish_reason".into(), json!("length"));
        }
        if let Some(native) = trace.native_session {
            metadata.insert("native_session".into(), json!(native));
        }
        if let Some(id) = terminal["metadata"]["runtime_run_id"]
            .as_str()
            .filter(|s| !s.contains('\0'))
        {
            metadata.insert("runtime_run_id".into(), json!(id));
        }
        if self
            .token
            .as_ref()
            .is_some_and(|token| contains_token(&json!([trace.messages, metadata]), token))
        {
            return None;
        }
        trace.messages.push(AIMessage {
            stream_id: None,
            stream_complete: Some(true),
            stream_mode: crate::app::inference::contracts::StreamMode::Snapshot,
            ..AIMessage::text(text.clone(), "external")
        });
        let result = AIResult {
            prompt,
            system_prompt: system,
            messages: trace.messages,
            execution_time: terminal["execution_time"]
                .as_f64()
                .filter(|s| *s >= 0.)
                .unwrap_or_else(|| started.elapsed().as_secs_f64()),
            result: text,
            structured_output: None,
            cost: usage.cost,
            usage,
            tools_used: vec![],
            metadata,
            success: true,
        };
        (serde_json::to_vec(&result).ok()?.len() as u64 <= self.policy.max_result_bytes)
            .then_some(result)
    }
}

fn usage(raw: &Value) -> Usage {
    let counter = |keys: &[&str]| keys.iter().find_map(|key| raw[*key].as_u64());
    let input = counter(&["prompt_tokens", "input_tokens", "inputTokens"]);
    let output = counter(&["completion_tokens", "output_tokens", "outputTokens"]);
    let cost = raw["cost"].as_f64().unwrap_or_default().max(0.0);
    Usage {
        input_tokens: input.unwrap_or_default(),
        output_tokens: output.unwrap_or_default(),
        cache_read_tokens: counter(&[
            "cache_read_tokens",
            "cache_read_input_tokens",
            "cacheReadInputTokens",
        ])
        .unwrap_or_default(),
        cache_write_tokens: counter(&[
            "cache_write_tokens",
            "cache_creation_input_tokens",
            "cacheCreationInputTokens",
        ])
        .unwrap_or_default(),
        reasoning_tokens: counter(&["reasoning_tokens", "thinking_tokens"]).unwrap_or_default(),
        requests: counter(&["requests"]).unwrap_or(1).max(1),
        tool_calls: counter(&["tool_calls"]).unwrap_or_default(),
        cost,
        token_quality: serde_json::from_value(raw["token_quality"].clone()).unwrap_or(
            if input.is_some() && output.is_some() {
                UsageQuality::Exact
            } else if input.is_some() || output.is_some() {
                UsageQuality::Partial
            } else {
                UsageQuality::Unknown
            },
        ),
        cost_quality: serde_json::from_value(raw["cost_quality"].clone()).unwrap_or(
            if cost > 0.0 {
                UsageQuality::Estimated
            } else {
                UsageQuality::Unknown
            },
        ),
    }
}
