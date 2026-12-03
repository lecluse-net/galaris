//! Anthropic Messages HTTP dialect on the shared, client-owned provider stream.

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::{get, post},
};
use galaris_llm::{
    standalone_gateway_responses::count_messages,
    standalone_profile_gateway::{TextSelectorState, anthropic_catalog, read_text_selector},
};
use serde_json::{Value, json};

use super::{ACCESS, Context, Route, denial, detail, execute, reject_method};

const MAX_PREFLIGHT_BODY: usize = 8 * 1024 * 1024;

pub(super) fn routes() -> Router<Context> {
    Router::new()
        .route(
            "/api/llm/anthropic/v1/messages",
            post(concrete).fallback(method),
        )
        .route(
            "/api/profile/anthropic/v1/messages",
            post(profile).fallback(method),
        )
        .route(
            "/api/profile/anthropic/v1/models",
            get(profile_models).head(method).fallback(method),
        )
        .route(
            "/api/profile/anthropic/v1/messages/count_tokens",
            post(profile_count).fallback(method),
        )
        .route(
            "/api/llm/anthropic/v1/messages/count_tokens",
            post(concrete_count).fallback(method),
        )
}

async fn concrete(State(context): State<Context>, request: Request) -> Response {
    wire_error(execute(context, request, Route::AnthropicConcrete).await).await
}

async fn profile(State(context): State<Context>, request: Request) -> Response {
    wire_error(execute(context, request, Route::AnthropicProfile).await).await
}

async fn profile_models(State(context): State<Context>, headers: HeaderMap) -> Response {
    let response = context
        .auth
        .authorized(&headers, ACCESS, |db| Box::pin(anthropic_catalog(db)))
        .await;
    wire_error(denial(response)).await
}

async fn profile_count(State(context): State<Context>, request: Request) -> Response {
    wire_error(count(context, request, true).await).await
}

async fn concrete_count(State(context): State<Context>, request: Request) -> Response {
    wire_error(count(context, request, false).await).await
}

async fn count(context: Context, request: Request, profile: bool) -> Response {
    let (parts, body) = request.into_parts();
    if let Err(error) = context.auth.authorize(&parts.headers, ACCESS).await {
        return denial(error);
    }
    let Ok(bytes) = to_bytes(body, MAX_PREFLIGHT_BODY).await else {
        return detail(
            StatusCode::PAYLOAD_TOO_LARGE,
            "The Anthropic token-count input is too large.",
        );
    };
    let Ok(payload) = serde_json::from_slice::<Value>(&bytes) else {
        return detail(StatusCode::BAD_REQUEST, "Invalid Anthropic Messages JSON.");
    };
    let estimate = match count_messages(&payload) {
        Ok(estimate) => estimate,
        Err(message) => return detail(StatusCode::BAD_REQUEST, message),
    };
    // Re-check the exact credential and role on the same read-only snapshot as
    // the selector. No writer pool, provider client or permit is opened here.
    let response = context
        .auth
        .authorized_response(&parts.headers, ACCESS, move |db, caller| {
            Box::pin(async move {
                if profile {
                    let failure = match read_text_selector(db, &estimate.model).await? {
                        TextSelectorState::Invalid => Some((
                            StatusCode::BAD_REQUEST,
                            "llm_api.errors.profile_selector_invalid",
                        )),
                        TextSelectorState::Missing => Some((
                            StatusCode::NOT_FOUND,
                            "llm_api.errors.profile_selector_unavailable",
                        )),
                        TextSelectorState::Available => None,
                    };
                    if let Some((status, key)) = failure {
                        let message = caller
                            .message(db, key)
                            .await?
                            .replace("${model}", &estimate.model);
                        return Ok(detail(status, &message));
                    }
                }
                Ok(Json(json!({"input_tokens":estimate.input_tokens})).into_response())
            })
        })
        .await;
    denial(response)
}

async fn method() -> Response {
    wire_error(reject_method().await).await
}

fn error_type(status: u16) -> &'static str {
    match status {
        400 => "invalid_request_error",
        401 => "authentication_error",
        403 => "permission_error",
        404 => "not_found_error",
        429 => "rate_limit_error",
        504 => "timeout_error",
        529 => "overloaded_error",
        _ => "api_error",
    }
}

async fn wire_error(response: Response) -> Response {
    if response.status().as_u16() < 400 {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let payload: Value = to_bytes(body, 64 * 1024)
        .await
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    if parts.status == StatusCode::UNPROCESSABLE_ENTITY {
        // The historical Messages endpoint returns 400 for invalid client
        // payloads, including a selector for the wrong modality.
        parts.status = StatusCode::BAD_REQUEST;
    }
    let body = if payload["type"] == "error"
        && payload["error"]["message"].is_string()
        && payload["error"]["type"].is_string()
    {
        payload
    } else {
        let detail = match &payload["detail"] {
            Value::String(detail) => detail.clone(),
            Value::Null => parts
                .status
                .canonical_reason()
                .unwrap_or("The Messages request failed.")
                .to_owned(),
            detail => detail.to_string(),
        };
        json!({"type":"error", "error":{"type":error_type(parts.status.as_u16()),"message":detail}})
    };
    parts.headers.remove(header::CONTENT_LENGTH);
    parts.headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    Response::from_parts(parts, Body::from(body.to_string()))
}

pub(super) const STREAM_ERROR: &[u8] = b"event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"api_error\",\"message\":\"The Anthropic Messages stream did not complete.\"}}\n\n";
