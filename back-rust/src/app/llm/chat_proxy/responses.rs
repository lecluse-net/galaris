//! The external text Responses protocol transports a native provider response.
//! It does not interpret tool calls or attach caller-supplied runtime lineage.

use super::*;
use crate::app::llm::{
    model_admission::openai_responses_model, profile_selection::ChatProxySelection,
};

mod compact;

pub(in crate::app::llm) const PURPOSE: &str = "api.openai.responses";

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/llm/openai/responses",
            post(create).layer(Extension(ChatSurface::Concrete)),
        )
        .route(
            "/api/profile/openai/responses",
            post(create).layer(Extension(ChatSurface::Profile)),
        )
        .merge(compact::routes())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResponsesInput {
    model: Option<String>,
    galaris_model_code: Option<String>,
    input: TextInput,
    instructions: Option<String>,
    temperature: Option<f64>,
    top_p: Option<f64>,
    max_output_tokens: Option<u64>,
    max_completion_tokens: Option<u64>,
    max_tokens: Option<u64>,
    reasoning: Option<Reasoning>,
    reasoning_effort: Option<Value>,
    galaris_reasoning_effort: Option<String>,
    galaris_force_reasoning_effort: Option<Value>,
    stream: Option<bool>,
    store: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reasoning {
    effort: Option<Value>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TextInput {
    Text(String),
    Items(Vec<TextEntry>),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TextEntry {
    Text(String),
    Message(TextMessage),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TextMessage {
    #[serde(rename = "type")]
    _kind: Option<MessageItem>,
    role: ChatRole,
    content: TextMessageContent,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum MessageItem {
    Message,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TextMessageContent {
    Text(String),
    Parts(Vec<MessagePart>),
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum MessagePart {
    InputText { text: String },
    OutputText { text: String },
}

impl TextEntry {
    fn into_turn(self) -> (ChatRole, String) {
        match self {
            Self::Text(text) => (ChatRole::User, text),
            Self::Message(message) => {
                let content = match message.content {
                    TextMessageContent::Text(text) => text,
                    TextMessageContent::Parts(parts) => parts
                        .into_iter()
                        .map(|part| match part {
                            MessagePart::InputText { text } | MessagePart::OutputText { text } => {
                                text
                            }
                        })
                        .collect(),
                };
                (message.role, content)
            }
        }
    }
}

impl ResponsesInput {
    fn into_request(
        self,
        id: Uuid,
        model_id: i32,
        profile_effort: Option<&str>,
        reasoning_policy: RawReasoningPolicy,
        timeout: f64,
        headers: &HeaderMap,
    ) -> Result<InferenceRequest, ApiError> {
        let mut instructions: Vec<_> = self.instructions.into_iter().collect();
        let mut history = Vec::new();
        let items = match self.input {
            TextInput::Text(text) => vec![TextEntry::Text(text)],
            TextInput::Items(items) => items,
        };
        for item in items {
            let (role, content) = item.into_turn();
            match role {
                ChatRole::System | ChatRole::Developer if history.is_empty() => {
                    instructions.push(content);
                }
                ChatRole::System | ChatRole::Developer => {
                    return Err(invalid("Instructions must precede the text input history"));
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
            .ok_or_else(|| invalid("A final user text input is required"))?
            .content;
        let configured = normalize_effort(
            header_text(headers, "x-galaris-reasoning-effort")?
                .or(self.galaris_reasoning_effort.as_deref()),
        )?;
        let force = match (
            header_text(headers, "x-galaris-force-reasoning-effort")?,
            self.galaris_force_reasoning_effort.as_ref(),
        ) {
            (Some(value), _) => parse_force(value)?,
            (None, Some(Value::Bool(value))) => *value,
            (None, Some(Value::String(value))) => parse_force(value)?,
            (None, Some(Value::Number(value))) => parse_force(&value.to_string())?,
            (None, None | Some(Value::Null)) => false,
            _ => return Err(invalid("Invalid reasoning override")),
        };
        let effort = raw_effort(
            self.reasoning
                .as_ref()
                .and_then(|reasoning| reasoning.effort.as_ref())
                .or(self.reasoning_effort.as_ref()),
            reasoning_policy,
        )?;
        let effort = if reasoning_policy == RawReasoningPolicy::Omit {
            None
        } else if force {
            configured.or(effort).or(profile_effort)
        } else {
            profile_effort.or(configured).or(effort)
        };
        let mut additional = Map::new();
        if let Some(effort) = effort {
            additional.insert("reasoning_effort".into(), json!(effort));
        }
        let request = InferenceRequest {
            run_id: id,
            llm_id: model_id,
            origin: InferenceOrigin::Standalone,
            prompt,
            system_prompt: instructions.join("\n\n"),
            history,
            parameters: ModelParameters {
                temperature: self.temperature,
                top_p: self.top_p,
                max_output_tokens: [
                    self.max_output_tokens,
                    self.max_completion_tokens,
                    self.max_tokens,
                ]
                .into_iter()
                .flatten()
                .min(),
                additional,
            },
            output: Output::Text,
            purpose: PURPOSE.into(),
            deadline_seconds: Some(timeout),
        };
        InferenceFacade::validate(&request).map_err(admission_error)?;
        Ok(request)
    }
}

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    Extension(surface): Extension<ChatSurface>,
    request: Request,
) -> Result<Response, ApiError> {
    let (parts, body) = request.into_parts();
    require_llm_api(&state, &actor, &parts.headers).await?;
    let bytes = to_bytes(body, MAX_BODY_BYTES).await.map_err(|_| {
        ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Responses request is too large",
        )
    })?;
    let mut body: Map<String, Value> =
        serde_json::from_slice(&bytes).map_err(|_| invalid("Expected a JSON Responses request"))?;
    if has_runtime_claim(&parts.headers, &body) {
        return Err(runtime_required(&parts.headers));
    }
    body.remove("api_token_label");
    let raw = Value::Object(body);
    let input: ResponsesInput = serde_json::from_value(raw.clone())
        .map_err(|_| invalid("Unsupported Responses request; expected text input"))?;
    if input.store == Some(true) {
        return Err(invalid(
            "This Responses route accepts text without remote storage",
        ));
    }
    let streaming = input.stream == Some(true);
    let named = header_text(&parts.headers, "x-galaris-model-code")?
        .or(input.galaris_model_code.as_deref());
    let (selection, selector) =
        select_gateway_model(&state, surface, named, input.model.as_deref()).await?;
    let model = match openai_responses_model(
        &state.pool,
        state.encryption.as_deref(),
        selection.id,
        actor.user.id,
        false,
    )
    .await
    {
        Ok(model) => model,
        Err(InferenceError::BudgetExhausted) => return Ok(stream::budget_unavailable()),
        Err(error) => return Err(admission_error(error)),
    };
    let id = Uuid::new_v4();
    let timeout = f64::from(worker::call_timeout_minutes(&state.pool).await?) * 60.0;
    let request = input.into_request(
        id,
        selection.id,
        selection.reasoning_effort.as_deref(),
        model.driver.raw_reasoning_policy(),
        timeout,
        &parts.headers,
    )?;
    model
        .driver
        .validate_request(&request)
        .map_err(admission_error)?;
    let mut stored = serde_json::to_value(&request).map_err(|_| ApiError::internal())?;
    if matches!(surface, ChatSurface::Profile) {
        stored["correlation_ref"] = json!(selector);
    }
    stored["api_request"] = json!({
        "schema_version": PROTOCOL_REQUEST, "protocol":"responses", "body":raw,
        "requested_model":selector, "request_limit":1, "allow_profile_fallback":false, "stream":streaming,
    });
    let authority = InferenceAuthority {
        requester_user_id: Some(actor.user.id),
        api_token_label: actor.api_token_label,
        authenticated_direct: true,
        ..Default::default()
    };
    stream::respond_native_responses(state, id, stored, authority, streaming).await
}

async fn select_gateway_model(
    state: &AppState,
    surface: ChatSurface,
    named: Option<&str>,
    model: Option<&str>,
) -> Result<(ChatProxySelection, String), ApiError> {
    let selector = match surface {
        ChatSurface::Concrete => named.or(model).map(str::trim).unwrap_or_default(),
        ChatSurface::Profile => {
            let selector = model.unwrap_or_default();
            if named.is_some_and(|candidate| candidate != selector) {
                return Err(invalid(
                    "The model code conflicts with the profile selector",
                ));
            }
            selector
        }
    };
    if selector.is_empty() || selector.contains('\0') || selector.chars().count() > 300 {
        return Err(invalid("A configured model is required"));
    }
    let selection = match surface {
        ChatSurface::Concrete => resolve_chat_proxy_model(&state.pool, selector, false).await?,
        ChatSurface::Profile => {
            ProfileChatSelector::parse(selector)
                .ok_or_else(|| invalid("Expected an exact profile text selector"))?
                .resolve(&state.pool)
                .await?
        }
    }
    .ok_or_else(|| admission_error(InferenceError::ModelNotFound))?;
    match selection.provider_active {
        Some(true) => {}
        Some(false) => return Err(invalid("The model provider is inactive")),
        None => return Err(admission_error(InferenceError::ModelNotFound)),
    }
    Ok((selection, selector.to_owned()))
}
