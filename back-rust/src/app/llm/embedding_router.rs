//! Standalone named-profile embeddings and their physical call journal.

use std::time::{Duration, Instant};

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode},
    routing::post,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::{
    app::agent::contracts::{AIResult, InferenceError, Usage},
    core::{
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

use super::{
    embedding::EmbeddingBatch,
    inference_router::{map_admission_error, map_store_error, require_llm_api},
    model_admission::embedding::admit_embedding_in,
    store::{InferenceAuthority, InferenceStore, StoreError},
    worker::account_physical,
};

const EMBEDDING_DEADLINE: Duration = Duration::from_secs(120);

#[cfg(test)]
mod tests;

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/api/profile/openai/embeddings", post(embeddings))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileEmbeddingInput {
    model: String,
    input: Texts,
    dimensions: Option<usize>,
    #[serde(default)]
    encoding_format: Encoding,
    #[serde(rename = "user")]
    _user: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Texts {
    Single(String),
    Batch(Vec<String>),
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Encoding {
    #[default]
    Float,
    Base64,
}

impl Encoding {
    fn name(self) -> &'static str {
        match self {
            Self::Float => "float",
            Self::Base64 => "base64",
        }
    }
}

async fn embeddings(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(input): Json<ProfileEmbeddingInput>,
) -> Result<(HeaderMap, Json<Value>), ApiError> {
    require_llm_api(&state, &actor, &headers).await?;
    let texts = match input.input {
        Texts::Single(text) => vec![text],
        Texts::Batch(texts) => texts,
    };
    let batch = EmbeddingBatch::new(texts, input.dimensions)
        .map_err(|error| map_admission_error(error, &headers))?;
    let mut transaction = state.pool.begin().await?;
    let model = admit_embedding_in(
        &mut transaction,
        actor.user.id,
        &input.model,
        state.encryption.as_deref(),
        batch.dimensions(),
    )
    .await
    .map_err(|error| map_store_error(StoreError::Admission(error), &headers))?;
    let authority = InferenceAuthority {
        requester_user_id: Some(actor.user.id),
        api_token_label: actor.api_token_label,
        authenticated_direct: true,
        ..Default::default()
    };
    let store = InferenceStore::new(state.pool);
    let call = store
        .start_embedding_call_in(
            &mut transaction,
            &authority,
            &model,
            &input.model,
            &json!({"correlation_ref": input.model, "input_count": batch.len(),
            "dimensions": batch.dimensions(), "encoding_format": input.encoding_format.name()}),
        )
        .await
        .map_err(|error| map_store_error(error, &headers))?;

    let id = call.id();
    let cancelled = CancellationToken::new();
    let _stop_on_disconnect = cancelled.clone().drop_guard();
    // Own the transaction and permit in the same work so a disconnect during
    // COMMIT still releases the committed permit and closes the physical call.
    let response = tokio::spawn(async move {
        transaction.commit().await?;
        let started = Instant::now();
        let mut result = AIResult {
            prompt: String::new(),
            system_prompt: String::new(),
            messages: Vec::new(),
            execution_time: 0.0,
            result: String::new(),
            structured_output: None,
            cost: 0.0,
            usage: Usage::default(),
            tools_used: Vec::new(),
            metadata: Map::new(),
            success: true,
        };
        let mut receipt = None;
        let output = tokio::select! {
            biased;
            _ = cancelled.cancelled() => Err(InferenceError::Cancelled),
            _ = state.shutdown.cancelled() => Err(InferenceError::Cancelled),
            output = tokio::time::timeout(EMBEDDING_DEADLINE, model.driver.run(batch)) =>
                output.unwrap_or(Err(InferenceError::Deadline)),
        };
        let response = output.and_then(|output| {
            result.usage = output.usage;
            receipt = Some(output.receipt);
            format_response(
                &input.model,
                output.vectors,
                output.raw_usage,
                input.encoding_format,
            )
        });
        if let Err(error) = response {
            result.fail(error);
        }
        result.execution_time = started.elapsed().as_secs_f64();
        let accounting = account_physical(&mut result, model.pricing, false);
        store
            .settle_embedding_call(
                &call,
                &result,
                accounting,
                receipt.as_ref(),
                matches!(response, Err(InferenceError::Cancelled)),
            )
            .await?;
        Ok::<_, StoreError>(response)
    })
    .await
    .map_err(|_| ApiError::internal())?
    .map_err(|error| map_store_error(error, &headers))?
    .map_err(|error| embedding_failure(error, &headers))?;

    let mut response_headers = HeaderMap::new();
    response_headers.insert(
        "x-galaris-llm-call-id",
        HeaderValue::from_str(&id.to_string()).map_err(|_| ApiError::internal())?,
    );
    Ok((response_headers, Json(response)))
}

fn embedding_failure(error: InferenceError, headers: &HeaderMap) -> ApiError {
    let status = if error == InferenceError::Cancelled {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::BAD_GATEWAY
    };
    ApiError::new(
        status,
        localized(
            headers,
            [
                "Embedding inference did not complete.",
                "L’inférence d’embeddings n’a pas abouti.",
                "向量嵌入推理未完成。",
            ],
        ),
    )
}

fn format_response(
    selector: &str,
    vectors: Vec<Vec<f64>>,
    usage: Option<Map<String, Value>>,
    encoding: Encoding,
) -> Result<Value, InferenceError> {
    let data = vectors
        .into_iter()
        .enumerate()
        .map(|(index, vector)| {
            let embedding = match encoding {
                Encoding::Float => json!(vector),
                Encoding::Base64 => {
                    let mut bytes = Vec::with_capacity(vector.len() * size_of::<f32>());
                    for value in vector {
                        let value = value as f32;
                        if !value.is_finite() {
                            return Err(InferenceError::Provider(
                                "An embedding exceeds the float32 range.",
                            ));
                        }
                        bytes.extend_from_slice(&value.to_le_bytes());
                    }
                    Value::String(STANDARD.encode(bytes))
                }
            };
            Ok(json!({"object": "embedding", "index": index, "embedding": embedding}))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut payload = json!({"object": "list", "model": selector, "data": data});
    if let Some(usage) = usage {
        payload["usage"] = Value::Object(usage);
    }
    Ok(payload)
}
