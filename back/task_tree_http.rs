//! Standalone browser pause and resume over the Task-owned tree transaction.

use std::time::Duration;

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::post,
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{Error, PgPool};
use galaris_http::{ApplicationReads, AuthorizedRead, reject_method, secure_routes};
use galaris_task::{
    recent_read::uuid,
    tree_control::{self, Control, Rejection},
};
use galaris_user::access::AccessIdentity;
use serde_json::json;

const EDIT: &[&str] = &["TASK_EDIT"];

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
}

pub fn router(api: ApplicationReads, writer: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/tasks/{task_id}/pause",
                post(pause).fallback(reject_method),
            )
            .route(
                "/api/tasks/{task_id}/resume",
                post(resume).fallback(reject_method),
            )
            .with_state(Context { api, writer }),
    )
}

async fn pause(
    State(context): State<Context>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    request(context, headers, id, Control::Pause).await
}

async fn resume(
    State(context): State<Context>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    request(context, headers, id, Control::Resume).await
}

async fn request(context: Context, headers: HeaderMap, id: String, command: Control) -> Response {
    let preliminary = match context.api.authorize(&headers, EDIT).await {
        Ok(identity) => identity,
        Err(denial) => return denial,
    };
    let Some(id) = uuid(&id) else {
        return (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": [{
            "loc": ["path", "task_id"], "type": "uuid_parsing", "msg": "Input should be a valid UUID",
        }]}))).into_response();
    };
    // A competing path can hold a child while checking its parent. Match the
    // CLI's bounded retry, dropping the entire transaction and all its locks
    // before waiting. Every attempt rechecks the credential and its live grant.
    for attempt in 1..=10 {
        match mutate(&context, &headers, &id, command, &preliminary).await {
            Ok(response) => return response,
            Err(error) if attempt < 10 && contended(&error) => {
                tokio::time::sleep(Duration::from_millis(20 * attempt)).await;
            }
            Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    }
    unreachable!("final tree control attempt returns its outcome")
}

async fn mutate(
    context: &Context,
    headers: &HeaderMap,
    id: &str,
    command: Control,
    preliminary: &AccessIdentity,
) -> Result<Response, Error> {
    let mut tx = context.writer.begin().await?;
    let (user, role) = (preliminary.user_id, preliminary.role_id);
    let locked = lock_effective_privilege(&mut tx, user, role, EDIT[0]).await?;
    let identity = match context.api.authorize_on(&mut tx, headers, EDIT).await {
        Ok(identity) => identity,
        Err(denial) => return Ok(denial),
    };
    if !locked || &identity != preliminary {
        return Ok(detail(StatusCode::FORBIDDEN, "TASK_EDIT is required"));
    }
    let global = lock_effective_privilege(&mut tx, user, role, "AGENT_MANAGE_ALL").await?;
    let (status, key) = match tree_control::control(&mut tx, &identity, global, id, command).await {
        Ok(root) => {
            tx.commit().await?;
            let response = Json(root.task);
            return Ok(if root.pending_stop {
                ([("x-task-pause-state", "pending")], response).into_response()
            } else {
                response.into_response()
            });
        }
        Err(Rejection::NotFound) => (StatusCode::NOT_FOUND, "task_api.errors.not_found"),
        Err(Rejection::Busy) => (StatusCode::CONFLICT, "task_api.errors.action_running"),
        Err(Rejection::WorkerUnsupported) => {
            return Ok(detail(
                StatusCode::NOT_IMPLEMENTED,
                "Native task control cannot safely interrupt an execution in this subtree.",
            ));
        }
        Err(Rejection::Database(error)) => return Err(error),
    };
    let caller = AuthorizedRead {
        identity,
        codes: Vec::new(),
    };
    let message = caller.message(&mut tx, key).await?;
    Ok(detail(status, message))
}

fn detail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"detail": message}))).into_response()
}

fn contended(error: &Error) -> bool {
    error
        .as_database_error()
        .and_then(|error| error.code())
        .is_some_and(|code| matches!(code.as_ref(), "55P03" | "40P01"))
}
