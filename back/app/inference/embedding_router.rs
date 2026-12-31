//! Standalone named-profile embeddings and their physical call journal.

use crate::core::authorize::ActorGrants as _;
use std::time::Instant;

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
use uuid::Uuid;

use crate::{
    app::inference::contracts::{AIResult, InferenceError, Usage},
    core::{
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

use super::{
    configured_embeddings::{shared_selector, shared_search_key},
    embedding::EmbeddingBatch,
    inference_router::{map_admission_error, map_store_error, require_llm_api},
    model_admission::{AdmissionError, embedding::admit_embedding_in},
    store::{InferenceAuthority, InferenceStore, StoreError},
    worker::account_physical,
};


#[cfg(test)]
#[path = "tests/embedding_router/mod.rs"]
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
    let selector = input.model.clone();
    let (id, response) = execute_embedding(
        &state,
        &actor,
        &headers,
        Some(input.model),
        batch,
        input.encoding_format,
        move |vectors, usage| format_response(&selector, vectors, usage, input.encoding_format),
    )
    .await?;
    let mut response_headers = HeaderMap::new();
    response_headers.insert(
        "x-galaris-llm-call-id",
        HeaderValue::from_str(&id.to_string()).map_err(|_| ApiError::internal())?,
    );
    Ok((response_headers, Json(response)))
}

/// A retrieval batch uses only the configured installation-wide profile.
/// A missing, private or unavailable vector service leaves lexical retrieval available.
pub(super) async fn document_vectors(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    texts: Vec<String>,
) -> Result<(Uuid, Vec<Vec<f64>>), ApiError> {
    let batch =
        EmbeddingBatch::new(texts, None).map_err(|error| map_admission_error(error, headers))?;
    execute_embedding(
        state,
        actor,
        headers,
        None,
        batch,
        Encoding::Float,
        |vectors, _| Ok(vectors),
    )
    .await
}

async fn execute_embedding<T: Send + 'static>(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    selector: Option<String>,
    batch: EmbeddingBatch,
    encoding: Encoding,
    project: impl FnOnce(Vec<Vec<f64>>, Option<Map<String, Value>>) -> Result<T, InferenceError>
    + Send
    + 'static,
) -> Result<(Uuid, T), ApiError> {
    let retrieval = selector.is_none();
    let mut pending = None;
    let (transaction, selector, model) = loop {
        let mut transaction = state.pool.begin().await?;
        actor
            .lock_grant(&mut transaction, headers, &["LLM_API_ACCESS"])
            .await?;
        let selected = match selector.clone() {
            Some(explicit) => explicit,
            None => shared_selector(&mut transaction).await?.ok_or_else(|| {
                ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "No shared vector profile")
            })?,
        };
        let error = match admit_embedding_in(
            &mut transaction,
            actor.user.id,
            &selected,
            state.encryption.as_deref(),
            batch.dimensions(),
            &mut pending,
        )
        .await
        {
            Ok(model) => break (transaction, selected, model),
            Err(error) => error,
        };
        transaction.rollback().await?;
        if matches!(
            error,
            AdmissionError::ProviderCapacity | AdmissionError::BudgetBusy
        ) && let Some(waiting) = &pending
            && waiting.wait_for_turn(&state.shutdown, || async {
                let mut check = state.pool.begin().await?;
                actor.lock_grant(&mut check, headers, &["LLM_API_ACCESS"]).await?;
                check.rollback().await?;
                Ok::<_, ApiError>(())
            }).await?
        {
            continue;
        }
        return Err(map_store_error(StoreError::Admission(error), headers));
    };
    let authority = InferenceAuthority {
        requester_user_id: Some(actor.user.id),
        api_token_label: actor.api_token_label.clone(),
        authenticated_direct: true,
        ..Default::default()
    };
    Accepted {
        authority,
        model,
        selector,
        batch,
        encoding,
        retrieval,
    }
    .execute(&state.pool, &state.shutdown, headers, transaction, project)
    .await
}

pub(crate) struct Accepted {
    authority: InferenceAuthority,
    model: super::model_admission::embedding::AdmittedEmbedding,
    selector: String,
    batch: EmbeddingBatch,
    encoding: Encoding,
    retrieval: bool,
}

/// Authorize one shared provider in the same transaction that owns the
/// private file, the agent token and the current tool permissions.
pub(crate) async fn search_profile(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    requester: i32,
) -> Result<Option<String>, sqlx::Error> {
    if !crate::core::authorize::lock_any(tx, requester, None, &["LLM_API_ACCESS"]).await? {
        return Ok(None);
    }
    shared_search_key(tx).await
}

impl Accepted {
    pub(crate) async fn for_file_search(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        key: Option<&crate::core::crypto::Encryption>,
        requester: i32,
        agent: i32,
        texts: Vec<String>,
    ) -> Result<Option<Self>, ApiError> {
        let Some(selector) = shared_selector(tx).await? else {
            return Ok(None);
        };
        let Ok(batch) = EmbeddingBatch::new(texts, None) else {
            return Ok(None);
        };
        let model = match admit_embedding_in(tx, requester, &selector, key, None, &mut None).await {
            Ok(model) => model,
            Err(AdmissionError::Inference(InferenceError::Storage)) => {
                return Err(ApiError::internal());
            }
            Err(_) => return Ok(None),
        };
        let authority = InferenceAuthority {
            requester_user_id: Some(requester),
            source_kind: Some("file_search".into()),
            source_id: Some(agent.to_string()),
            ..Default::default()
        };
        Ok(Some(Self {
            authority,
            model,
            selector,
            batch,
            encoding: Encoding::Float,
            retrieval: true,
        }))
    }

    pub(crate) async fn search(
        self,
        state: &AppState,
        tx: sqlx::Transaction<'static, sqlx::Postgres>,
    ) -> Result<(Uuid, Vec<Vec<f64>>), ApiError> {
        self.search_in_worker(&state.pool, &state.shutdown, tx).await
    }

    pub(crate) async fn search_in_worker(
        self,
        pool: &sqlx::PgPool,
        shutdown: &CancellationToken,
        tx: sqlx::Transaction<'static, sqlx::Postgres>,
    ) -> Result<(Uuid, Vec<Vec<f64>>), ApiError> {
        self.execute(pool, shutdown, &HeaderMap::new(), tx, |v, _| Ok(v))
            .await
    }

    async fn execute<T: Send + 'static>(
        self,
        pool: &sqlx::PgPool,
        shutdown: &CancellationToken,
        headers: &HeaderMap,
        mut transaction: sqlx::Transaction<'static, sqlx::Postgres>,
        project: impl FnOnce(Vec<Vec<f64>>, Option<Map<String, Value>>) -> Result<T, InferenceError>
        + Send
        + 'static,
    ) -> Result<(Uuid, T), ApiError> {
        let Self {
            authority,
            model,
            selector,
            batch,
            encoding,
            retrieval,
        } = self;
        let store = InferenceStore::new(pool.clone());
        let shutdown = shutdown.clone();
        let mut trace = json!({"correlation_ref": selector, "input_count": batch.len(),
            "dimensions": batch.dimensions(), "encoding_format": encoding.name()});
        if retrieval {
            trace["document_retrieval"] = json!(true);
        }
        let call = store
            .start_embedding_call_in(&mut transaction, &authority, &model, &selector, &trace)
            .await
            .map_err(|error| map_store_error(error, &headers))?;

        let id = call.id();
        let cancelled = CancellationToken::new();
        let _stop_on_disconnect = cancelled.clone().drop_guard();
        // Own the transaction and permit in the same work so a disconnect during
        // COMMIT still releases the committed permit and closes the physical call.
        let response = tokio::spawn(async move {
            transaction.commit().await?;
            model.ticket.admitted();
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
            let mut diagnostic = json!({
                "input_count": batch.len(), "dimensions": batch.dimensions(),
                "document_retrieval": retrieval, "encoding_format": encoding.name(),
            });
            let output = tokio::select! {
                biased;
                _ = cancelled.cancelled() => Err(InferenceError::Cancelled),
                _ = shutdown.cancelled() => Err(InferenceError::Cancelled),
                output = model.driver.run_traced(batch, &mut diagnostic) => output,
            };
            let response = output.and_then(|output| {
                result.usage = output.usage;
                receipt = Some(output.receipt);
                project(output.vectors, output.raw_usage)
            });
            if let Err(error) = response {
                result.fail(error);
                result.metadata.insert("embedding_diagnostic".into(), diagnostic);
            }
            result.execution_time = started.elapsed().as_secs_f64();
            let accounting = account_physical(&mut result, model.pricing);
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

        Ok((id, response))
    }
}

fn embedding_failure(error: InferenceError, headers: &HeaderMap) -> ApiError {
    use super::embedding::{CONNECTION_FAILED, READ_FAILED, TIMED_OUT, TRANSPORT_FAILED};
    let status = if error == InferenceError::Cancelled {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::BAD_GATEWAY
    };
    ApiError::new(
        status,
        localized(
            headers,
            match error {
                InferenceError::Provider(CONNECTION_FAILED) => [
                    CONNECTION_FAILED,
                    "Connexion au fournisseur d’embeddings impossible.",
                    "无法连接到向量嵌入服务。",
                ],
                InferenceError::Provider(TIMED_OUT) => [
                    TIMED_OUT,
                    "Le délai de réponse du fournisseur d’embeddings a expiré.",
                    "向量嵌入服务请求超时。",
                ],
                InferenceError::Provider(READ_FAILED) => [
                    READ_FAILED,
                    "Impossible de lire la réponse du fournisseur d’embeddings.",
                    "无法读取向量嵌入服务的响应。",
                ],
                InferenceError::Provider(TRANSPORT_FAILED) => [
                    TRANSPORT_FAILED,
                    "La communication avec le fournisseur d’embeddings a échoué.",
                    "与向量嵌入服务通信失败。",
                ],
                _ => [
                    "Embedding inference did not complete.",
                    "L’inférence d’embeddings n’a pas abouti.",
                    "向量嵌入推理未完成。",
                ],
            },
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
