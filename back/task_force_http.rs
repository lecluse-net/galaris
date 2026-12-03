//! Standalone form and row-menu emergency stop. Followups cannot roll it back.

use std::{future::Future, time::Duration};

use axum::{
    Router,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::post,
};
use galaris_authorize::role_privileges::{effective_codes, lock_effective_privilege};
use galaris_database::{Error, PgPool, query};
use galaris_http::{ApplicationReads, AuthorizedRead, reject_method, secure_routes};
use galaris_task::{
    force_termination::{self, StopState},
    recent_read::uuid,
};
use serde_json::{Value, json};

const EDIT: &[&str] = &["TASK_EDIT"];
const FOLLOWUP_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
}

pub fn router(api: ApplicationReads, writer: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/tasks/{task_id}/force-terminate",
                post(force).fallback(reject_method),
            )
            .with_state(Context { api, writer }),
    )
}

async fn force(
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
    // Keep TaskCommand's wire validation but never veto an emergency stop
    // because the browser read an older revision.
    if let Err(denial) = crate::task_cancel_http::expected_revision(&parts.headers, body).await {
        return denial;
    }
    let mut tx = match context.writer.begin().await {
        Ok(connection) => connection,
        Err(error) => return database_error(error, "The task is being modified concurrently."),
    };
    let (user, role) = (preliminary.user_id, preliminary.role_id);
    let locked = match lock_effective_privilege(&mut tx, user, role, EDIT[0]).await {
        Ok(locked) => locked,
        Err(error) => return database_error(error, "The task is being modified concurrently."),
    };
    let identity = match context
        .api
        .authorize_on(&mut tx, &parts.headers, EDIT)
        .await
    {
        Ok(identity) => identity,
        Err(denial) => return denial,
    };
    if !locked || identity != preliminary {
        return detail(StatusCode::FORBIDDEN, "TASK_EDIT is required");
    }
    let global = match lock_effective_privilege(&mut tx, user, role, "AGENT_MANAGE_ALL").await {
        Ok(global) => global,
        Err(error) => return database_error(error, "The task is being modified concurrently."),
    };
    let caller = AuthorizedRead {
        identity,
        codes: Vec::new(),
    };
    let busy = match caller
        .message(&mut tx, "task_api.errors.modified_concurrently")
        .await
    {
        Ok(message) => message.replace("${task_id}", &id),
        Err(error) => return database_error(error, "The task is being modified concurrently."),
    };
    let reason = match caller
        .message(&mut tx, "task_api.errors.force_terminated_by_user")
        .await
    {
        Ok(reason) => reason,
        Err(error) => return database_error(error, &busy),
    };
    let committed = match force_termination::revoke(&mut tx, user, global, &id, reason).await {
        Ok(Some(committed)) => committed,
        Ok(None) => {
            return match caller.message(&mut tx, "task_api.errors.not_found").await {
                Ok(message) => detail(StatusCode::NOT_FOUND, message),
                Err(error) => database_error(error, &busy),
            };
        }
        Err(error) => return database_error(error, &busy),
    };
    if let Err(error) = tx.commit().await {
        return database_error(error, &busy);
    }

    let goals = followup(
        "Goal cycle",
        &id,
        apply_goal(&context.writer, &id, user, &committed.finished_at),
    )
    .await
    .unwrap_or_default();
    if !goals.is_empty() {
        followup(
            "Goal notification",
            &id,
            publish_goals(&context.writer, &goals),
        )
        .await;
    }
    followup("Task notification", &id, async {
        let mut tx = context.writer.begin().await?;
        force_termination::publish(&mut tx, &id).await?;
        tx.commit().await
    })
    .await;
    followup("terminal lifecycle", &id, async {
        let mut tx = context.writer.begin().await?;
        force_termination::terminal_followup(&mut tx, &committed, user).await?;
        tx.commit().await
    })
    .await;

    let refreshed = tokio::time::timeout(FOLLOWUP_TIMEOUT, refresh(&context, &parts.headers, &id))
        .await
        .ok()
        .flatten();
    let body = Json(refreshed.unwrap_or(committed.task));
    match committed.stop {
        StopState::Pending => ([("x-task-force-state", "pending")], body).into_response(),
        StopState::Unconfirmed => ([("x-task-force-state", "unconfirmed")], body).into_response(),
        StopState::None => body.into_response(),
    }
}

async fn apply_goal(
    pool: &PgPool,
    id: &str,
    user: i32,
    finished: &str,
) -> Result<Vec<String>, Error> {
    let mut tx = pool.begin().await?;
    if !force_termination::lock_followup(&mut tx, id).await? {
        return Ok(Vec::new());
    }
    let mut goals = Vec::new();
    for closed in
        galaris_goal::forced_task::close_after_forced_task(&mut tx, id, user, finished).await?
    {
        galaris_memory::goal_change_jobs::stage_forced_cycle(&mut tx, &closed.goal, &closed.cycle)
            .await?;
        goals.push(closed.goal);
    }
    if !goals.is_empty() {
        force_termination::release_goal_retention(&mut tx, id, user).await?;
    }
    tx.commit().await?;
    Ok(goals)
}

async fn publish_goals(pool: &PgPool, goals: &[String]) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    for goal in goals {
        query("SELECT pg_catalog.pg_notify('galaris_goal_forced_task', $1)")
            .bind(goal)
            .execute(&mut *tx)
            .await?;
    }
    force_termination::wake(&mut tx).await?;
    tx.commit().await
}

async fn refresh(context: &Context, headers: &HeaderMap, id: &str) -> Option<Value> {
    let mut conn = context.writer.acquire().await.ok()?;
    let caller = context
        .api
        .authorize_on(&mut conn, headers, EDIT)
        .await
        .ok()?;
    let codes = effective_codes(&mut conn, caller.user_id, caller.role_id)
        .await
        .ok()?;
    let global = codes.iter().any(|code| code == "AGENT_MANAGE_ALL");
    force_termination::snapshot(&mut conn, caller.user_id, global, id)
        .await
        .ok()
        .flatten()
}

async fn followup<T>(
    label: &str,
    task: &str,
    call: impl Future<Output = Result<T, Error>>,
) -> Option<T> {
    match tokio::time::timeout(FOLLOWUP_TIMEOUT, call).await {
        Ok(Ok(value)) => Some(value),
        Ok(Err(error)) => {
            let code = error.as_database_error().and_then(|error| error.code());
            eprintln!(
                "{label} failed after Task emergency stop {task} ({})",
                code.as_deref().unwrap_or("runtime")
            );
            None
        }
        Err(_) => {
            eprintln!("{label} timed out after Task emergency stop {task}");
            None
        }
    }
}

fn detail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"detail":message}))).into_response()
}

fn database_error(error: Error, busy: &str) -> Response {
    if error
        .as_database_error()
        .and_then(|error| error.code())
        .as_deref()
        .is_some_and(|code| matches!(code, "55P03" | "40P01" | "40001"))
    {
        detail(StatusCode::CONFLICT, busy)
    } else {
        StatusCode::INTERNAL_SERVER_ERROR.into_response()
    }
}
