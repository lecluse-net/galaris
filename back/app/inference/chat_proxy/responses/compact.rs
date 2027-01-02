//! An authorized unary compaction carries history, not generation controls.
use crate::app::inference::rig::Compact;

use super::*;
use crate::app::inference::rig::valid_compaction_item;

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
    actor: Result<Actor, ApiError>,
    Extension(surface): Extension<ChatSurface>,
    request: Request,
) -> Result<Response, ApiError> {
    let (headers, raw, principal) = authenticated_request(&state, actor, surface, request).await?;
    let Value::Object(mut body) = raw else {
        return Err(invalid("Expected a JSON Compact request"));
    };
    let (authority, actor) = principal.authority();
    let requester = authority
        .requester_user_id
        .ok_or_else(|| runtime_required(&headers))?;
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
    let named = header_text(&headers, "x-galaris-model-code")?.or(named.as_deref());
    let (history, prompt, instructions) = compaction_input(&body)?;
    let (selection, selector) =
        select_gateway_model(&state, surface, named, model.as_deref()).await?;
    let model = match openai_responses_model(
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
    if let Some(actor) = actor.as_ref() {
        crate::app::inference::direct::bind_identity(&state.pool, actor, &mut stored)
            .await.map_err(admission_error)?;
    }
    if matches!(surface, ChatSurface::Profile) {
        stored["correlation_ref"] = json!(selector);
    }
    stored["api_request"] = json!({
        "schema_version":PROTOCOL_REQUEST, "protocol":"compact", "compact_body":body,
        "requested_model":selector, "request_limit":1, "allow_profile_fallback":false, "stream":false,
    });
    stream::respond_native_responses(state, id, stored, authority, false).await
}

fn optional_text(value: Option<Value>) -> Result<Option<String>, ApiError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        _ => Err(invalid("Expected a text model selector")),
    }
}

pub(super) fn reasoning_item(item: &Value) -> bool {
    item["type"] == "reasoning"
        && item.as_object().is_some_and(|fields| {
            fields.keys().all(|key| {
                matches!(
                    key.as_str(),
                    "type" | "id" | "summary" | "status" | "encrypted_content"
                )
            })
        })
        && (item["status"].is_null() || item["status"] == "completed")
        && (item["id"].is_null()
            || item["id"]
                .as_str()
                .is_some_and(|id| !id.is_empty()))
        && (item["encrypted_content"].is_null() || item["encrypted_content"].is_string())
        && item["summary"].as_array().is_some_and(|summary| {
            summary.iter().all(|part| {
                part["type"] == "summary_text"
                    && part["text"].is_string()
                    && part.as_object().is_some_and(|fields| fields.len() == 2)
            })
        })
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
            let mut cursor = 0;
            while cursor < items.len() {
                let item = &items[cursor];
                cursor += 1;
                if valid_compaction_item(item) || reasoning_item(item) {
                    // Ciphertext remains uninterpreted and does not become prompt text.
                    continue;
                }
                if item["type"] == "function_call" {
                    // Validate call/result pairs as client history. The
                    // original entries pass unchanged to the compact wire.
                    let start = cursor - 1;
                    while cursor < items.len()
                        && matches!(
                            items[cursor]["type"].as_str(),
                            Some("function_call" | "function_call_output")
                        )
                    {
                        cursor += 1;
                    }
                    client_tools::parse_responses(&json!({"input":&items[start..cursor]}))
                        .map_err(admission_error)?;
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
