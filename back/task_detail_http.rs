//! Standalone reads of a Task's flat, authenticated browser snapshot.

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_database::PgPool;
use galaris_http::{ApplicationReads, reject_method, secure_routes};
use galaris_task::recent_read::{self, READ_PRIVILEGES};
use serde_json::json;

pub fn router(reader: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/tasks/{task_id}",
                get(read).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/tasks/{task_id}/full",
                get(read).head(reject_method).fallback(reject_method),
            )
            .with_state(ApplicationReads::new(reader)),
    )
}

async fn read(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    // Keep distinct legacy operations outside the dynamic ID route while
    // their standalone ports are not mounted.
    if matches!(raw.as_str(), "active" | "activity" | "cleanup") {
        return (StatusCode::NOT_FOUND, Json(json!({"detail": "Not Found"}))).into_response();
    }
    api.authorized_response(&headers, READ_PRIVILEGES, move |connection, caller| Box::pin(async move {
        let Some(id) = recent_read::uuid(&raw) else {
            return Ok((StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": [{
                "loc": ["path", "task_id"], "type": "uuid_parsing", "msg": "Input should be a valid UUID",
            }]}))).into_response());
        };
        if let Some(task) = recent_read::detail(connection, caller.identity.user_id, &caller.codes, &id).await? {
            return Ok(Json(task).into_response());
        }
        let message = caller.message(connection, "task_api.errors.not_found").await?;
        Ok((StatusCode::NOT_FOUND, Json(json!({"detail": message}))).into_response())
    })).await
}
