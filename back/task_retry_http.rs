//! Browser-facing binding for reopening failed Task work by revision.

use std::time::Duration;

use axum::{
    Router,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::post,
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{Error, PgPool};
use galaris_http::{ApplicationReads, AuthorizedRead, reject_method, secure_routes};
use galaris_task::{
    recent_read::uuid,
    retry_http::{self, ResultState},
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
                "/api/tasks/{task_id}/retry",
                post(retry).fallback(reject_method),
            )
            .with_state(Context {
                api,
                writer,
                scheduler,
            }),
    )
}

async fn retry(
    State(context): State<Context>,
    Path(raw): Path<String>,
    request: Request,
) -> Response {
    let preliminary = match context.api.authorize(request.headers(), EDIT).await {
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
    let (parts, body) = request.into_parts();
    let revision = match crate::task_cancel_http::retry_revision(&parts.headers, body).await {
        Ok(revision) => revision,
        Err(denial) => return denial,
    };
    for attempt in 1..=10 {
        match mutate(
            &context,
            &parts.headers,
            &preliminary,
            &id,
            &revision,
            attempt == 10,
        )
        .await
        {
            Ok(response) => return response,
            Err(error) if attempt < 10 && contended(&error) => {
                tokio::time::sleep(Duration::from_millis(20 * attempt)).await;
            }
            Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    }
    unreachable!("last retry attempt returns its outcome")
}

async fn mutate(
    context: &Context,
    headers: &HeaderMap,
    preliminary: &AccessIdentity,
    id: &str,
    revision: &str,
    last: bool,
) -> Result<Response, Error> {
    let mut tx = context.writer.begin().await?;
    let (user, role) = (preliminary.user_id, preliminary.role_id);
    let locked = lock_effective_privilege(&mut tx, user, role, EDIT[0]).await?;
    let identity = match context.api.authorize_on(&mut tx, headers, EDIT).await {
        Ok(identity) => identity,
        Err(denial) => return Ok(denial),
    };
    if !locked || identity != *preliminary {
        return Ok(detail(StatusCode::FORBIDDEN, "TASK_EDIT is required"));
    }
    let global = lock_effective_privilege(&mut tx, user, role, "AGENT_MANAGE_ALL").await?;
    let caller = AuthorizedRead {
        identity,
        codes: Vec::new(),
    };
    let busy = caller
        .message(&mut tx, "task_api.errors.action_running")
        .await?;
    // Out-of-range inputs can only mismatch. Still pass authorization and
    // check the live revision under the Task's lock.
    let db_revision = revision.parse::<i32>().unwrap_or(0);
    let state =
        match retry_http::apply(&mut tx, user, global, id, db_revision, context.scheduler).await {
            Ok(state) => state,
            Err(error) if last && contended(&error) => {
                tx.rollback().await?;
                return Ok(detail(StatusCode::CONFLICT, busy));
            }
            Err(error) => return Err(error),
        };
    let message = match state {
        ResultState::Applied { requester, task } => {
            if lock_effective_privilege(&mut tx, requester, None, EDIT[0]).await? {
                tx.commit().await?;
                return Ok(Json(task).into_response());
            }
            return unsupported(&caller, &mut tx).await;
        }
        ResultState::NotFound => {
            return Ok(detail(
                StatusCode::NOT_FOUND,
                caller.message(&mut tx, "task_api.errors.not_found").await?,
            ));
        }
        ResultState::Revision(current) => caller
            .message(&mut tx, "task_api.errors.revision_conflict")
            .await?
            .replace("${expected}", revision)
            .replace("${current}", &current.to_string()),
        ResultState::Terminal(phase) => caller
            .message(&mut tx, "task_api.errors.cannot_restart")
            .await?
            .replace("${status}", &phase),
        ResultState::Busy => busy.to_owned(),
        ResultState::SchedulerDisabled => {
            return Ok(detail(
                StatusCode::SERVICE_UNAVAILABLE,
                caller
                    .message(&mut tx, "task_api.errors.native_run_disabled")
                    .await?,
            ));
        }
        ResultState::Unsupported => return unsupported(&caller, &mut tx).await,
        ResultState::DeliveryIdentity => "Invalid delivery-recovery child reference.".into(),
        ResultState::DeliveryUnavailable => {
            "The delivery-only retry is no longer applicable to this Task.".into()
        }
        ResultState::DeliveryContract => "The delivery-only retry contract is incomplete.".into(),
        ResultState::InvalidPlan => "Cannot retry from an invalid saved plan.".into(),
        ResultState::InvalidCheckpoint => {
            "Cannot retry from an invalid or unsupported execution checkpoint.".into()
        }
    };
    Ok(detail(StatusCode::CONFLICT, &message))
}

async fn unsupported(
    caller: &AuthorizedRead,
    tx: &mut galaris_database::PgConnection,
) -> Result<Response, Error> {
    Ok(detail(
        StatusCode::NOT_IMPLEMENTED,
        caller
            .message(tx, "task_api.errors.native_run_unsupported")
            .await?,
    ))
}

fn contended(error: &Error) -> bool {
    error
        .as_database_error()
        .and_then(|error| error.code())
        .is_some_and(|code| matches!(code.as_ref(), "55P03" | "40P01" | "40001"))
}

fn detail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"detail":message}))).into_response()
}
