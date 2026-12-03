//! Browser-facing launch and inspection of the standalone BPMN profile.
use std::sync::Arc;

use axum::{
    Router,
    body::to_bytes,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Json, Response},
    routing::{get, post},
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{PgPool, Postgres, Transaction};
use galaris_http::{ApplicationReads, AuthorizedRead, query_fields, reject_method, secure_routes};
use galaris_process::{
    execution_access::Caller,
    execution_projection::{self, Query, Read},
    execution_run::{self, Launch, Rejection},
    remote_python::RemotePythonRunner,
};
use serde_json::json;

const LAUNCH: &[&str] = &["PROCESS_LAUNCH", "PROCESS_ADMIN"];
const READ: &[&str] = &["PROCESS_READ", "PROCESS_EDIT", "PROCESS_ADMIN"];

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
    runner: Option<Arc<RemotePythonRunner>>,
}

pub fn router(
    api: ApplicationReads,
    writer: PgPool,
    runner: Option<Arc<RemotePythonRunner>>,
) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/processes/internal/definitions/{code}/runs",
                post(launch).fallback(reject_method),
            )
            .route(
                "/api/processes/internal/runs/{id}",
                get(inspect).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/processes/internal/runs/{id}/cancel",
                post(cancel).fallback(reject_method),
            )
            .with_state(Context {
                api,
                writer,
                runner,
            }),
    )
}

async fn launch(
    State(context): State<Context>,
    Path(code): Path<String>,
    request: Request,
) -> Response {
    if let Err(denial) = context.api.authorize(request.headers(), LAUNCH).await {
        return denial;
    }
    let (parts, body) = request.into_parts();
    let body = match to_bytes(body, 2_000_000).await {
        Ok(body) => body,
        Err(_) => {
            return detail(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Process input exceeds the JSON size limit",
            );
        }
    };
    let Ok(payload) = serde_json::from_slice::<Launch>(&body) else {
        return detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Process launch input",
        );
    };
    let Ok(mut tx) = context.writer.begin().await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let identity = match context
        .api
        .authorize_on(&mut tx, &parts.headers, LAUNCH)
        .await
    {
        Ok(identity) => identity,
        Err(denial) => return denial,
    };
    let caller = match write_caller(&mut tx, identity.user_id, identity.role_id).await {
        Ok(caller) => caller,
        Err(denial) => return denial,
    };
    let runner = context.runner.as_deref().map(RemotePythonRunner::identity);
    let receipt = match execution_run::admit_with_human_transport(
        &mut tx,
        &caller,
        &code,
        payload,
        runner,
        identity.role_id,
        Some(|db, agent, user| {
            Box::pin(galaris_messenger::standalone_choices::has_eligible_binary_room(db, agent, user))
        }),
    )
    .await
    {
        Ok(receipt) => receipt,
        Err(Rejection::Missing) => {
            return detail(StatusCode::NOT_FOUND, "Process definition not found");
        }
        Err(Rejection::AgentScope) => {
            return detail(
                StatusCode::FORBIDDEN,
                "Agent not found in the current management scope",
            );
        }
        Err(Rejection::Archived) => {
            return detail(StatusCode::FORBIDDEN, "This process is archived");
        }
        Err(Rejection::Unsupported) => {
            return detail(
                StatusCode::UNPROCESSABLE_ENTITY,
                "This Process is outside the standalone BPMN execution profile",
            );
        }
        Err(Rejection::RunnerUnavailable) => {
            return detail(
                StatusCode::SERVICE_UNAVAILABLE,
                "The isolated Python runner is not configured",
            );
        }
        Err(Rejection::Invalid(reason)) => return detail(StatusCode::UNPROCESSABLE_ENTITY, reason),
        Err(Rejection::Database(_)) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    let tracking = AuthorizedRead {
        identity,
        codes: Vec::new(),
    };
    let template = match tracking.message(&mut tx, "process.tracking").await {
        Ok(template) => template,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    let tracking_message = template.replace("${run_id}", &receipt.id);
    match tx.commit().await {
        Ok(()) => (StatusCode::ACCEPTED, Json(json!({
            "run_id":receipt.id,"status":receipt.status,"workflow_id":receipt.workflow,"tool":"galaris",
            "engine_run_id":receipt.engine_run,"deduplicated":receipt.deduplicated,"tracking_message":tracking_message,
        }))).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn write_caller(
    tx: &mut Transaction<'_, Postgres>,
    user: i32,
    role: Option<i32>,
) -> Result<Caller, Response> {
    let granted = async {
        let launch = lock_effective_privilege(tx, user, role, "PROCESS_LAUNCH").await?;
        let process_admin = lock_effective_privilege(tx, user, role, "PROCESS_ADMIN").await?;
        let manages_all_agents =
            lock_effective_privilege(tx, user, role, "AGENT_MANAGE_ALL").await?;
        Ok::<_, galaris_database::Error>((
            launch || process_admin,
            Caller {
                user,
                process_admin,
                manages_all_agents,
            },
        ))
    }
    .await;
    match granted {
        Ok((true, caller)) => Ok(caller),
        Ok((false, _)) => Err(detail(
            StatusCode::FORBIDDEN,
            "Process operation is not authorized",
        )),
        Err(_) => Err(StatusCode::INTERNAL_SERVER_ERROR.into_response()),
    }
}

async fn cancel(
    State(context): State<Context>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(id) = galaris_task::recent_read::uuid(&id) else {
        return detail(StatusCode::UNPROCESSABLE_ENTITY, "Invalid Process run UUID");
    };
    let Ok(mut tx) = context.writer.begin().await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let identity = match context.api.authorize_on(&mut tx, &headers, LAUNCH).await {
        Ok(identity) => identity,
        Err(denial) => return denial,
    };
    let caller = match write_caller(&mut tx, identity.user_id, identity.role_id).await {
        Ok(caller) => caller,
        Err(denial) => return denial,
    };
    match execution_run::cancel(&mut tx, &caller, &id).await {
        Ok(status) => match tx.commit().await {
            Ok(()) => Json(json!({"id":id,"status":status})).into_response(),
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        },
        Err(Rejection::Missing) => detail(StatusCode::NOT_FOUND, "Internal run not found"),
        Err(Rejection::AgentScope) => detail(StatusCode::FORBIDDEN, "Run access denied"),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn inspect(
    State(context): State<Context>,
    Path(id): Path<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    context
        .api
        .authorized_response(&headers, READ, move |db, authorized| {
            Box::pin(async move {
                let Some(id) = galaris_task::recent_read::uuid(&id) else {
                    return Ok(detail(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "Invalid Process run UUID",
                    ));
                };
                let fields = query_fields(uri.query());
                let parse = |key: &str, fallback: i64, min: i64, max: i64| -> Option<i64> {
                    fields
                        .get(key)
                        .map(|value| value.trim().parse::<i64>().ok())
                        .unwrap_or(Some(fallback))
                        .filter(|value| (min..=max).contains(value))
                };
                let (Some(page), Some(page_size), Some(after_event), Some(agent)) = (
                    parse("page", 1, 1, i64::MAX),
                    parse("page_size", 50, 1, 500),
                    parse("after_event", 0, 0, i64::MAX),
                    parse("agent_id", 0, 0, i32::MAX.into()),
                ) else {
                    return Ok(detail(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "Invalid Process run pagination or agent",
                    ));
                };
                if agent == 0 && fields.contains_key("agent_id") {
                    return Ok(detail(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "Invalid Process run agent",
                    ));
                }
                let caller = Caller {
                    user: authorized.identity.user_id,
                    process_admin: authorized
                        .codes
                        .iter()
                        .any(|grant| grant == "PROCESS_ADMIN"),
                    manages_all_agents: authorized
                        .codes
                        .iter()
                        .any(|grant| grant == "AGENT_MANAGE_ALL"),
                };
                let page = Query {
                    page,
                    page_size,
                    after_event,
                    agent: (agent > 0).then_some(agent as i32),
                    can_request_cancel: authorized
                        .codes
                        .iter()
                        .any(|grant| LAUNCH.contains(&grant.as_str())),
                };
                Ok(
                    match execution_projection::inspect(db, &caller, &id, page).await? {
                        Read::Found(value) => Json(value).into_response(),
                        Read::Missing => detail(StatusCode::NOT_FOUND, "Internal run not found"),
                        Read::Forbidden => detail(StatusCode::FORBIDDEN, "Run access denied"),
                    },
                )
            })
        })
        .await
}

fn detail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"detail":message}))).into_response()
}
