use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post, put},
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::PgConnection;

use super::{discovery, profile_selection, provider_admin};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

pub(super) mod catalogue;
mod changes;
pub(super) use changes::{next_code, seed};
const READ: &[&str] = &["LLM_PROFILE_ACCESS", "LLM_PROFILE_EDIT"];
const EDIT: &[&str] = &["LLM_PROFILE_EDIT"];

/// Installed only by the pilot while a separate consumer owns the index.
#[derive(Clone, Copy)]
pub(crate) struct OnVectorChange(
    pub  for<'a> fn(
        &'a mut PgConnection,
    ) -> futures_util::future::BoxFuture<'a, Result<(), sqlx::Error>>,
);

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/profile/models", get(selectors))
        .route("/api/profile/openai/models", get(openai_selectors))
        .route("/api/llm/openai/models", get(openai_models))
        .route(
            "/api/profile/anthropic/v1/models",
            get(super::chat_proxy::anthropic::profile_models),
        )
        .route("/api/llm-profiles", get(list).post(create))
        .route("/api/llm-profiles/default-fallback", put(set_fallback))
        .route(
            "/api/llm-profiles/{id}",
            get(read).put(update).delete(remove),
        )
        .route("/api/llm-profiles/{id}/use", post(activate))
}

fn missing(id: i32, headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        crate::core::http::localized(
            headers,
            [
                &format!("Profile {id} not found"),
                &format!("Profil {id} introuvable"),
                &format!("Profile {id} not found"),
            ],
        )
        .to_owned(),
    )
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, message)
}

async fn require(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    codes: &[&str],
) -> Result<(), ApiError> {
    authorize::require_any(&state.pool, actor, headers, codes).await
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, READ).await?;
    let profiles = discovery::profiles(&state.pool).await?;
    let fallback = profiles
        .iter()
        .find(|profile| profile.is_default_fallback)
        .map(|profile| profile.id);
    let selected = discovery::current(&state.pool).await?;
    Ok(Json(json!({
        "profiles":profiles.as_slice(),
        "current_profile_id":selected,"default_fallback_profile_id":fallback,
    })))
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, READ).await?;
    let profiles = discovery::profiles(&state.pool).await?;
    let profile = profiles.iter().find(|row| row.id == id).ok_or_else(|| missing(id, &headers))?;
    Ok(Json(json!(profile)))
}

fn clean_label(label: &str) -> Result<&str, ApiError> {
    let label = label.trim();
    if label.is_empty() || label.chars().count() > 100 {
        return Err(provider_admin::invalid(
            "A profile label must contain 1 to 100 characters",
        ));
    }
    Ok(label)
}

#[derive(Deserialize)]
struct Label {
    label: String,
}

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(input): Json<Label>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    require(&state, &actor, &headers, EDIT).await?;
    let label = clean_label(&input.label)?;
    let profile = changes::create(&state.pool, &actor, &headers, label).await?;
    Ok((StatusCode::CREATED, Json(profile)))
}

async fn update(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    listener: Option<axum::Extension<OnVectorChange>>,
    Json(raw): Json<Map<String, Value>>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, EDIT).await?;
    let result = changes::update(&state.pool, &actor, &headers, id, listener.map(|v| v.0), raw).await?;
    Ok(Json(result))
}

#[derive(Deserialize)]
struct Fallback {
    default_fallback_profile_id: Value,
}

async fn set_fallback(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(input): Json<Fallback>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, EDIT).await?;
    let selected = if input.default_fallback_profile_id.is_null() {
        None
    } else {
        Some(
            input
                .default_fallback_profile_id
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .filter(|n| *n > 0)
                .ok_or_else(|| provider_admin::invalid("Invalid fallback profile"))?,
        )
    };
    changes::set_fallback(&state.pool, &actor, &headers, selected).await?;
    Ok(Json(json!({"default_fallback_profile_id":selected})))
}

async fn activate(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    listener: Option<axum::Extension<OnVectorChange>>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, EDIT).await?;
    changes::activate(&state.pool, &actor, &headers, id, listener.map(|v| v.0)).await?;
    Ok(Json(json!({"profile_id":id,"current_profile_id":id})))
}

async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    listener: Option<axum::Extension<OnVectorChange>>,
) -> Result<StatusCode, ApiError> {
    require(&state, &actor, &headers, EDIT).await?;
    changes::remove(&state.pool, &actor, &headers, id, listener.map(|v| v.0)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn selectors(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let scope = catalogue::scope(&state, &headers, None).await?;
    let rows = scope.selectors(&["chat", "embedding", "decision"]).await?;
    Ok(openai_payload(rows))
}

async fn openai_selectors(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let scope = catalogue::scope(&state, &headers, None).await?;
    let rows = scope.selectors(&["chat", "embedding"]).await?;
    Ok(openai_payload(rows))
}

pub(super) async fn anthropic_selectors(scope: catalogue::Scope<'_>) -> Result<Json<Value>, ApiError> {
    let rows = scope.selectors(&["chat"]).await?;
    let first = rows.first().map(|(id, _)| id);
    let last = rows.last().map(|(id, _)| id);
    let data: Vec<_> = rows
        .iter()
        .map(|(id, _)| {
            json!({
                "id":id,"type":"model","display_name":id,"created_at":"1970-01-01T00:00:00Z",
            })
        })
        .collect();
    Ok(Json(
        json!({"data":data,"has_more":false,"first_id":first,"last_id":last}),
    ))
}

fn openai_payload(rows: Vec<(String, Option<i32>)>) -> Json<Value> {
    let data: Vec<_> = rows
        .into_iter()
        .map(|(id, context)| {
            json!({
                "id":id,"object":"model","created":0,"owned_by":"galaris","context_length":context,
            })
        })
        .collect();
    Json(json!({"object":"list","data":data}))
}

async fn openai_models(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let rows = catalogue::scope(&state, &headers, None).await?.models().await?;
    let data: Vec<_> = rows
        .into_iter()
        .map(|(id, _, context, provider)| {
            json!({
                "id":id,"object":"model","created":0,"owned_by":provider,"context_length":context,
            })
        })
        .collect();
    Ok(Json(json!({"object":"list","data":data})))
}
