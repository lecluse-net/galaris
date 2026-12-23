//! OpenAI Chat Completions compatibility for an autonomous text request.
//! The worker, not the HTTP protocol adapter, owns credentials and execution.

use axum::{
    Extension, Router,
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware,
    response::Response,
    routing::post,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::{
    inference_router::{require_llm_api, runtime_required},
    model_admission::openai_chat_model,
    profile_selection::{ProfileChatSelector, resolve_chat_proxy_model},
    rig::RawReasoningPolicy,
    store::InferenceAuthority,
    worker,
};
use crate::{
    app::harness::{
        contracts::{
            InferenceError, InferenceOrigin, InferenceRequest, ModelParameters, Output,
            PromptMessage, PromptRole,
        },
        inference::InferenceFacade,
    },
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};

pub(super) mod anthropic;
pub(super) mod client_tools;
pub(super) mod format;
pub(super) mod image;
mod document;
pub(crate) use document::{file_passages,PassageSearch};
mod responses;
pub(super) use responses::prepare;
mod runtime;
mod stream;
#[cfg(test)]
mod tests;

const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
const PURPOSE: &str = "api.openai.chat";
pub(super) const PROTOCOL_REQUEST: &str = "galaris.protocol-inference-request/v1";
pub(super) const NATIVE_RESPONSES_DOCUMENT: &str = "native_responses_document";
pub(super) const NATIVE_RESPONSES_TERMINAL: &str = "native_responses_terminal";
pub(super) const COMPACT_PURPOSE: &str = "api.openai.compact";

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/llm/openai/chat/completions",
            post(complete).layer(Extension(ChatSurface::Concrete)),
        )
        .route(
            "/api/profile/openai/chat/completions",
            post(complete).layer(Extension(ChatSurface::Profile)),
        )
        .merge(responses::routes())
        .route_layer(middleware::map_response(auth_challenge))
}

#[derive(Clone, Copy)]
enum ChatSurface {
    Concrete,
    Profile,
}

enum TierEffort<'a> {
    Concrete(Option<&'a str>),
    Profile(Option<&'a str>),
}

async fn auth_challenge(mut response: Response) -> Response {
    if response.status() == StatusCode::UNAUTHORIZED
        && !response.headers().contains_key("x-galaris-inference-id")
    {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    }
    response
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ExternalProtocol {
    Chat,
    Responses,
    Compact,
}

pub(super) fn protocol_request(api: &Value) -> Option<ExternalProtocol> {
    if api["schema_version"] != PROTOCOL_REQUEST {
        return None;
    }
    match api["protocol"].as_str() {
        Some("chat") => Some(ExternalProtocol::Chat),
        Some("responses") => Some(ExternalProtocol::Responses),
        Some("compact") => Some(ExternalProtocol::Compact),
        _ => None,
    }
}

pub(super) fn is_protocol_request(api: &Value) -> bool {
    protocol_request(api).is_some()
}

pub(super) fn is_responses_stream_request(api: &Value) -> bool {
    protocol_request(api) == Some(ExternalProtocol::Responses) && api["stream"] == true
}

/// Reuse the text parsers without looking up today's model for a historical
/// selector. The authenticated journal already holds the concrete model ID.
pub(super) fn frozen_text(
    id: Uuid,
    model: i32,
    api: &Value,
    deadline: Option<f64>,
) -> Result<InferenceRequest, ApiError> {
    let body = &api["body"];
    if body["stream"] == true || body["store"] == true || body.get("tools").is_some() {
        return Err(invalid("Expected a nonstreaming standalone text request"));
    }
    let effort = match &api["reasoning_effort"] {
        Value::Null => None,
        Value::String(value) => normalize_effort(Some(value))?,
        _ => return Err(invalid("Invalid historical reasoning effort")),
    };
    // The historical gateway already resolved header overrides. A conflicting
    // value still present in the wire body must not change that decision.
    let mut headers = HeaderMap::new();
    if let Some(effort) = effort {
        headers.insert("x-galaris-reasoning-effort", HeaderValue::from_static(effort));
    }
    match protocol_request(api) {
        Some(ExternalProtocol::Chat) => {
            let input: ChatInput = serde_json::from_value(body.clone())
                .map_err(|_| invalid("Expected text messages"))?;
            if input.explicit_id()?.is_some_and(|explicit| explicit != model) {
                return Err(invalid("Inconsistent frozen model"));
            }
            input.into_inference(
                id, model, TierEffort::Profile(effort), RawReasoningPolicy::Strict, deadline, &headers,
            )
        }
        Some(ExternalProtocol::Responses) => {
            let input: responses::ResponsesInput = serde_json::from_value(body.clone())
                .map_err(|_| invalid("Expected text input"))?;
            input.into_request(id, model, effort, RawReasoningPolicy::Strict, deadline, &headers)
        }
        _ => Err(invalid("Unsupported historical protocol")),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatInput {
    #[serde(default)]
    model: Value,
    messages: Vec<ChatMessage>,
    response_format: Option<format::ResponseFormat>,
    stream: Option<bool>,
    store: Option<bool>,
    stream_options: Option<StreamOptions>,
    n: Option<u32>,
    temperature: Option<f64>,
    top_p: Option<f64>,
    seed: Option<u64>,
    stop: Option<Stop>,
    presence_penalty: Option<f64>,
    frequency_penalty: Option<f64>,
    parallel_tool_calls: Option<bool>,
    user: Option<Value>,
    logprobs: Option<Value>,
    top_logprobs: Option<Value>,
    logit_bias: Option<Value>,
    prediction: Option<Value>,
    metadata: Option<Value>,
    max_tokens: Option<u64>,
    max_completion_tokens: Option<u64>,
    max_output_tokens: Option<u64>,
    reasoning_effort: Option<Value>,
    galaris_reasoning_effort: Option<String>,
    galaris_force_reasoning_effort: Option<Value>,
    galaris_llm_id: Option<Value>,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum Stop {
    Single(String),
    Multiple(Vec<String>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StreamOptions {
    include_usage: Option<bool>,
    include_obfuscation: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatMessage {
    role: ChatRole,
    content: TextContent,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ChatRole {
    System,
    Developer,
    User,
    Assistant,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TextContent {
    Text(String),
    Parts(Vec<TextPart>),
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum TextPart {
    Text { text: String },
}

impl TextContent {
    fn into_text(self) -> String {
        match self {
            Self::Text(text) => text,
            Self::Parts(parts) => parts
                .into_iter()
                .map(|TextPart::Text { text }| text)
                .collect(),
        }
    }
}

impl ChatInput {
    fn explicit_id(&self) -> Result<Option<i32>, ApiError> {
        self.galaris_llm_id
            .as_ref()
            .map(|value| {
                value
                    .as_str()
                    .and_then(|value| value.trim().parse::<i32>().ok())
                    .or_else(|| value.as_i64().and_then(|id| i32::try_from(id).ok()))
                    .filter(|&id| id > 0)
                    .ok_or_else(|| invalid("Invalid model identifier"))
            })
            .transpose()
    }

    fn selector(&self) -> Result<String, ApiError> {
        if let Some(id) = self.explicit_id()? {
            // An ID override must select an ID even if a model code is numeric.
            return Ok(id.to_string());
        }
        let code = self
            .model
            .as_str()
            .map(|value| value.trim().to_owned())
            .or_else(|| self.model.as_i64().map(|id| id.to_string()))
            .filter(|value| !value.is_empty() && value.len() <= 512)
            .ok_or_else(|| invalid("A configured model is required"))?;
        Ok(code)
    }

    fn into_inference(
        self,
        id: Uuid,
        llm_id: i32,
        tier_effort: TierEffort<'_>,
        reasoning_policy: RawReasoningPolicy,
        timeout: impl Into<Option<f64>>,
        headers: &HeaderMap,
    ) -> Result<InferenceRequest, ApiError> {
        if self.store == Some(true)
            || self.n.is_some_and(|count| count != 1)
            || self.stream_options.is_some() && self.stream != Some(true)
            || self.stream_options.as_ref().is_some_and(|options| options.include_obfuscation == Some(true))
        {
            return Err(invalid("Unsupported Chat Completions options"));
        }
        let mut system = Vec::new();
        let mut history = Vec::new();
        for ChatMessage { role, content } in self.messages {
            let content = content.into_text();
            match role {
                ChatRole::System | ChatRole::Developer if history.is_empty() => {
                    system.push(content)
                }
                ChatRole::System | ChatRole::Developer => {
                    return Err(invalid("Text instructions must precede the dialogue"));
                }
                ChatRole::User => history.push(PromptMessage {
                    role: PromptRole::User,
                    content,
                }),
                ChatRole::Assistant => history.push(PromptMessage {
                    role: PromptRole::Assistant,
                    content,
                }),
            }
        }
        let prompt = history
            .pop()
            .filter(|message| message.role == PromptRole::User)
            .ok_or_else(|| invalid("A final user text message is required"))?
            .content;
        let mut additional = Map::new();
        if matches!(
            self.response_format,
            Some(format::ResponseFormat::JsonObject)
        ) {
            additional.insert("response_format".into(), json!({"type":"json_object"}));
        }
        if let Some(seed) = self.seed {
            additional.insert("seed".into(), json!(seed));
        }
        // These are generation controls, never credentials or tool definitions.
        // The selected Rig adapter alone decides which to forward or omit.
        for (key, value) in [
            ("stop", self.stop.map(|value| json!(value))),
            (
                "presence_penalty",
                self.presence_penalty.map(|value| json!(value)),
            ),
            (
                "frequency_penalty",
                self.frequency_penalty.map(|value| json!(value)),
            ),
            (
                "parallel_tool_calls",
                self.parallel_tool_calls.map(|value| json!(value)),
            ),
            ("user", self.user),
            ("logprobs", self.logprobs),
            ("top_logprobs", self.top_logprobs),
            ("logit_bias", self.logit_bias),
            ("prediction", self.prediction),
            ("metadata", self.metadata),
        ] {
            if let Some(value) = value {
                additional.insert(key.into(), value);
            }
        }
        let override_effort = normalize_effort(
            header_text(headers, "x-galaris-reasoning-effort")?
                .or(self.galaris_reasoning_effort.as_deref()),
        )?;
        let force_header = header_text(headers, "x-galaris-force-reasoning-effort")?;
        let force = match (force_header, self.galaris_force_reasoning_effort.as_ref()) {
            (Some(value), _) => parse_force(value)?,
            (None, Some(Value::Bool(value))) => *value,
            (None, Some(Value::String(value))) => parse_force(value)?,
            (None, Some(Value::Number(value))) => parse_force(&value.to_string())?,
            (None, None | Some(Value::Null)) => false,
            _ => return Err(invalid("Invalid reasoning override")),
        };
        let wire_effort = raw_effort(self.reasoning_effort.as_ref(), reasoning_policy)?;
        let chosen = if reasoning_policy == RawReasoningPolicy::Omit {
            None
        } else {
            match (tier_effort, force) {
                (TierEffort::Concrete(effort) | TierEffort::Profile(effort), true) => {
                    override_effort.or(wire_effort).or(effort)
                }
                (TierEffort::Concrete(effort), false) => override_effort.or(effort).or(wire_effort),
                (TierEffort::Profile(effort), false) => effort.or(wire_effort),
            }
        };
        if let Some(effort) = chosen {
            additional.insert("reasoning_effort".into(), json!(effort));
        }
        let request = InferenceRequest {
            run_id: id,
            llm_id,
            origin: InferenceOrigin::Standalone,
            prompt,
            system_prompt: system.join("\n\n"),
            history,
            parameters: ModelParameters {
                temperature: self.temperature,
                top_p: self.top_p,
                max_output_tokens: [
                    self.max_tokens,
                    self.max_completion_tokens,
                    self.max_output_tokens,
                ]
                .into_iter()
                .flatten()
                .min(),
                additional,
            },
            output: self
                .response_format
                .map(format::ResponseFormat::output)
                .transpose()?
                .unwrap_or(Output::Text),
            purpose: PURPOSE.into(),
            deadline_seconds: timeout.into(),
        };
        InferenceFacade::validate(&request).map_err(admission_error)?;
        Ok(request)
    }
}

fn raw_effort(
    value: Option<&Value>,
    policy: RawReasoningPolicy,
) -> Result<Option<&'static str>, ApiError> {
    let Some(value) = value else {
        return Ok(None);
    };
    if policy == RawReasoningPolicy::Omit {
        return Ok(None);
    }
    let value = value
        .as_str()
        .ok_or_else(|| invalid("Unsupported reasoning effort"))?;
    if policy == RawReasoningPolicy::GroqDefaultAlias
        && value.trim().eq_ignore_ascii_case("default")
    {
        return Ok(Some("high"));
    }
    normalize_effort(Some(value))
}

fn header_text<'a>(headers: &'a HeaderMap, key: &'static str) -> Result<Option<&'a str>, ApiError> {
    headers
        .get(key)
        .map(|value| {
            value
                .to_str()
                .map_err(|_| invalid("Invalid generation header"))
        })
        .transpose()
}

fn normalize_effort(value: Option<&str>) -> Result<Option<&'static str>, ApiError> {
    Ok(
        match value
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "" => None,
            "minimal" | "low" => Some("low"),
            "none" => Some("none"),
            "medium" => Some("medium"),
            "high" => Some("high"),
            "xhigh" => Some("xhigh"),
            "max" => Some("max"),
            _ => return Err(invalid("Unsupported reasoning effort")),
        },
    )
}

fn parse_force(value: &str) -> Result<bool, ApiError> {
    match value.trim().to_ascii_lowercase().as_str() {
        "" | "0" | "false" | "no" => Ok(false),
        "1" | "true" | "yes" => Ok(true),
        _ => Err(invalid("Invalid reasoning override")),
    }
}

fn has_runtime_claim(headers: &HeaderMap, body: &Map<String, Value>) -> bool {
    [
        "x-galaris-task-id",
        "x-galaris-work-id",
        "x-galaris-work-attempt-id",
        "x-galaris-agent-run-id",
        "x-galaris-conversation-round-id",
        "x-galaris-process-run-id",
        "x-galaris-run-context",
        "x-galaris-deep-context",
        "x-galaris-deep-session",
        "x-galaris-deep-session-id",
        "x-galaris-deep-submission-id",
    ]
    .into_iter()
    .any(|key| headers.contains_key(key))
        || [
            "galaris_task_id",
            "galaris_work_id",
            "galaris_work_attempt_id",
            "galaris_task_attempt_id",
            "galaris_agent_run_id",
            "galaris_conversation_round_id",
            "galaris_process_run_id",
            "galaris_workflow_id",
            "galaris_engine_run_id",
            "galaris_deep_session_id",
            "galaris_deep_submission_id",
            "galaris_agent_id",
            "galaris_correlation_id",
            "authority",
            "origin",
            "requester_user_id",
            "agent_id",
        ]
        .into_iter()
        .any(|key| body.contains_key(key))
}

async fn complete(
    State(state): State<AppState>,
    actor: Result<Actor, ApiError>,
    Extension(surface): Extension<ChatSurface>,
    request: Request,
) -> Result<Response, ApiError> {
    let (headers, body, principal) = authenticated_request(&state, actor, surface, request).await?;
    submit(state, principal, surface, &headers, body, None).await
}

async fn authenticated_request(
    state: &AppState,
    actor: Result<Actor, ApiError>,
    surface: ChatSurface,
    request: Request,
) -> Result<(HeaderMap, Value, Principal), ApiError> {
    let (parts, body) = request.into_parts();
    let principal = if matches!(surface, ChatSurface::Concrete)
        && runtime::claimed(&parts.headers)
    {
        Principal::Managed(runtime::authenticate(state, &parts.headers).await?)
    } else {
        let actor = actor?;
        require_llm_api(state, &actor, &parts.headers).await?;
        Principal::User(actor)
    };
    let bytes = to_bytes(body, MAX_BODY_BYTES).await.map_err(|_| {
        ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "The completion request is too large",
        )
    })?;
    let mut body: Map<String, Value> = serde_json::from_slice(&bytes)
        .map_err(|_| invalid("Expected a JSON completion request"))?;
    let mut headers = parts.headers;
    if let Principal::Managed(gateway) = &principal {
        runtime::check_identity(gateway, &mut headers, &mut body)?;
    }
    if has_runtime_claim(&headers, &body) {
        return Err(runtime_required(&headers));
    }
    // This historical field has no authority. The journal binds the actual
    // authenticated token label out of band and never forwards the body value.
    body.remove("api_token_label");
    Ok((headers, Value::Object(body), principal))
}

enum Principal {
    User(Actor),
    Managed(crate::app::services::runtime_grants::RuntimeGateway),
}
impl Principal {
    fn authority(self) -> (InferenceAuthority,Option<Actor>) {
        let (requester, api_token_label, work_gateway,actor) = match self {
            Self::User(actor) => (actor.user.id, actor.api_token_label.clone(), None,Some(actor)),
            Self::Managed(gateway) => (gateway.requester, None, Some(gateway),None),
        };
        (InferenceAuthority {
            requester_user_id: Some(requester),
            api_token_label,
            work_gateway,
            authenticated_direct: true,
            ..Default::default()
        },actor)
    }
}

async fn submit(
    state: AppState,
    principal: Principal,
    surface: ChatSurface,
    headers: &HeaderMap,
    mut raw: Value,
    messages_api: Option<anthropic::Protocol>,
) -> Result<Response, ApiError> {
    let (mut authority, actor) = principal.authority();
    let requester = authority
        .requester_user_id
        .ok_or_else(|| runtime_required(headers))?;
    let inline = image::take(&mut raw).map_err(admission_error)?;
    let functions = client_tools::parse(&raw).map_err(admission_error)?;
    if inline.is_some()
        && functions
            .as_ref()
            .is_some_and(|turn| !turn.history.is_empty())
    {
        return Err(invalid("Cannot attach an image to a function history"));
    }
    let input = text_input(raw.clone())?;
    let (selection, profile_selector) = match surface {
        ChatSurface::Concrete => {
            let selector = input.selector()?;
            let selection =
                resolve_chat_proxy_model(&state.pool, &selector, input.galaris_llm_id.is_some())
                    .await?
                    .ok_or_else(|| admission_error(InferenceError::ModelNotFound))?;
            (selection, None)
        }
        ChatSurface::Profile => {
            let selector = input.model.as_str().unwrap_or_default();
            let selection = ProfileChatSelector::parse(selector)
                .ok_or_else(|| invalid("Expected an exact profile text selector"))?
                .resolve(&state.pool)
                .await?
                .ok_or_else(|| admission_error(InferenceError::ModelNotFound))?;
            // A legacy ID can only confirm the selected model, never replace it.
            if input.explicit_id()?.is_some_and(|id| id != selection.id) {
                return Err(invalid(
                    "The model identifier conflicts with the profile selector",
                ));
            }
            (selection, Some(selector.to_owned()))
        }
    };
    match selection.provider_active {
        Some(true) => {}
        Some(false) => return Err(invalid("The model provider is inactive")),
        None => return Err(admission_error(InferenceError::ModelNotFound)),
    }
    let streaming = input.stream == Some(true);
    let include_usage = input
        .stream_options
        .as_ref()
        .is_some_and(|options| options.include_usage == Some(true));
    let id = Uuid::new_v4();
    let timeout = f64::from(worker::call_timeout_minutes(&state.pool).await?) * 60.0;
    let model = match openai_chat_model(
        &state.pool,
        state.encryption.as_deref(),
        selection.id,
        requester,
        false,
    )
    .await
    {
        Ok(model) => model,
        Err(InferenceError::BudgetExhausted) => return Ok(stream::budget_unavailable()),
        Err(error) => return Err(admission_error(error)),
    };
    if authority.work_gateway.as_ref().is_some_and(|gateway| {
        model.model_code != gateway.model || model.codex.is_some()
    }) {
        return Err(runtime_required(headers));
    }
    let mut request = input.into_inference(
        id,
        selection.id,
        match surface {
            ChatSurface::Concrete => TierEffort::Concrete(selection.reasoning_effort.as_deref()),
            ChatSurface::Profile => TierEffort::Profile(selection.reasoning_effort.as_deref()),
        },
        model.driver.raw_reasoning_policy(),
        timeout,
        headers,
    )?;
    if messages_api.is_some() {
        request.purpose = "api.anthropic.messages".into();
    }
    model
        .driver
        .validate_request(&request)
        .map_err(admission_error)?;
    let mut stored = serde_json::to_value(&request).map_err(|_| ApiError::internal())?;
    if let Some(actor) = actor.as_ref() {
        crate::app::agent::execution::bind_identity(&state.pool, actor, &mut stored)
            .await.map_err(admission_error)?;
    }
    if let Some(selector) = profile_selector {
        stored["correlation_ref"] = json!(selector);
        if let Some(effort) = request.parameters.additional.get("reasoning_effort") {
            stored["reasoning_effort"] = effort.clone();
        }
    }
    stored["api_request"] = json!({
        "schema_version": PROTOCOL_REQUEST, "protocol":"chat", "body":raw,
        "request_limit":1, "reasoning_effort":request.parameters.additional.get("reasoning_effort"),
        "allow_profile_fallback":false,
    });
    let (sealed_proxy_image, document) = image::admit(
        &state,
        requester,
        actor.as_ref(),
        headers,
        &request,
        &model.driver,
        &mut stored,
        inline,
    )
    .await?;
    authority.sealed_proxy_image = sealed_proxy_image;
    if let Some(api) = messages_api {
        return stream::respond_messages(state, id, stored, authority, streaming, api).await;
    }
    let response = stream::respond(
        state,
        id,
        model.model_name,
        stored,
        authority,
        streaming,
        include_usage,
    )
    .await?;
    Ok(match document {
        Some(coverage) => coverage.annotate(response),
        None => response,
    })
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn admission_error(error: InferenceError) -> ApiError {
    ApiError::new(gateway_status(error), error.to_string())
}

pub(super) fn gateway_status(error: InferenceError) -> StatusCode {
    match error {
        InferenceError::InvalidRequest(_) | InferenceError::ConnectionDenied => {
            StatusCode::UNPROCESSABLE_ENTITY
        }
        InferenceError::Forbidden | InferenceError::ModelNotFound => StatusCode::NOT_FOUND,
        InferenceError::BudgetExhausted => StatusCode::TOO_MANY_REQUESTS,
        InferenceError::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
        InferenceError::Deadline => StatusCode::GATEWAY_TIMEOUT,
        InferenceError::Storage => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::BAD_GATEWAY,
    }
}

fn text_input(mut raw: Value) -> Result<ChatInput, ApiError> {
    if let Some(fields) = raw.as_object_mut() {
        fields.remove("tools");
        fields.remove("tool_choice");
        if let Some(messages) = fields.get_mut("messages").and_then(Value::as_array_mut)
            && let Some(boundary) = client_tools::boundary(messages)
        {
            messages.truncate(boundary);
        }
    }
    serde_json::from_value(raw)
        .map_err(|_| invalid("Unsupported Chat Completions request; expected text messages"))
}

/// Only the SDK owns the tool loop. This is the text prefix of one provider request.
pub(super) fn work_request(
    raw: Value,
    authority: &super::embedded_anthropic::EmbeddedAuthority,
    driver: &super::rig::RigDriver,
) -> Result<InferenceRequest, InferenceError> {
    let invalid = |_| InferenceError::InvalidRequest("Invalid embedded model request");
    let mut request = text_input(raw).map_err(invalid)?.into_inference(
        authority.run_id, authority.model_id,
        TierEffort::Profile(authority.reasoning_effort.as_deref()),
        driver.raw_reasoning_policy(), None, &HeaderMap::new(),
    ).map_err(invalid)?;
    request.origin = authority.origin;
    request.purpose = authority.purpose.into();
    driver.validate_request(&request)?;
    Ok(request)
}
