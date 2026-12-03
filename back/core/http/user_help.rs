//! Browser-only contextual help state for the authenticated account.

use std::sync::Arc;

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::{get, put},
};
use galaris_database::{Connection, PgPool};
use galaris_params::ParameterEncryption;
use galaris_user::{
    access::AccessMethod,
    help::{self, HelpKey, InvalidHelpKey},
};
use serde_json::json;

use crate::{
    application_route::{ApplicationReads, reject_method, secure_routes},
    browser_login::{internal_error, issue, validation_error},
    readiness::HttpError,
};

const WEB_SESSION_REQUIRED: &str = "user_api.errors.web_session_required";

#[derive(Clone)]
struct Context {
    reads: ApplicationReads,
    writer: PgPool,
}

pub(crate) fn router(
    reader: PgPool,
    writer: PgPool,
    encryption: Option<Arc<ParameterEncryption>>,
) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/auth/me/help-dismissals",
                get(list).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/auth/me/help-dismissals/{help_key}",
                put(dismiss).fallback(reject_method),
            )
            .with_state(Context {
                reads: ApplicationReads::with_encryption(reader, encryption),
                writer,
            }),
    )
}

async fn list(State(context): State<Context>, headers: HeaderMap) -> Response {
    // The virtual user gate checks the active account and credential without
    // requiring a selected role, as for the original privilege-free route.
    context
        .reads
        .authorized_response(&headers, &["user"], |connection, caller| {
            Box::pin(async move {
                if !matches!(caller.identity.method, AccessMethod::BrowserJwt { .. }) {
                    return Ok(web_session_required(
                        caller.message(connection, WEB_SESSION_REQUIRED).await?,
                    ));
                }
                let keys = help::list_dismissed(connection, caller.identity.user_id).await?;
                Ok(([(header::CACHE_CONTROL, "no-store")], Json(keys)).into_response())
            })
        })
        .await
}

async fn dismiss(
    State(context): State<Context>,
    headers: HeaderMap,
    Path(raw_key): Path<String>,
) -> Response {
    let identity = match context.reads.authorize(&headers, &["user"]).await {
        Ok(identity) => identity,
        Err(denial) => return denial,
    };
    if !matches!(identity.method, AccessMethod::BrowserJwt { .. }) {
        // Use the same verified-account locale as the read. No writer pool
        // connection is needed for Personal tokens or invalid help keys.
        let Ok(mut connection) = context.reads.pool().acquire().await else {
            return internal_error();
        };
        let (language, default) = context
            .reads
            .public_language(&mut connection, &headers)
            .await;
        return web_session_required(galaris_i18n::t(WEB_SESSION_REQUIRED, language, default));
    }
    let key = match HelpKey::parse(&raw_key) {
        Ok(key) => key,
        Err(error) => return invalid_key(error, &raw_key),
    };
    let Ok(mut writer) = context.writer.acquire().await else {
        return internal_error();
    };
    let Ok(mut tx) = writer
        .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
        .await
    else {
        return internal_error();
    };
    let Ok(locked) = help::lock_owner(&mut tx, identity.user_id).await else {
        return internal_error();
    };
    match context
        .reads
        .authorize_on(&mut tx, &headers, &["user"])
        .await
    {
        Ok(current)
            if locked
                && current.user_id == identity.user_id
                && matches!(current.method, AccessMethod::BrowserJwt { .. }) =>
        {
            ()
        }
        Ok(_) => return internal_error(),
        Err(denial) => return denial,
    }
    if help::dismiss(&mut tx, identity.user_id, key).await.is_err() || tx.commit().await.is_err() {
        return internal_error();
    }
    StatusCode::NO_CONTENT.into_response()
}

fn web_session_required(detail: &'static str) -> Response {
    (StatusCode::FORBIDDEN, Json(HttpError { detail })).into_response()
}

fn invalid_key(error: InvalidHelpKey, raw: &str) -> Response {
    let (kind, message) = match error {
        InvalidHelpKey::TooLong => (
            "string_too_long",
            "String should have at most 100 characters",
        ),
        InvalidHelpKey::Pattern => (
            "string_pattern_mismatch",
            "String should match pattern '^[a-z0-9][a-z0-9._-]*$'",
        ),
    };
    let message = if raw.is_empty() {
        message.to_owned()
    } else {
        message.replace(raw, "<redacted>")
    };
    validation_error(vec![issue(json!(["path", "help_key"]), kind, message)])
}
