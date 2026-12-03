//! Standalone GET of the Conversation supervision panel.

use std::sync::Arc;

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_conversation::round_detail_read::{self, READ_PRIVILEGES};
use galaris_database::PgPool;
use galaris_http::{ApplicationReads, deployment_encryption, reject_method, secure_routes};
use galaris_params::ParameterEncryption;
use galaris_task::{recent_read::uuid, round_timing_read};
use serde_json::json;

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    encryption: Option<Arc<ParameterEncryption>>,
}

pub fn router(reader: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/conversations/rounds/{round_id}",
                get(read).head(reject_method).fallback(reject_method),
            )
            .with_state(Context {
                api: ApplicationReads::new(reader),
                encryption: deployment_encryption(),
            }),
    )
}

async fn read(
    State(context): State<Context>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    context.api.authorized_response(&headers, READ_PRIVILEGES, move |db, caller| Box::pin(async move {
        let Some(id) = uuid(&raw) else {
            return Ok((StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail":[{
                "loc":["path","round_id"], "type":"uuid_parsing", "msg":"Input should be a valid UUID",
            }]}))).into_response());
        };
        let manager = caller.codes.iter().any(|code| code == "AGENT_MANAGE_ALL");
        let Some(mut detail) = round_detail_read::read(
            db, &id, caller.identity.user_id, manager, context.encryption.as_deref(),
        ).await? else {
            let message = caller.message(db, "conversation.round_not_found").await?;
            return Ok((StatusCode::NOT_FOUND,Json(json!({"detail":message}))).into_response());
        };
        let timing = round_timing_read::read(db, &id, detail.agent_id).await?;
        detail.body["task_startup_timings"] = json!(timing.tasks);
        detail.body["execution_timing"] = timing.execution;
        Ok(Json(detail.body).into_response())
    })).await
}
