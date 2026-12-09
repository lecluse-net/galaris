//! An authorized unary compaction carries history, not generation controls.

use super::*;
use crate::app::llm::rig::valid_compaction_item;

// Keep in sync with the Python proxy's compact branch in request_parameters.py.
const CONTROLS: &[&str] = &[
    "temperature",
    "top_p",
    "presence_penalty",
    "frequency_penalty",
    "logit_bias",
    "logprobs",
    "top_logprobs",
    "seed",
    "stop",
    "parallel_tool_calls",
    "stream_options",
    "user",
    "store",
    "metadata",
    "service_tier",
    "prediction",
    "reasoning_effort",
    "reasoning",
    "max_tokens",
    "max_completion_tokens",
    "max_output_tokens",
    "verbosity",
    "prompt_cache_key",
    "prompt_cache_retention",
    "prompt_cache_options",
    "cache_control",
    "background",
    "truncation",
    "context_management",
    "safety_identifier",
    "thinking",
    "galaris_reasoning_effort",
    "galaris_force_reasoning_effort",
    "api_token_label",
];

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/llm/openai/responses/compact",
            post(create).layer(Extension(ChatSurface::Concrete)),
        )
        .route(
            "/api/profile/openai/responses/compact",
            post(create).layer(Extension(ChatSurface::Profile)),
        )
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
            "Compact request is too large",
        )
    })?;
    let mut body: Map<String, Value> =
        serde_json::from_slice(&bytes).map_err(|_| invalid("Expected a JSON Compact request"))?;
    if has_runtime_claim(&parts.headers, &body) {
        return Err(runtime_required(&parts.headers));
    }
    if !matches!(
        body.remove("stream"),
        None | Some(Value::Bool(false) | Value::Null)
    ) {
        return Err(invalid("Responses compact does not support streaming"));
    }
    for control in CONTROLS {
        body.remove(*control);
    }
    let named = optional_text(body.remove("galaris_model_code"))?;
    let model = optional_text(body.remove("model"))?;
    let named = header_text(&parts.headers, "x-galaris-model-code")?.or(named.as_deref());
    let (history, prompt, instructions) = compaction_input(&body)?;
    let (selection, selector) =
        select_gateway_model(&state, surface, named, model.as_deref()).await?;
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
    if !model.driver.supports_external_compact() {
        return Err(admission_error(InferenceError::ModelNotFound));
    }
    let id = Uuid::new_v4();
    let request = InferenceRequest {
        run_id: id,
        llm_id: selection.id,
        origin: InferenceOrigin::Standalone,
        prompt,
        system_prompt: instructions,
        history,
        parameters: ModelParameters::default(),
        output: Output::Text,
        purpose: COMPACT_PURPOSE.into(),
        deadline_seconds: Some(f64::from(worker::call_timeout_minutes(&state.pool).await?) * 60.0),
    };
    let mut stored = serde_json::to_value(&request).map_err(|_| ApiError::internal())?;
    if matches!(surface, ChatSurface::Profile) {
        stored["correlation_ref"] = json!(selector);
    }
    stored["api_request"] = json!({
        "schema_version":PROTOCOL_REQUEST, "protocol":"compact", "compact_body":body,
        "requested_model":selector, "request_limit":1, "allow_profile_fallback":false, "stream":false,
    });
    let authority = InferenceAuthority {
        requester_user_id: Some(actor.user.id),
        api_token_label: actor.api_token_label,
        authenticated_direct: true,
        ..Default::default()
    };
    stream::respond_native_responses(state, id, stored, authority, false).await
}

fn optional_text(value: Option<Value>) -> Result<Option<String>, ApiError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        _ => Err(invalid("Expected a text model selector")),
    }
}

fn compaction_input(
    body: &Map<String, Value>,
) -> Result<(Vec<PromptMessage>, String, String), ApiError> {
    if body
        .keys()
        .any(|key| !matches!(key.as_str(), "input" | "instructions"))
    {
        return Err(invalid("Only portable Compact history is supported"));
    }
    let instructions = body
        .get("instructions")
        .filter(|value| !value.is_null())
        .map(|value| {
            value
                .as_str()
                .ok_or_else(|| invalid("Expected text instructions"))
        })
        .transpose()?
        .unwrap_or_default();
    let mut history = Vec::new();
    let mut system = vec![instructions.to_owned()];
    match body.get("input") {
        Some(Value::String(text)) if !text.trim().is_empty() => {
            return Ok((history, text.clone(), instructions.into()));
        }
        Some(Value::Array(items)) if !items.is_empty() => {
            for item in items {
                if valid_compaction_item(item) {
                    // Ciphertext remains uninterpreted and does not become prompt text.
                    continue;
                }
                let message = serde_json::from_value::<TextMessage>(item.clone())
                    .map_err(|_| invalid("Expected text messages or opaque Compact items"))?;
                let (role, content) = TextEntry::Message(message).into_turn();
                match role {
                    ChatRole::User => history.push(PromptMessage {
                        role: PromptRole::User,
                        content,
                    }),
                    ChatRole::Assistant => history.push(PromptMessage {
                        role: PromptRole::Assistant,
                        content,
                    }),
                    ChatRole::System | ChatRole::Developer => system.push(content),
                }
            }
        }
        _ => return Err(invalid("Compact history is required")),
    }
    let prompt = history
        .last()
        .filter(|message| matches!(message.role, PromptRole::User))
        .map(|message| message.content.clone())
        .unwrap_or_default();
    if !prompt.is_empty() {
        history.pop();
    }
    Ok((
        history,
        prompt,
        system
            .into_iter()
            .filter(|value| !value.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
    ))
}
