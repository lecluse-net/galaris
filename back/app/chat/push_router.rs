use axum::{
    Json, Router,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::{delete, get, post},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{message_router::lock_chat_grant, push_service};
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    params::web_push,
    user::LocalizedAccount,
};

const ACCESS: &str = "CHAT_ACCESS";

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/chat/push/configuration", get(configuration::<true>))
        .route(
            "/api/chat/push/subscriptions",
            post(register).delete(disable),
        )
}

/// DbAdmin initializes the identity before Python takes its startup snapshot.
/// Keep registration with the worker that owns delivery during coexistence.
pub(crate) fn coexist_routes() -> Router<AppState> {
    Router::new()
        .route("/api/chat/push/configuration", get(configuration::<false>))
        .route("/api/chat/push/subscriptions", delete(disable))
}

#[derive(Serialize)]
struct Configuration {
    available: bool,
    public_key: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Keys {
    p256dh: String,
    auth: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Registration {
    endpoint: String,
    expiration_time: Option<f64>,
    keys: Keys,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SubscriptionEndpoint {
    endpoint: String,
}

#[derive(Serialize)]
struct Subscription {
    id: Uuid,
    enabled: bool,
}

#[derive(Serialize)]
struct MutationResult {
    ok: bool,
}

async fn configuration<const INITIALIZE: bool>(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
) -> Result<Json<Configuration>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &[ACCESS]).await?;
    let identity = if INITIALIZE {
        identity(&state).await
    } else if let Some(encryption) = state.encryption.as_deref() {
        let mut connection = state.pool.acquire().await?;
        web_push::read_locked(&mut connection, encryption)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "Shared Web Push identity unavailable");
                None
            })
    } else {
        None
    };
    Ok(Json(Configuration {
        available: identity.is_some(),
        public_key: identity.map_or_else(String::new, |identity| identity.public_key().to_owned()),
    }))
}

async fn register(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    body: Result<Json<Registration>, JsonRejection>,
) -> Result<(StatusCode, Json<Subscription>), ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &[ACCESS]).await?;
    let Json(input) = body.map_err(|_| invalid(&headers))?;
    let endpoint = validated_endpoint(&headers, &input.endpoint)?;
    if !bounded(&input.keys.p256dh, 512) || !bounded(&input.keys.auth, 512) {
        return Err(invalid(&headers));
    }
    let expiration = match input.expiration_time {
        Some(value) => Some(push_service::expiration(value).ok_or_else(|| invalid(&headers))?),
        None => None,
    };
    let encryption = state
        .encryption
        .as_deref()
        .ok_or_else(|| unavailable(&headers))?;
    if identity(&state).await.is_none() {
        return Err(unavailable(&headers));
    }
    let mut db = state.pool.begin().await?;
    if lock_chat_grant(&mut db, &actor, ACCESS).await?.is_none() {
        return Err(forbidden(&headers));
    }
    let id = push_service::register(
        &mut db,
        encryption,
        actor.user.id,
        endpoint,
        &input.keys.p256dh,
        &input.keys.auth,
        expiration,
    )
    .await
    .map_err(|error| match error {
        sqlx::Error::Database(ref cause) if cause.code().as_deref() == Some("55P03") => {
            ApiError::new(StatusCode::SERVICE_UNAVAILABLE, localized(&headers, [
                "The Web Push subscription is busy. Please retry.",
                "L’abonnement Web Push est occupé. Veuillez réessayer.",
                "Web Push 订阅正忙，请重试。",
            ]))
        }
        error => ApiError::from(error),
    })?;
    db.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(Subscription { id, enabled: true }),
    ))
}

async fn disable(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    body: Result<Json<SubscriptionEndpoint>, JsonRejection>,
) -> Result<Json<MutationResult>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &[ACCESS]).await?;
    let Json(input) = body.map_err(|_| invalid(&headers))?;
    let endpoint = validated_endpoint(&headers, &input.endpoint)?;
    let mut db = state.pool.begin().await?;
    if lock_chat_grant(&mut db, &actor, ACCESS).await?.is_none() {
        return Err(forbidden(&headers));
    }
    push_service::disable(&mut db, actor.user.id, endpoint).await?;
    db.commit().await?;
    Ok(Json(MutationResult { ok: true }))
}

async fn identity(state: &AppState) -> Option<web_push::Identity> {
    push_service::identity(&state.pool, state.encryption.as_deref()?).await
}

fn bounded(text: &str, max_chars: usize) -> bool {
    !text.is_empty() && text.chars().take(max_chars + 1).count() <= max_chars
}

fn validated_endpoint<'a>(headers: &HeaderMap, value: &'a str) -> Result<&'a str, ApiError> {
    if !bounded(value, 4096) {
        return Err(invalid(headers));
    }
    push_service::endpoint(value).ok_or_else(|| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                headers,
                [
                    "A Web Push endpoint must be an HTTPS URL without credentials.",
                    "Une adresse Web Push doit être une URL HTTPS sans identifiants.",
                    "Web Push 端点必须是不含凭据的 HTTPS URL。",
                ],
            ),
        )
    })
}

fn invalid(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid Web Push subscription.",
                "Abonnement Web Push invalide.",
                "Web Push 订阅无效。",
            ],
        ),
    )
}

fn unavailable(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        localized(
            headers,
            [
                "Web Push is not configured on this Galaris instance.",
                "Web Push n’est pas configuré sur cette instance Galaris.",
                "此 Galaris 实例未配置 Web Push。",
            ],
        ),
    )
}

fn forbidden(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        localized(
            headers,
            [
                "Chat access denied.",
                "Accès au Chat refusé.",
                "拒绝访问聊天。",
            ],
        ),
    )
}

#[cfg(test)]
mod tests;
