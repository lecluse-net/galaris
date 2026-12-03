//! Standalone Web Push configuration and browser subscription ownership.

use std::sync::Arc;

use axum::{
    Router,
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware,
    response::{IntoResponse, Json, Response},
    routing::{get, post},
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_chat::{
    standalone_push::{self as push, Create, Delete},
    standalone_room_read::READ_PRIVILEGES,
};
use galaris_database::{PgPool, Postgres, Transaction};
use galaris_http::{ApplicationReads, deployment_encryption, reject_method, secure_routes};
use galaris_params::{ParamReadError, ParameterEncryption};
use galaris_user::access::lock_bound_credential;
use serde::de::DeserializeOwned;
use serde_json::json;

// Permit even the maximum-length browser fields serialized as Unicode escapes.
const BODY_LIMIT: usize = 64 * 1024;
const NOT_CONFIGURED: &str = "Web Push is not configured on this Galaris instance.";

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
    encryption: Option<Arc<ParameterEncryption>>,
}

pub fn router(reader: PgPool, writer: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/chat/push/configuration",
                get(configuration)
                    .head(reject_method)
                    .fallback(reject_method),
            )
            .route(
                "/api/chat/push/subscriptions",
                post(subscribe).delete(unsubscribe).fallback(reject_method),
            )
            .with_state(Context {
                api: ApplicationReads::new(reader),
                writer,
                encryption: deployment_encryption(),
            })
            .layer(middleware::map_response(no_store)),
    )
}

async fn no_store(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

async fn configuration(State(ctx): State<Context>, headers: HeaderMap) -> Response {
    ctx.api
        .authorized_response(&headers, READ_PRIVILEGES, move |db, _| {
            Box::pin(async move {
                let Some(encryption) = ctx.encryption else {
                    return Ok(unavailable());
                };
                match encryption.web_push_public_key(db).await {
                Ok(public_key) => Ok(Json(json!({
                    "available": public_key.is_some(), "public_key": public_key.unwrap_or_default(),
                })).into_response()),
                Err(ParamReadError::Database(error)) => Err(error),
                Err(_) => Ok(unavailable()),
            }
            })
        })
        .await
}

async fn subscribe(State(ctx): State<Context>, request: Request) -> Response {
    let (mut tx, user, input): (_, _, Create) = match authorized(&ctx, request).await {
        Ok(parts) => parts,
        Err(reply) => return reply,
    };
    let Some(encryption) = ctx.encryption.as_ref() else {
        return unavailable();
    };
    match encryption.web_push_public_key(&mut tx).await {
        Ok(Some(_)) => {}
        Err(ParamReadError::Database(_)) => return internal(),
        _ => return unavailable(),
    }
    let subscription = match input.validated() {
        Ok(valid) => valid,
        Err(reason) => return detail(StatusCode::UNPROCESSABLE_ENTITY, reason),
    };
    let Ok(receipt) = push::subscribe(&mut tx, user, subscription, |value| {
        encryption.fernet().encrypt(value.as_bytes())
    })
    .await
    else {
        return internal();
    };
    if tx.commit().await.is_err() {
        return internal();
    }
    (StatusCode::CREATED, Json(receipt)).into_response()
}

async fn unsubscribe(State(ctx): State<Context>, request: Request) -> Response {
    let (mut tx, user, input): (_, _, Delete) = match authorized(&ctx, request).await {
        Ok(parts) => parts,
        Err(reply) => return reply,
    };
    let endpoint = match input.validated() {
        Ok(valid) => valid,
        Err(reason) => return detail(StatusCode::UNPROCESSABLE_ENTITY, reason),
    };
    if push::unsubscribe(&mut tx, user, endpoint).await.is_err() || tx.commit().await.is_err() {
        return internal();
    }
    Json(json!({"ok": true})).into_response()
}

async fn authorized<D: DeserializeOwned>(
    ctx: &Context,
    request: Request,
) -> Result<(Transaction<'_, Postgres>, i32, D), Response> {
    let identity = ctx
        .api
        .authorize(request.headers(), READ_PRIVILEGES)
        .await?;
    let (parts, body) = request.into_parts();
    let body = to_bytes(body, BODY_LIMIT)
        .await
        .map_err(|_| detail(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large"))?;
    let json_media = parts.headers.get(header::CONTENT_TYPE).is_none_or(|value| {
        value.to_str().ok().is_some_and(|value| {
            let media = value
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            media == "application/json"
                || media.starts_with("application/") && media.ends_with("+json")
        })
    });
    // Neither malformed request bodies nor SQL errors may echo a credential.
    let invalid = || {
        detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Web Push subscription.",
        )
    };
    if !json_media {
        return Err(invalid());
    }
    let input = serde_json::from_slice(&body).map_err(|_| invalid())?;
    let user = identity.user_id;
    let role = identity.role_id;
    let credential = identity.bound_credential();
    let mut tx = ctx.writer.begin().await.map_err(|_| internal())?;
    let granted = lock_bound_credential(&mut tx, user, credential)
        .await
        .map_err(|_| internal())?
        && lock_effective_privilege(&mut tx, user, role, READ_PRIVILEGES[0])
            .await
            .map_err(|_| internal())?;
    let live = ctx
        .api
        .authorize_context_on(&mut tx, &parts.headers, READ_PRIVILEGES)
        .await?;
    if !granted
        || user != live.identity.user_id
        || role != live.identity.role_id
        || credential != live.identity.bound_credential()
    {
        let denied = live
            .message(&mut tx, "authorize_api.errors.assertion_denied")
            .await
            .map_err(|_| internal())?;
        return Err(detail(StatusCode::FORBIDDEN, denied));
    }
    Ok((tx, user, input))
}

fn unavailable() -> Response {
    detail(StatusCode::SERVICE_UNAVAILABLE, NOT_CONFIGURED)
}

fn internal() -> Response {
    detail(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
}

fn detail(status: StatusCode, message: &'static str) -> Response {
    (status, Json(json!({"detail": message}))).into_response()
}
