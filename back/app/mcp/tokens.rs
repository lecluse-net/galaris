//! Browser management of visible agent credentials. Managed runtime tokens
//! belong to their provisioning flow, even if a caller knows their row ID.
use crate::core::authorize::ActorGrants as _;
use super::credentials::{self, Kind};
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::{Actor, WebAccount},
};
use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::{get, put},
};
use serde::Deserialize;
use sqlx::{Postgres, Transaction};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/agents/{id}/mcp-tokens", get(list).post(create))
        .route(
            "/api/agents/{id}/mcp-tokens/{token_id}",
            put(update).delete(remove),
        )
}

#[derive(Deserialize)]
struct Create {
    label: Option<String>,
    #[serde(default = "default_enabled")]
    enabled: bool,
}

fn default_enabled() -> bool {
    true
}

#[derive(Deserialize)]
struct Changes {
    label: Option<String>,
    enabled: Option<bool>,
}

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid MCP token settings",
    )
}

fn label(value: Option<String>) -> Result<Option<String>, ApiError> {
    if value
        .as_ref()
        .is_some_and(|s| s.chars().count() > 100 || s.contains('\0'))
    {
        return Err(invalid());
    }
    Ok(value)
}

fn missing(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            ["Token not found", "Jeton introuvable", "未找到令牌"],
        ),
    )
}

async fn access(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
) -> Result<Transaction<'static, Postgres>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let rights = actor
        .lock_grants(
            &mut tx,
            headers,
            &["AGENT_EDIT"],
            &["MCP_API_ACCESS", "AGENT_MANAGE_ALL"],
        )
        .await?;
    if !rights.contains("MCP_API_ACCESS") {
        return Err(authorize::missing_privileges(headers, &["MCP_API_ACCESS"]));
    }
    let global = rights.contains("AGENT_MANAGE_ALL");
    if !crate::app::agent::lock_managed(&mut tx, agent, actor.user.id, global).await? {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                headers,
                ["Agent not found", "Agent introuvable", "未找到智能体"],
            ),
        ));
    }
    Ok(tx)
}

async fn list(
    State(state): State<AppState>,
    WebAccount(actor, headers): WebAccount,
    Path(agent): Path<i32>,
) -> Result<impl IntoResponse, ApiError> {
    let mut tx = access(&state, &actor, &headers, agent).await?;
    let encryption = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let tokens = credentials::list(&mut tx, encryption, agent).await?;
    tx.commit().await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(tokens)))
}

async fn create(
    State(state): State<AppState>,
    WebAccount(actor, headers): WebAccount,
    Path(agent): Path<i32>,
    body: Result<Option<Json<Create>>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let Json(input) = body.map_err(|_| invalid())?.unwrap_or(Json(Create {
        label: None,
        enabled: true,
    }));
    let mut tx = access(&state, &actor, &headers, agent).await?;
    let encryption = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let kind = Kind::Visible { label: label(input.label)?, enabled: input.enabled };
    let row = credentials::issue(&mut tx, encryption, agent, kind).await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(row),
    ))
}

async fn update(
    State(state): State<AppState>,
    WebAccount(actor, headers): WebAccount,
    Path((agent, id)): Path<(i32, i32)>,
    body: Result<Json<Changes>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let Json(input) = body.map_err(|_| invalid())?;
    let mut tx = access(&state, &actor, &headers, agent).await?;
    let encryption = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let row = credentials::update(
        &mut tx, encryption, agent, id, label(input.label)?, input.enabled,
    )
    .await?
    .ok_or_else(|| missing(&headers))?;
    tx.commit().await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(row)))
}

async fn remove(
    State(state): State<AppState>,
    WebAccount(actor, headers): WebAccount,
    Path((agent, id)): Path<(i32, i32)>,
) -> Result<StatusCode, ApiError> {
    let mut tx = access(&state, &actor, &headers, agent).await?;
    if !credentials::remove(&mut tx, agent, id).await? {
        return Err(missing(&headers));
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
