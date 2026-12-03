//! Standalone Harness choices and preference writes used by the Agent editor.

use axum::{
    Router,
    body::to_bytes,
    extract::{Path, Request, State},
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_agent::authorization::managed_for_read;
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{Error, PgPool};
use galaris_harnesses::{
    selection_read::{self, CATALOGUE_ACCESS, Selection},
    selection_write::{self, Rejection},
    status::READ_PRIVILEGES,
};
use galaris_http::{ApplicationReads, query_fields, reject_method, secure_routes};
use galaris_task::{harness_selection_guard, recent_read};
use galaris_user::access::lock_bound_credential;
use serde_json::{Value, json};

const EDIT: &[&str] = &["AGENT_EDIT"];

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
}

pub fn router(reader: PgPool, writer: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/harnesses/catalog",
                get(catalogue).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/harnesses/agents/{id}",
                get(selection)
                    .put(update)
                    .delete(update)
                    .head(reject_method)
                    .fallback(reject_method),
            )
            .route(
                "/api/harnesses/agents/{id}/task-blockers",
                get(task_blockers).head(reject_method).fallback(reject_method),
            )
            .with_state(Context {
                api: ApplicationReads::new(reader),
                writer,
            }),
    )
}

async fn selection(
    State(context): State<Context>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    context
        .api
        .authorized_response(&headers, READ_PRIVILEGES, move |db, caller| {
            Box::pin(async move {
                let value = match integer(&raw) {
                    Some(id) => {
                        selection_read::for_agent(
                            db,
                            caller.identity.user_id,
                            global(&caller.codes),
                            id,
                        )
                        .await?
                    }
                    None => Selection::Denied,
                };
                Ok(match value {
                    Selection::Found(value) => Json(value).into_response(),
                    Selection::Denied => detail(
                        StatusCode::FORBIDDEN,
                        &caller
                            .message(db, "authorize_api.errors.assertion_denied")
                            .await?,
                    ),
                    Selection::Missing => detail(StatusCode::NOT_FOUND, "Agent not found."),
                    Selection::Conflict(reason) => detail(StatusCode::CONFLICT, reason),
                })
            })
        })
        .await
}

async fn task_blockers(
    State(context): State<Context>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    context
        .api
        .authorized_response(&headers, &["TASK_EDIT"], move |db, caller| {
            Box::pin(async move {
                if let Some(agent) = integer(&raw).and_then(|id| i32::try_from(id).ok())
                    && managed_for_read(db, agent, caller.identity.user_id, &caller.codes).await?
                {
                    return Ok(Json(harness_selection_guard::read_blockers(db, agent).await?).into_response());
                }
                Ok(detail(
                    StatusCode::FORBIDDEN,
                    &caller.message(db, "authorize_api.errors.assertion_denied").await?,
                ))
            })
        })
        .await
}

async fn catalogue(State(context): State<Context>, headers: HeaderMap, uri: Uri) -> Response {
    context
        .api
        .authorized_response(&headers, CATALOGUE_ACCESS, move |db, caller| {
            Box::pin(async move {
                let fields = query_fields(uri.query());
                let enabled = match fields.get("enabled_only").map(String::as_str) {
                    Some(value) => match value.to_ascii_lowercase().as_str() {
                        "true" | "1" | "t" | "y" | "yes" | "on" => true,
                        "false" | "0" | "f" | "n" | "no" | "off" => false,
                        _ => {
                            let message =
                                "Input should be a valid boolean, unable to interpret input";
                            let message = if value.is_empty() {
                                message.into()
                            } else {
                                message.replace(value, "<redacted>")
                            };
                            return Ok((StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail":[{
                        "loc":["query","enabled_only"], "type":"bool_parsing", "msg":message,
                    }]}))).into_response());
                        }
                    },
                    None => false,
                };
                Ok(Json(
                    selection_read::catalogue(
                        db,
                        caller.identity.user_id,
                        global(&caller.codes),
                        enabled,
                    )
                    .await?,
                )
                .into_response())
            })
        })
        .await
}

async fn update(
    State(context): State<Context>,
    Path(raw): Path<String>,
    request: Request,
) -> Response {
    if let Err(denial) = context.api.authorize(request.headers(), EDIT).await {
        return denial;
    }
    let (parts, body) = request.into_parts();
    let bytes = if parts.method == Method::DELETE {
        None
    } else {
        match to_bytes(body, 16 * 1024).await {
            Ok(bytes) => Some(bytes),
            Err(_) => {
                return detail(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "Harness selection body is too large.",
                );
            }
        }
    };
    let Ok(mut tx) = context.writer.begin().await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let caller = match context
        .api
        .authorize_context_on(&mut tx, &parts.headers, EDIT)
        .await
    {
        Ok(caller) => caller,
        Err(denial) => return denial,
    };
    let (user, role) = (caller.identity.user_id, caller.identity.role_id);
    match lock_effective_privilege(&mut tx, user, role, EDIT[0]).await {
        Ok(true) => {}
        Ok(false) => return detail(StatusCode::FORBIDDEN, "AGENT_EDIT is required."),
        Err(error) => return database_error(error),
    }
    let global = match lock_effective_privilege(&mut tx, user, role, "AGENT_MANAGE_ALL").await {
        Ok(value) => value,
        Err(error) => return database_error(error),
    };
    match lock_bound_credential(&mut tx, user, caller.identity.bound_credential()).await {
        Ok(true) => {}
        Ok(false) => {
            return detail(
                StatusCode::UNAUTHORIZED,
                "The credential is no longer active.",
            );
        }
        Err(error) => return database_error(error),
    }

    let target = match integer(&raw) {
        Some(agent) => selection_write::lock_agent(&mut tx, user, global, agent).await,
        None => Err(Rejection::Denied),
    };
    let target = match target {
        Ok(target) => target,
        Err(Rejection::Denied) => {
            return match caller
                .message(&mut tx, "authorize_api.errors.assertion_denied")
                .await
            {
                Ok(message) => detail(StatusCode::FORBIDDEN, message),
                Err(error) => database_error(error),
            };
        }
        Err(error) => return rejected(error),
    };
    let preference = match bytes.as_deref().map(parse_selection) {
        None => Preference::Internal,
        Some(Ok(preference)) => preference,
        Some(Err(response)) => return response,
    };
    match harness_selection_guard::has_blocker(&mut tx, target.id()).await {
        Ok(false) => {}
        Ok(true) => {
            return detail(
                StatusCode::CONFLICT,
                "The Harness cannot change while this agent has non-terminal Tasks.",
            );
        }
        Err(error) => return database_error(error),
    }
    let result = match preference {
        Preference::Catalogue(harness) => {
            selection_write::select(&mut tx, user, global, target, &harness).await
        }
        Preference::Internal => {
            selection_write::return_to_internal(&mut tx, user, global, target).await
        }
    };
    let value = match result {
        Ok(result) => result,
        Err(error) => return rejected(error),
    };
    match tx.commit().await {
        Ok(()) => (StatusCode::ACCEPTED, Json(value)).into_response(),
        Err(error) => database_error(error),
    }
}

enum Preference {
    Internal,
    Catalogue(String),
}

#[allow(clippy::result_large_err)]
fn parse_selection(bytes: &[u8]) -> Result<Preference, Response> {
    let draft: Value = match serde_json::from_slice(bytes) {
        Ok(value) => value,
        Err(_) => {
            return Err(invalid(
                &["body"],
                "json_invalid",
                "Invalid JSON request body.",
            ));
        }
    };
    let Some(fields) = draft.as_object() else {
        return Err(invalid(
            &["body"],
            "model_type",
            "Expected a Harness selection object.",
        ));
    };
    if fields.len() == 1
        && fields.get("driver_code").is_some_and(|value| {
            value.as_str().is_some_and(|code| {
                (1..=50).contains(&code.len())
                    && code.bytes().all(|byte| {
                        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'
                    })
            })
        })
    {
        return if fields["driver_code"] == "internal" {
            Ok(Preference::Internal)
        } else {
            Err(rejected(Rejection::Unsupported))
        };
    }
    let Some(harness) = fields.get("harness_id") else {
        return Err(invalid(
            &["body", "harness_id"],
            "missing",
            "Field required.",
        ));
    };
    if fields.len() != 1 {
        return Err(invalid(
            &["body"],
            "extra_forbidden",
            "Extra inputs are not permitted.",
        ));
    }
    let Some(harness) = harness.as_str().and_then(recent_read::uuid) else {
        return Err(invalid(
            &["body", "harness_id"],
            "uuid_parsing",
            "Input should be a valid UUID.",
        ));
    };
    Ok(Preference::Catalogue(harness))
}

fn invalid(location: &[&str], kind: &str, message: &str) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail":[{"loc":location,"type":kind,"msg":message}]})),
    )
        .into_response()
}

fn rejected(error: Rejection) -> Response {
    match error {
        Rejection::Denied => detail(StatusCode::FORBIDDEN, "Agent management is required."),
        Rejection::AgentMissing => detail(StatusCode::NOT_FOUND, "Agent not found."),
        Rejection::HarnessMissing => detail(StatusCode::NOT_FOUND, "Harness not found."),
        Rejection::Disabled => detail(StatusCode::CONFLICT, "This Harness is disabled."),
        Rejection::Unsupported => detail(
            StatusCode::CONFLICT,
            "This Harness change is unavailable in the native server.",
        ),
        Rejection::Database(error) => database_error(error),
    }
}

fn database_error(error: Error) -> Response {
    if error
        .as_database_error()
        .and_then(|error| error.code())
        .as_deref()
        == Some("55P03")
    {
        return detail(
            StatusCode::CONFLICT,
            "The Harness selection is busy. Try again.",
        );
    }
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

fn global(codes: &[String]) -> bool {
    codes.iter().any(|code| code == "AGENT_MANAGE_ALL")
}

fn integer(raw: &str) -> Option<i64> {
    let value = raw.trim();
    let bytes = value.as_bytes();
    if bytes.iter().enumerate().any(|(i, b)| {
        *b == b'_'
            && (i == 0
                || !bytes[i - 1].is_ascii_digit()
                || !bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
    }) {
        return None;
    }
    value.replace('_', "").parse().ok()
}

fn detail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"detail":message}))).into_response()
}
