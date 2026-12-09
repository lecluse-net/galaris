use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, put},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::FromRow;

use super::{Actor, password::random_token};
use crate::core::{
    http::{ApiError, AppState, localized},
    params::crypto::Encryption,
};

#[derive(FromRow)]
struct TokenRow {
    id: i32,
    user_id: i32,
    label: Option<String>,
    token_encrypted: String,
    enabled: bool,
    created_at: DateTime<Utc>,
}

#[derive(Serialize)]
struct TokenResponse {
    id: i32,
    user_id: i32,
    label: Option<String>,
    token: String,
    enabled: bool,
    created_at: DateTime<Utc>,
}

impl TokenRow {
    fn response(self, token: String) -> TokenResponse {
        TokenResponse {
            id: self.id,
            user_id: self.user_id,
            label: self.label,
            token,
            enabled: self.enabled,
            created_at: self.created_at,
        }
    }

    fn masked(self, encryption: &Encryption) -> TokenResponse {
        let token = match encryption.decrypt(&self.token_encrypted) {
            Ok(value) if value.chars().count() > 20 => {
                let first: String = value.chars().take(8).collect();
                let last: String = value
                    .chars()
                    .rev()
                    .take(8)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                format!("{first}...{last}")
            }
            Ok(value) => value,
            Err(error) => {
                tracing::warn!(token_id = self.id, %error, "Could not decrypt a stored user token");
                "ut_***...***".to_owned()
            }
        };
        self.response(token)
    }
}

#[derive(Deserialize)]
struct Create {
    label: Option<String>,
    #[serde(default = "enabled")]
    enabled: bool,
}

fn enabled() -> bool {
    true
}

#[derive(Deserialize)]
struct Update {
    label: Option<String>,
    enabled: Option<bool>,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/auth/me/tokens", get(list).post(create))
        .route("/api/auth/me/tokens/{id}", put(update).delete(remove))
}

fn not_found(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            ["Token not found", "Jeton introuvable", "未找到令牌"],
        ),
    )
}

fn validate_label(label: Option<&str>) -> Result<(), ApiError> {
    if label.is_some_and(|label| label.chars().count() > 100) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Token label must contain at most 100 characters",
        ));
    }
    Ok(())
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    actor.require_web_session(&headers)?;
    let encryption = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let tokens: Vec<TokenRow> =
        sqlx::query_as("SELECT * FROM user_tokens WHERE user_id = $1 ORDER BY created_at DESC")
            .bind(actor.user.id)
            .fetch_all(&state.pool)
            .await?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(
            tokens
                .into_iter()
                .map(|row| row.masked(encryption))
                .collect::<Vec<_>>(),
        ),
    ))
}

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Option<Json<Create>>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    actor.require_web_session(&headers)?;
    let Json(body) = body
        .map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid user token"))?
        .unwrap_or(Json(Create {
            label: None,
            enabled: true,
        }));
    validate_label(body.label.as_deref())?;
    let encryption = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let token = format!("ut_{}", random_token::<48>()?);
    let token_hash = hex::encode(Sha256::digest(token.as_bytes()));
    let mut tx = state.pool.begin().await?;
    actor.lock_web_session(&mut tx, &headers).await?;
    let row: TokenRow = sqlx::query_as("INSERT INTO user_tokens(user_id, label, token_encrypted, token_hash, enabled) VALUES ($1,$2,$3,$4,$5) RETURNING *")
        .bind(actor.user.id).bind(body.label).bind(encryption.encrypt(&token)).bind(token_hash).bind(body.enabled)
        .fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(row.response(token)),
    ))
}

async fn update(
    State(state): State<AppState>,
    actor: Actor,
    Path(id): Path<i32>,
    headers: HeaderMap,
    body: Result<Json<Update>, JsonRejection>,
) -> Result<Json<TokenResponse>, ApiError> {
    actor.require_web_session(&headers)?;
    let Json(body) =
        body.map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid user token"))?;
    validate_label(body.label.as_deref())?;
    let encryption = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let mut tx = state.pool.begin().await?;
    actor.lock_web_session(&mut tx, &headers).await?;
    let row: TokenRow = sqlx::query_as("UPDATE user_tokens SET label = COALESCE($3, label), enabled = COALESCE($4, enabled) WHERE id = $1 AND user_id = $2 RETURNING *")
        .bind(id).bind(actor.user.id).bind(body.label).bind(body.enabled)
        .fetch_optional(&mut *tx).await?.ok_or_else(|| not_found(&headers))?;
    tx.commit().await?;
    Ok(Json(row.masked(encryption)))
}

async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    Path(id): Path<i32>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    actor.require_web_session(&headers)?;
    let mut tx = state.pool.begin().await?;
    actor.lock_web_session(&mut tx, &headers).await?;
    let result = sqlx::query("DELETE FROM user_tokens WHERE id = $1 AND user_id = $2")
        .bind(id)
        .bind(actor.user.id)
        .execute(&mut *tx)
        .await?;
    if result.rows_affected() == 0 {
        return Err(not_found(&headers));
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
