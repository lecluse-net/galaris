//! Standalone binding of the existing read-only Task budget panel.

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_database::PgPool;
use galaris_http::{ApplicationReads, reject_method, secure_routes};
use galaris_task::{
    budget_read,
    recent_read::{READ_PRIVILEGES, uuid},
};
use serde_json::json;

pub fn router(reader: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/tasks/{task_id}/budget",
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
    api.authorized_response(&headers, READ_PRIVILEGES, move |connection, caller| Box::pin(async move {
        let Some(id) = uuid(&raw) else {
            return Ok((StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": [{
                "loc": ["path", "task_id"], "type": "uuid_parsing", "msg": "Input should be a valid UUID",
            }]}))).into_response());
        };
        if let Some(budget) = budget_read::read(connection, caller.identity.user_id, &caller.codes, &id).await? {
            return Ok(Json(budget).into_response());
        }
        let message = caller.message(connection, "task_api.errors.not_found").await?;
        Ok((StatusCode::NOT_FOUND, Json(json!({"detail": message}))).into_response())
    })).await
}
