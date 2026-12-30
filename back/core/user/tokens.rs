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
use sqlx::{FromRow, PgConnection, PgExecutor, PgPool, Postgres, Transaction};

use super::{WebAccount, password::random_token};
use crate::core::{
    http::{ApiError, AppState, localized},
    params::crypto::Encryption,
};

/// Bind only the durable token ID to a job. Each later check must pin that
/// same enabled token for the same owner.
pub(crate) async fn lock_token_by_hash(
    db: impl PgExecutor<'_>,
    user: i32,
    hash: &str,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT id FROM public.user_tokens WHERE user_id=$1 AND token_hash=$2 AND enabled FOR SHARE",
    )
    .bind(user)
    .bind(hash)
    .fetch_optional(db)
    .await
}

pub(crate) async fn lock_token(
    db: &mut PgConnection,
    user: i32,
    id: i32,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT id FROM public.user_tokens WHERE user_id=$1 AND id=$2 AND enabled FOR SHARE",
    )
    .bind(user)
    .bind(id)
    .fetch_optional(db)
    .await
}

/// Deferred operations persist a fingerprint of a token hash. Recheck
/// eligibility and pin the corresponding live token under the owner lock.
pub(crate) async fn lock_token_fingerprint(
    db: &mut PgConnection,
    user: i32,
    hash: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.user_tokens t JOIN public.users u ON t.user_id=u.id
         WHERE t.user_id=$1 AND u.is_active AND NOT u.invitation_pending AND t.enabled
         AND encode(sha256(convert_to(t.token_hash,'UTF8')),'hex')=$2 FOR SHARE OF t)",
    )
    .bind(user)
    .bind(hash)
    .fetch_one(db)
    .await
}

#[derive(FromRow)]
struct TokenRow {
    id: i32,
    user_id: i32,
    label: Option<String>,
    token_encrypted: String,
    enabled: bool,
    created_at: DateTime<Utc>,
}

const TOKEN_COLUMNS: &str = "id,user_id,label,token_encrypted,enabled,created_at";

#[derive(Serialize)]
struct TokenResponse {
    id: i32,
    user_id: i32,
    label: Option<String>,
    token: String,
    enabled: bool,
    #[serde(serialize_with = "crate::core::http::timestamp")]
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
        return Err(ApiError::body_validation(
            "label",
            "string_too_long",
            "String should have at most 100 characters",
        ));
    }
    Ok(())
}

const NO_STORE: [(axum::http::HeaderName, &str); 1] = [(axum::http::header::CACHE_CONTROL, "no-store")];

async fn list(
    State(state): State<AppState>,
    WebAccount(actor, _): WebAccount,
) -> Result<impl IntoResponse, ApiError> {
    let encryption = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let tokens = TokenRow::masked_list(&state.pool, actor.user.id, encryption).await?;
    Ok((NO_STORE, Json(tokens)))
}

async fn create(
    State(state): State<AppState>,
    account: WebAccount,
    body: Result<Option<Json<Create>>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let Json(body) = body
        .map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid user token"))?
        .unwrap_or(Json(Create {
            label: None,
            enabled: true,
        }));
    validate_label(body.label.as_deref())?;
    let encryption = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let tokens = TokenWriter::begin(&state.pool, account).await?;
    let token = tokens.issue(body, encryption).await?;
    Ok((StatusCode::CREATED, NO_STORE, Json(token)))
}

async fn update(
    State(state): State<AppState>,
    account: WebAccount,
    Path(id): Path<i32>,
    body: Result<Json<Update>, JsonRejection>,
) -> Result<Json<TokenResponse>, ApiError> {
    let Json(body) =
        body.map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid user token"))?;
    validate_label(body.label.as_deref())?;
    let encryption = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let tokens = TokenWriter::begin(&state.pool, account).await?;
    Ok(Json(tokens.change(id, body).await?.masked(encryption)))
}

async fn remove(
    State(state): State<AppState>,
    account: WebAccount,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    let tokens = TokenWriter::begin(&state.pool, account).await?;
    tokens.remove(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

impl TokenRow {
    async fn masked_list(
        pool: &PgPool,
        user: i32,
        encryption: &Encryption,
    ) -> Result<Vec<TokenResponse>, sqlx::Error> {
        let tokens: Vec<Self> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {TOKEN_COLUMNS} FROM public.user_tokens WHERE user_id=$1 ORDER BY created_at DESC"
        )))
        .bind(user)
        .fetch_all(pool)
        .await?;
        Ok(tokens.into_iter().map(|row| row.masked(encryption)).collect())
    }
}

/// Each credential mutation is scoped to the locked browser owner. Only a
/// successful new issuance returns plaintext, and only after its commit.
struct TokenWriter<'a> {
    owner: i32,
    headers: HeaderMap,
    tx: Transaction<'a, Postgres>,
}

impl<'a> TokenWriter<'a> {
    async fn begin(pool: &'a PgPool, WebAccount(actor, headers): WebAccount) -> Result<Self, ApiError> {
        let mut tx = pool.begin().await?;
        actor.lock_web_session(&mut tx, &headers).await?;
        Ok(Self { owner: actor.user.id, headers, tx })
    }

    async fn issue(mut self, body: Create, encryption: &Encryption) -> Result<TokenResponse, ApiError> {
        let token = format!("ut_{}", random_token::<48>()?);
        let token_hash = hex::encode(Sha256::digest(token.as_bytes()));
        let (id, created_at) = sqlx::query_as(
            "INSERT INTO public.user_tokens(user_id,label,token_encrypted,token_hash,enabled)
             VALUES ($1,$2,$3,$4,$5) RETURNING id,created_at",
        )
        .bind(self.owner)
        .bind(&body.label)
        .bind(encryption.encrypt(&token))
        .bind(token_hash)
        .bind(body.enabled)
        .fetch_one(&mut *self.tx)
        .await?;
        self.tx.commit().await?;
        Ok(TokenResponse { id, created_at, user_id: self.owner, label: body.label, enabled: body.enabled, token })
    }

    async fn change(mut self, id: i32, body: Update) -> Result<TokenRow, ApiError> {
        let changed = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "UPDATE public.user_tokens SET label=coalesce($3,label),enabled=coalesce($4,enabled)
             WHERE id=$1 AND user_id=$2
               AND (label IS DISTINCT FROM coalesce($3,label) OR enabled IS DISTINCT FROM coalesce($4,enabled))
             RETURNING {TOKEN_COLUMNS}"
        )))
        .bind(id)
        .bind(self.owner)
        .bind(body.label)
        .bind(body.enabled)
        .fetch_optional(&mut *self.tx)
        .await?;
        let row: TokenRow = match changed {
            Some(row) => row,
            None => sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT {TOKEN_COLUMNS} FROM public.user_tokens WHERE id=$1 AND user_id=$2"
            )))
            .bind(id)
            .bind(self.owner)
            .fetch_optional(&mut *self.tx)
            .await?
            .ok_or_else(|| not_found(&self.headers))?,
        };
        self.tx.commit().await?;
        Ok(row)
    }

    async fn remove(mut self, id: i32) -> Result<(), ApiError> {
        let result = sqlx::query("DELETE FROM public.user_tokens WHERE id=$1 AND user_id=$2")
            .bind(id)
            .bind(self.owner)
            .execute(&mut *self.tx)
            .await?;
        if result.rows_affected() == 0 {
            return Err(not_found(&self.headers));
        }
        self.tx.commit().await?;
        Ok(())
    }
}
