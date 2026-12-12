//! Browser management of visible agent credentials. Managed runtime tokens
//! belong to their provisioning flow, even if a caller knows their row ID.
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    params::crypto::Encryption,
    user::{Actor, WebAccount, random_token},
};
use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::{get, put},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, Postgres, Transaction};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/agents/{id}/mcp-tokens", get(list).post(create))
        .route(
            "/api/agents/{id}/mcp-tokens/{token_id}",
            put(update).delete(remove),
        )
}

#[derive(Serialize, FromRow)]
struct Token {
    id: i32,
    agent_id: i32,
    label: Option<String>,
    token: String,
    enabled: bool,
    #[serde(serialize_with = "crate::core::http::timestamp")]
    created_at: DateTime<Utc>,
}

impl Token {
    fn masked(mut self, encryption: &Encryption) -> Self {
        self.token = match encryption.decrypt(&self.token) {
            Ok(plain) if plain.is_ascii() && plain.len() > 20 => {
                format!("{}...{}", &plain[..8], &plain[plain.len() - 8..])
            }
            _ => "mcp_***...***".into(),
        };
        self
    }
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
    actor.lock_grant(&mut tx, headers, &["AGENT_EDIT"]).await?;
    if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["MCP_API_ACCESS"]).await? {
        return Err(authorize::missing_privileges(headers, &["MCP_API_ACCESS"]));
    }
    let global =
        authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    sqlx::query(
        "SELECT id FROM agents WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3) FOR SHARE",
    )
    .bind(agent)
    .bind(actor.user.id)
    .bind(global)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                headers,
                ["Agent not found", "Agent introuvable", "未找到智能体"],
            ),
        )
    })?;
    Ok(tx)
}

async fn list(
    State(state): State<AppState>,
    WebAccount(actor, headers): WebAccount,
    Path(agent): Path<i32>,
) -> Result<impl IntoResponse, ApiError> {
    let mut tx = access(&state, &actor, &headers, agent).await?;
    let encryption = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let tokens = sqlx::query_as::<_, Token>(
        "SELECT id,agent_id,label,token_encrypted AS token,enabled,created_at
         FROM agent_mcp_tokens WHERE agent_id=$1 AND NOT hidden ORDER BY created_at DESC,id DESC",
    )
    .bind(agent)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(
            tokens
                .into_iter()
                .map(|t| t.masked(encryption))
                .collect::<Vec<_>>(),
        ),
    ))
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
    let plain = format!("mcp_{}", random_token::<48>()?);
    let mut row=sqlx::query_as::<_,Token>(
        "INSERT INTO agent_mcp_tokens(agent_id,label,token_encrypted,token_hash,enabled,hidden)
         VALUES($1,$2,$3,$4,$5,false) RETURNING id,agent_id,label,''::text AS token,enabled,created_at")
        .bind(agent).bind(label(input.label)?).bind(encryption.encrypt(&plain))
        .bind(hex::encode(Sha256::digest(plain.as_bytes()))).bind(input.enabled)
        .fetch_one(&mut *tx).await?;
    tx.commit().await?;
    row.token = plain;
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
    let row = sqlx::query_as::<_, Token>(
        "UPDATE agent_mcp_tokens SET label=coalesce($3,label),enabled=coalesce($4,enabled)
         WHERE id=$1 AND agent_id=$2 AND NOT hidden
         RETURNING id,agent_id,label,token_encrypted AS token,enabled,created_at",
    )
    .bind(id)
    .bind(agent)
    .bind(label(input.label)?)
    .bind(input.enabled)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| missing(&headers))?;
    if !row.enabled {
        crate::app::services::revoke_contexts_in(&mut tx, agent, &[format!("principal:{id}")])
            .await?;
    }
    tx.commit().await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(row.masked(encryption)),
    ))
}

async fn remove(
    State(state): State<AppState>,
    WebAccount(actor, headers): WebAccount,
    Path((agent, id)): Path<(i32, i32)>,
) -> Result<StatusCode, ApiError> {
    let mut tx = access(&state, &actor, &headers, agent).await?;
    sqlx::query(
        "DELETE FROM agent_mcp_tokens WHERE id=$1 AND agent_id=$2 AND NOT hidden RETURNING id",
    )
    .bind(id)
    .bind(agent)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| missing(&headers))?;
    crate::app::services::revoke_contexts_in(&mut tx, agent, &[format!("principal:{id}")]).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
