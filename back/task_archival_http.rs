//! Browser-facing boundary for terminal Task archival and legacy restore.

use std::time::Duration;
use std::{future::Future, pin::Pin};

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::{delete, post},
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{Error, PgPool, query};
use galaris_http::{ApplicationReads, AuthorizedRead, reject_method, secure_routes};
use galaris_task::{
    archival::{self, Actor, Outcome, Rejection},
    archive_transport::{Status as StopStatus, StopReceipt},
    recent_read::uuid,
};
use serde_json::{Value, json};

const EDIT: &[&str] = &["TASK_EDIT"];

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
}

pub fn router(api: ApplicationReads, writer: PgPool) -> Router {
    secure_routes(
        Router::new()
            // Detail already supplies the shared path's method fallback.
            .route("/api/tasks/{task_id}", delete(archive))
            .route(
                "/api/tasks/{task_id}/restore",
                post(restore).fallback(reject_method),
            )
            .with_state(Context { api, writer }),
    )
}

#[derive(Clone, Copy)]
enum Operation {
    Archive,
    Restore,
}

enum Mutation {
    Completed(Option<Value>),
    Waiting(Vec<StopReceipt>),
}

async fn archive(
    State(context): State<Context>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    if matches!(raw.as_str(), "active" | "activity" | "cleanup") {
        return detail(StatusCode::NOT_FOUND, "Not Found");
    }
    mutate(context, headers, raw, Operation::Archive, true).await
}

async fn restore(
    State(context): State<Context>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    mutate(context, headers, raw, Operation::Restore, false).await
}

fn mutate(
    context: Context,
    headers: HeaderMap,
    raw: String,
    operation: Operation,
    wait: bool,
) -> Pin<Box<dyn Future<Output = Response> + Send>> {
    Box::pin(async move {
        let preliminary = match context.api.authorize(&headers, EDIT).await {
            Ok(caller) => caller,
            Err(denial) => return denial,
        };
        let Some(id) = uuid(&raw) else {
            return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"detail": [{
                "loc": ["path", "task_id"], "type": "uuid_parsing", "msg": "Input should be a valid UUID",
            }]})),
        ).into_response();
        };
        let mut tx = match context.writer.begin().await {
            Ok(tx) => tx,
            Err(error) => return database_error(error, "The task is being modified concurrently."),
        };
        let user = preliminary.user_id;
        let role = preliminary.role_id;
        let locked = match lock_effective_privilege(&mut tx, user, role, EDIT[0]).await {
            Ok(locked) => locked,
            Err(error) => return database_error(error, "The task is being modified concurrently."),
        };
        // This check occurs after locking the account and its actual edit grant.
        // A logout or assignment revocation can win while we wait for those locks.
        let identity = match context.api.authorize_on(&mut tx, &headers, EDIT).await {
            Ok(identity) => identity,
            Err(denial) => return denial,
        };
        if !locked || identity.user_id != user || identity.role_id != role {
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
        let error_template = match caller
            .message(&mut tx, "task_api.errors.modified_concurrently")
            .await
        {
            Ok(message) => message,
            Err(error) => return database_error(error, "The task is being modified concurrently."),
        };
        let busy_message = error_template.replace("${task_id}", &id);
        let actor = Actor { user, global };
        let result = match operation {
            Operation::Archive => {
                let reason = match caller
                    .message(&mut tx, "task_api.errors.force_terminated_by_user")
                    .await
                {
                    Ok(reason) => reason,
                    Err(error) => return database_error(error, &busy_message),
                };
                archival::archive(
                    &mut tx,
                    &caller.identity,
                    global,
                    &id,
                    reason,
                    |db, tasks, actor| {
                        Box::pin(async move {
                            for closed in galaris_goal::forced_task::close_for_archived_tasks(
                                db, tasks, actor,
                            )
                            .await?
                            {
                                galaris_memory::goal_change_jobs::stage_forced_cycle(
                                    db,
                                    &closed.goal,
                                    &closed.cycle,
                                )
                                .await?;
                                query(
                                    "SELECT pg_catalog.pg_notify('galaris_goal_forced_task', $1)",
                                )
                                .bind(closed.goal)
                                .execute(&mut *db)
                                .await?;
                            }
                            Ok(())
                        })
                    },
                )
                .await
                .map(|outcome| match outcome {
                    Outcome::Archived => Mutation::Completed(None),
                    Outcome::WaitingForTransport(receipts) => Mutation::Waiting(receipts),
                })
            }
            Operation::Restore => archival::restore_live(&mut tx, actor, &id)
                .await
                .map(|task| Mutation::Completed(Some(task))),
        };
        match result {
            Ok(result) => match tx.commit().await {
                Ok(()) => match result {
                    Mutation::Completed(Some(task)) => Json(task).into_response(),
                    Mutation::Completed(None) => StatusCode::NO_CONTENT.into_response(),
                    Mutation::Waiting(receipts) => {
                        // The worker must be able to lock and acknowledge after
                        // transaction commit. Retry full HTTP authorization and
                        // scope before making anything invisible to users.
                        if wait {
                            match tokio::time::timeout(
                                Duration::from_secs(2),
                                wait_transport(&context.writer, &receipts),
                            )
                            .await
                            {
                                Ok(Ok(true)) => {
                                    return mutate(context, headers, id, operation, false).await;
                                }
                                Err(_) | Ok(Ok(false)) => (),
                                Ok(Err(error)) => return database_error(error, &busy_message),
                            }
                        }
                        if let Err(denial) = context.api.authorize(&headers, EDIT).await {
                            return denial;
                        }
                        detail(StatusCode::CONFLICT, &busy_message)
                    }
                },
                Err(error) => database_error(error, &busy_message),
            },
            Err(Rejection::NotFound) => {
                match caller.message(&mut tx, "task_api.errors.not_found").await {
                    Ok(message) => detail(StatusCode::NOT_FOUND, message),
                    Err(error) => database_error(error, &busy_message),
                }
            }
            Err(Rejection::RequiresTermination) => detail(
                StatusCode::NOT_IMPLEMENTED,
                "Native archival cannot confirm the stop of an execution in this subtree.",
            ),
            Err(Rejection::Database(error)) => database_error(error, &busy_message),
        }
    })
}

async fn wait_transport(pool: &PgPool, receipts: &[StopReceipt]) -> Result<bool, Error> {
    loop {
        let mut closed = true;
        for receipt in receipts {
            match receipt.status(pool).await? {
                StopStatus::Closed => (),
                StopStatus::Pending => closed = false,
                StopStatus::Refused => return Ok(false),
            }
        }
        if closed {
            return Ok(true);
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

fn detail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"detail":message}))).into_response()
}

fn database_error(error: Error, busy_message: &str) -> Response {
    match error
        .as_database_error()
        .and_then(|error| error.code())
        .as_deref()
    {
        Some("55P03" | "40001" | "40P01") => detail(StatusCode::CONFLICT, busy_message),
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
