//! Standalone binding of the TaskDetail and TaskRowMenu RUN command.

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::post,
};
use galaris_authorize::role_privileges::{effective_codes, lock_effective_privilege};
use galaris_database::{Error, PgPool};
use galaris_http::{ApplicationReads, AuthorizedRead, reject_method, secure_routes};
use galaris_task::{
    manual_run::{self, Admission},
    recent_read::uuid,
};
use galaris_user::access::AccessIdentity;
use serde_json::json;

const EDIT: &[&str] = &["TASK_EDIT"];

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
    scheduler: bool,
}

pub fn router(api: ApplicationReads, writer: PgPool, scheduler: bool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/tasks/{task_id}/run",
                post(run).fallback(reject_method),
            )
            .with_state(Context {
                api,
                writer,
                scheduler,
            }),
    )
}

async fn run(
    State(context): State<Context>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    let preliminary = match context.api.authorize(&headers, EDIT).await {
        Ok(identity) => identity,
        Err(denial) => return denial,
    };
    let Some(id) = uuid(&raw) else {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"detail":[{
                "loc":["path","task_id"],"type":"uuid_parsing","msg":"Input should be a valid UUID",
            }]})),
        )
            .into_response();
    };
    match apply(&context, &headers, &id, &preliminary).await {
        Ok(response) => response,
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn apply(
    context: &Context,
    headers: &HeaderMap,
    id: &str,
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
    let caller = AuthorizedRead {
        identity,
        codes: Vec::new(),
    };
    let (status, key) =
        match manual_run::prepare(&mut tx, user, global, id, context.scheduler).await? {
            Admission::Ready { requester, task } => {
                // Same effective requester privilege the worker will require. The
                // worker still enforces the real authority at acquisition time.
                if effective_codes(&mut tx, requester, None)
                    .await?
                    .iter()
                    .any(|code| code == EDIT[0])
                {
                    manual_run::wake(&mut tx, id).await?;
                    tx.commit().await?;
                    return Ok(Json(task).into_response());
                }
                (
                    StatusCode::NOT_IMPLEMENTED,
                    "task_api.errors.native_run_unsupported",
                )
            }
            Admission::NotFound => (StatusCode::NOT_FOUND, "task_api.errors.not_found"),
            Admission::Terminal(phase) => {
                let message = caller
                    .message(&mut tx, "task_api.errors.cannot_restart")
                    .await?
                    .replace("${status}", &phase);
                return Ok(detail(StatusCode::BAD_REQUEST, &message));
            }
            Admission::UserHeld => (StatusCode::BAD_REQUEST, "task_api.errors.paused"),
            Admission::SchedulerDisabled => (
                StatusCode::SERVICE_UNAVAILABLE,
                "task_api.errors.native_run_disabled",
            ),
            Admission::Unsupported => (
                StatusCode::NOT_IMPLEMENTED,
                "task_api.errors.native_run_unsupported",
            ),
            Admission::AgentBusy => (StatusCode::CONFLICT, "task_api.errors.action_running"),
        };
    Ok(detail(status, caller.message(&mut tx, key).await?))
}

fn detail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"detail":message}))).into_response()
}
