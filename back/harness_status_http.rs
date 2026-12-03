//! Mount the Harness status without retaining PostgreSQL across manager IO.

use std::sync::Arc;

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_authorize::role_privileges::effective_codes;
use galaris_database::{Error, PgPool, query};
use galaris_harnesses::status::{self, ManagedStatus, ManagerClient, READ_PRIVILEGES, ReachabilityError, RuntimeStatus};
use galaris_http::{ApplicationReads, AuthorizedRead, reject_method, secure_routes};
use galaris_params::ParameterEncryption;
use serde_json::json;

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    encryption: Option<Arc<ParameterEncryption>>,
    manager: Option<ManagerClient>,
}

pub fn router(reader: PgPool) -> Router {
    let routes = Router::new().route(
        "/api/harnesses/agents/{id}/status",
        get(read_status).head(reject_method).fallback(reject_method),
    ).with_state(Context {
        api: ApplicationReads::new(reader),
        encryption: std::env::var("ENCRYPTION_MASTER_KEY").ok()
            .and_then(|key| ParameterEncryption::new(&key).ok()).map(Arc::new),
        manager: status::manager_client(),
    });
    secure_routes(routes)
}

async fn read_status(State(context): State<Context>, headers: HeaderMap, Path(raw): Path<String>) -> Response {
    match prepare_status(&context, &headers, &raw).await {
        Ok(Captured::Response(response)) => response,
        Ok(Captured::Managed(ready)) => match ready.observe(context.manager.as_ref()).await {
            Ok(status) => Json(status).into_response(),
            Err(ReachabilityError::Timeout) => detail(StatusCode::SERVICE_UNAVAILABLE, "The Harness manager timed out"),
            Err(_) => manager_unavailable(),
        },
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

enum Captured { Response(Response), Managed(ManagedStatus) }

async fn prepare_status(context: &Context, headers: &HeaderMap, raw: &str) -> Result<Captured, Error> {
    let mut snapshot = context.api.pool().begin().await?;
    query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY").execute(&mut *snapshot).await?;
    let identity = match context.api.authorize_on(&mut snapshot, headers, READ_PRIVILEGES).await {
        Ok(identity) => identity,
        Err(response) => {
            snapshot.rollback().await?;
            return Ok(Captured::Response(response));
        }
    };
    let codes = effective_codes(&mut snapshot, identity.user_id, identity.role_id).await?;
    let caller = AuthorizedRead { identity, codes };
    // The deployed assertion rejects malformed path IDs before decoding endpoint parameters.
    let result = if let Some(id) = asserted_id(raw) {
        status::read(&mut snapshot, caller.identity.user_id, &caller.codes, id, context.encryption.as_deref()).await?
    } else { RuntimeStatus::Denied };
    let captured = match result {
        RuntimeStatus::Managed(managed) => Captured::Managed(managed),
        RuntimeStatus::Embedded => Captured::Response(Json(json!({
            "status": "internal", "lifecycle_status": "internal", "managed": false,
            "capabilities": [], "name": null, "last_error": null,
            "skills_status": "not_applicable", "available_actions": [],
        })).into_response()),
        RuntimeStatus::Denied => Captured::Response(detail(StatusCode::FORBIDDEN,
            caller.message(&mut snapshot, "authorize_api.errors.assertion_denied").await?)),
        RuntimeStatus::AgentNotFound => Captured::Response(detail(StatusCode::NOT_FOUND, "Agent not found")),
        RuntimeStatus::ExternalUnavailable => Captured::Response(detail(StatusCode::SERVICE_UNAVAILABLE,
            "External Harness status is unavailable in the native server")),
        RuntimeStatus::ManagerUnavailable => Captured::Response(manager_unavailable()),
    };
    snapshot.commit().await?;
    Ok(captured)
}

fn detail(status: StatusCode, message: &'static str) -> Response {
    (status, Json(json!({"detail": message}))).into_response()
}

fn manager_unavailable() -> Response {
    detail(StatusCode::SERVICE_UNAVAILABLE, "The Harness manager is unavailable")
}

fn asserted_id(raw: &str) -> Option<i64> {
    let clean = raw.trim();
    if clean.as_bytes().iter().enumerate().any(|(index, byte)| {
        *byte == b'_' && (index == 0 || !clean.as_bytes()[index - 1].is_ascii_digit()
            || !clean.as_bytes().get(index + 1).is_some_and(u8::is_ascii_digit))
    }) {
        return None;
    }
    if clean.contains('_') { clean.replace('_', "").parse().ok() } else { clean.parse().ok() }
}
