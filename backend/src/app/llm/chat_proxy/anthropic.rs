//! Public Anthropic wire adapter. The embedded Claude gateway selects its own
//! signed credentials first, and never falls back to this user-owned path.
use super::*;
use crate::app::llm::profile_admin;
use axum::{Json, response::IntoResponse};

mod input;

pub(crate) struct Protocol {
    pub model: String,
    pub estimated_tokens: u64,
}

pub(crate) fn token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("x-api-key")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            headers
                .get(header::AUTHORIZATION)?
                .to_str()
                .ok()?
                .strip_prefix("Bearer ")
                .map(str::trim)
        })
}

pub(crate) fn error(status: StatusCode) -> Response {
    protocol_error(status, None)
}

fn protocol_error(status: StatusCode, message: Option<&str>) -> Response {
    let status = if status == StatusCode::UNPROCESSABLE_ENTITY {
        StatusCode::BAD_REQUEST
    } else {
        status
    };
    let kind = match status {
        StatusCode::UNAUTHORIZED => "authentication_error",
        StatusCode::FORBIDDEN => "permission_error",
        StatusCode::NOT_FOUND => "not_found_error",
        StatusCode::TOO_MANY_REQUESTS => "rate_limit_error",
        StatusCode::PAYLOAD_TOO_LARGE => "request_too_large",
        StatusCode::SERVICE_UNAVAILABLE => "overloaded_error",
        status if status.is_client_error() => "invalid_request_error",
        _ => "api_error",
    };
    let message = message
        .or_else(|| status.canonical_reason())
        .unwrap_or("Request failed");
    let mut response = (
        status,
        Json(json!({"type":"error","error":{"type":kind,"message":message}})),
    )
        .into_response();
    if status == StatusCode::UNAUTHORIZED {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    }
    response
}

pub(crate) async fn profile_models(State(state): State<AppState>, request: Request) -> Response {
    serve(state, request, true, true, false).await
}

pub(crate) async fn serve(
    state: AppState,
    request: Request,
    profile: bool,
    models: bool,
    count: bool,
) -> Response {
    let user_discovery = (models || count)
        && !request.headers().contains_key("x-galaris-run-context")
        && !token(request.headers())
            .is_some_and(|t| t.starts_with("mcp_") || t.starts_with("galaris-"));
    let invalid = crate::core::http::localized(
        request.headers(),
        [
            "Invalid or missing LLM token",
            "Jeton LLM absent ou invalide",
            "LLM 令牌无效或缺失",
        ],
    );
    let denied = crate::core::http::localized(
        request.headers(),
        [
            "Missing privilege: ['LLM_API_ACCESS']",
            "Privilège manquant : ['LLM_API_ACCESS']",
            "缺少权限：['LLM_API_ACCESS']",
        ],
    );
    let response = match handle(state, request, profile, models, count).await {
        Ok(response) => response,
        Err(error) => error.into_response(),
    };
    if response.status().is_success() {
        return response;
    }
    let message = match response.status() {
        StatusCode::UNAUTHORIZED if user_discovery => Some(invalid),
        StatusCode::FORBIDDEN if user_discovery => Some(denied),
        _ => None,
    };
    let mut failure = protocol_error(response.status(), message);
    for name in ["x-galaris-inference-id", "x-galaris-llm-call-id"] {
        if let Some(value) = response.headers().get(name) {
            failure.headers_mut().insert(name, value.clone());
        }
    }
    failure
}

async fn handle(
    state: AppState,
    request: Request,
    profile: bool,
    models: bool,
    count: bool,
) -> Result<Response, ApiError> {
    let (parts, body) = request.into_parts();
    let mut headers = parts.headers;
    let token = token(&headers)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| ApiError::unauthenticated(&headers))?;
    if token.starts_with("galaris-") {
        return Err(runtime_required(&headers));
    }
    if models {
        let mut tx = profile_admin::catalogue::scope(&state, &headers, Some(token)).await?;
        if profile {
            let selectors = profile_admin::anthropic_selectors(&mut tx).await?;
            tx.commit().await?;
            return Ok(selectors.into_response());
        }
        let rows = profile_admin::catalogue::models(&mut tx).await?;
        tx.commit().await?;
        let data=rows.into_iter().map(|(id,label,context,provider)|json!({
            "type":"model","id":id,"display_name":label.as_deref().filter(|s|!s.is_empty()).unwrap_or(&id),
            "object":"model","created":0,"owned_by":provider,"context_length":context,
        })).collect::<Vec<_>>();
        return Ok(Json(
            json!({"data":data,"has_more":false,"first_id":data.first().map(|item|&item["id"])}),
        )
        .into_response());
    }
    let principal = if !profile && runtime::claimed(&headers) {
        Principal::Managed(runtime::authenticate_messages(&state, &headers).await?)
    } else {
        if token.starts_with("mcp_") {
            return Err(runtime_required(&headers));
        }
        let actor = Actor::authenticate(&state, &headers, token).await?;
        require_llm_api(&state, &actor, &headers).await?;
        Principal::User(actor)
    };
    let bytes = to_bytes(body, MAX_BODY_BYTES).await.map_err(|_| {
        ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Messages request is too large",
        )
    })?;
    let mut fields: Map<String, Value> =
        serde_json::from_slice(&bytes).map_err(|_| invalid("Expected a JSON Messages request"))?;
    if let Principal::Managed(gateway) = &principal {
        runtime::check_identity(gateway, &mut headers, &mut fields)?;
    }
    if has_runtime_claim(&headers, &fields) {
        return Err(runtime_required(&headers));
    }
    let (mut raw, api) = input::translate(fields)?;
    if count {
        image::take(&mut raw).map_err(admission_error)?;
        if profile {
            ProfileChatSelector::parse(&api.model)
                .ok_or_else(|| invalid("Invalid profile"))?
                .resolve(&state.pool)
                .await?
                .ok_or_else(|| admission_error(InferenceError::ModelNotFound))?;
        }
        return Ok(Json(json!({"input_tokens":api.estimated_tokens})).into_response());
    }
    let surface = if profile {
        ChatSurface::Profile
    } else {
        ChatSurface::Concrete
    };
    submit(state, principal, surface, &headers, raw, Some(api)).await
}
