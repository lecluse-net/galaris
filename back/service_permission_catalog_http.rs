//! Standalone read of the Service side of the agent Permissions screen.

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_agent::authorization::managed_for_read;
use galaris_http::{ApplicationReads, query_fields, reject_method, secure_routes};
use galaris_services::permission_catalog::{READ_PRIVILEGES, read};
use serde_json::json;

pub fn router(api: ApplicationReads) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/services/agents/{agent_id}/permissions",
                get(permissions).head(reject_method).fallback(reject_method),
            )
            .with_state(api),
    )
}

fn missing() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({"detail":"Agent not found"})),
    )
        .into_response()
}

fn invalid(location: &str, field: &str) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail":[{
            "type":"int_parsing","loc":[location,field],
            "msg":"Input should be a valid integer, unable to parse string as an integer",
        }]})),
    )
        .into_response()
}

async fn permissions(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    Path(id): Path<String>,
    uri: Uri,
) -> Response {
    api.authorized_response(&headers, READ_PRIVILEGES, move |db, caller| {
        Box::pin(async move {
            let Ok(raw) = id.trim().parse::<i64>() else {
                return Ok(invalid("path", "agent_id"));
            };
            let Ok(agent) = i32::try_from(raw) else {
                return Ok(missing());
            };
            let query = query_fields(uri.query());
            let connection = if let Some(raw) = query.get("connection_id") {
                let Ok(key) = raw.trim().parse::<i64>() else {
                    return Ok(invalid("query", "connection_id"));
                };
                Some(key)
            } else {
                None
            };
            if !managed_for_read(db, agent, caller.identity.user_id, &caller.codes).await? {
                return Ok(missing());
            }
            Ok(Json(read(db, agent, connection).await?).into_response())
        })
    })
    .await
}
