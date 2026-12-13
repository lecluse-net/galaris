//! Meta subscription verification. Event delivery remains a separate POST contract.
use axum::{
    Router,
    extract::{Path, RawQuery, State},
    http::StatusCode,
    routing::get,
};
use sqlx::PgExecutor;
use subtle::ConstantTimeEq;

use crate::{
    app::connection::messenger_account::matches_protocol,
    core::{
        http::{ApiError, AppState},
        params::{self, crypto::Encryption},
    },
};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/whatsapp/webhook", get(global).post(super::receive::global))
        .route("/api/whatsapp/webhook/{service_id}", get(service).post(super::receive::service))
}

async fn global(
    State(state): State<AppState>,
    RawQuery(query): RawQuery,
) -> Result<String, ApiError> {
    verify(&state.pool, state.encryption.as_deref(), None, query.as_deref()).await
}

async fn service(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    RawQuery(query): RawQuery,
) -> Result<String, ApiError> {
    verify(&state.pool, state.encryption.as_deref(), Some(id), query.as_deref()).await
}

pub(super) fn reject(status: StatusCode) -> ApiError {
    ApiError::new(status, status.canonical_reason().unwrap_or_default())
}

async fn verify<'e>(
    db: impl PgExecutor<'e>,
    key: Option<&Encryption>,
    service_id: Option<i64>,
    query: Option<&str>,
) -> Result<String, ApiError> {
    let configured = credential(db, key, service_id, false).await?;
    challenge(query.unwrap_or_default(), &configured)
}

pub(super) async fn credential<'e>(
    db: impl PgExecutor<'e>,
    key: Option<&Encryption>,
    service_id: Option<i64>,
    delivery: bool,
) -> Result<String, ApiError> {
    let (param, field, minimum) = if delivery {
        ("MESSENGER_WHATSAPP_APP_SECRET", "app_secret", 32)
    } else {
        ("MESSENGER_WHATSAPP_VERIFY_TOKEN", "verify_token", 16)
    };
    // One snapshot. A missing Service must never fall back to the instance token.
    let (channels, kind, stored): (Option<String>, Option<String>, Option<String>) =
        sqlx::query_as(
            "SELECT (SELECT value FROM public.params WHERE name='MESSENGER_ENABLED_CHANNELS'),
                    s.messenger_config->>'service',
                    CASE WHEN $1::bigint IS NULL THEN
                        (SELECT value FROM public.params WHERE name=$2)
                    WHEN jsonb_typeof(s.messenger_config->'settings'->$3::text)='string'
                        THEN s.messenger_config->'settings'->>$3::text
                    END
             FROM (SELECT 1) AS singleton LEFT JOIN public.services s ON s.id=$1",
        )
        .bind(service_id)
        .bind(param)
        .bind(field)
        .fetch_one(db)
        .await
        .map_err(|_| ApiError::internal())?;
    if !params::normalized_runtime_value("MESSENGER_ENABLED_CHANNELS", channels.as_deref())
        .and_then(|value| serde_json::from_str::<Vec<String>>(&value).ok())
        .is_some_and(|channels| channels.iter().any(|channel| channel == "whatsapp"))
    {
        return Err(reject(StatusCode::NOT_FOUND));
    }
    let unavailable = || reject(StatusCode::SERVICE_UNAVAILABLE);
    if service_id.is_some() && !kind.as_deref().is_some_and(|s| matches_protocol(s, "whatsapp")) {
        return Err(unavailable());
    }
    let configured = params::reveal_managed_secret(
        key.ok_or_else(unavailable)?,
        stored.as_deref().ok_or_else(unavailable)?,
    )
    .map_err(|_| unavailable())?;
    if configured.is_empty()
        || (service_id.is_none()
            && std::env::var("APP_ENV").as_deref() != Ok("dev")
            && configured.chars().count() < minimum)
    {
        return Err(unavailable());
    }
    Ok(configured.into_owned())
}

fn challenge(query: &str, configured: &str) -> Result<String, ApiError> {
    let (mut mode, mut token, mut value) = (None, None, None);
    for (name, field) in url::form_urlencoded::parse(query.as_bytes()) {
        match name.as_ref() {
            "hub.mode" => mode = Some(field),
            "hub.verify_token" => token = Some(field),
            "hub.challenge" => value = Some(field),
            _ => {}
        }
    }
    if mode.as_deref() != Some("subscribe") || value.as_deref().is_none_or(str::is_empty) {
        return Err(reject(StatusCode::BAD_REQUEST));
    }
    if !bool::from(token.unwrap_or_default().as_bytes().ct_eq(configured.as_bytes())) {
        return Err(reject(StatusCode::FORBIDDEN));
    }
    Ok(value.unwrap_or_default().into_owned())
}

#[cfg(test)]
mod tests;
