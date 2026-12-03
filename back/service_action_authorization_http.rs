//! Browser-only review of the standalone private Data inventory's one-use question.

use axum::{
    body::to_bytes,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Json, Response},
    routing::{get, post},
    Router,
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::PgPool;
use galaris_http::{query_fields, reject_method, secure_routes, ApplicationReads, AuthorizedRead};
use galaris_services::private_file_create_authorization::{
    self as service, Answer, Cancellation, ReviewFilter, ReviewScope,
};
use galaris_task::recent_read::uuid;
use galaris_user::access::{lock_bound_credential, AccessMethod};
use serde::Deserialize;
use serde_json::{json, Value};

const READ: &[&str] = &[
    "PERMISSION_ACCESS",
    "PERMISSION_DECIDE",
    "PERMISSION_REVOKE",
];
const DECIDE: &[&str] = &["PERMISSION_DECIDE"];
const REVOKE: &[&str] = &["PERMISSION_REVOKE"];

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
}

pub fn router(api: ApplicationReads, writer: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/services/action-authorizations",
                get(list).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/services/action-authorizations/{id}",
                get(detail).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/services/action-authorizations/{id}/answer",
                post(answer).fallback(reject_method),
            )
            .route(
                "/api/services/action-authorizations/{id}/cancel",
                post(cancel).fallback(reject_method),
            )
            .with_state(Context { api, writer }),
    )
}

fn problem(status: StatusCode, message: &'static str) -> Response {
    (status, Json(json!({"detail":message}))).into_response()
}

fn internal() -> Response {
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

fn browser(caller: &AuthorizedRead) -> Result<(), Response> {
    if matches!(caller.identity.method, AccessMethod::BrowserJwt { .. }) {
        Ok(())
    } else {
        Err(problem(StatusCode::FORBIDDEN, "Browser session required"))
    }
}

fn scope(caller: &AuthorizedRead) -> ReviewScope {
    ReviewScope {
        actor: caller.identity.user_id,
        global: caller.codes.iter().any(|code| code == "AGENT_MANAGE_ALL"),
        may_decide: caller.codes.iter().any(|code| code == DECIDE[0]),
    }
}

async fn list(State(context): State<Context>, headers: HeaderMap, uri: Uri) -> Response {
    let Ok(mut connection) = context.api.pool().acquire().await else {
        return internal();
    };
    let caller = match context
        .api
        .authorize_context_on(&mut connection, &headers, READ)
        .await
    {
        Ok(caller) => caller,
        Err(denial) => return denial,
    };
    if let Err(denial) = browser(&caller) {
        return denial;
    }
    let fields = query_fields(uri.query());
    let integer = |key| {
        fields
            .get(key)
            .map(|value| value.parse::<i64>())
            .transpose()
    };
    let agent = fields
        .get("agent_id")
        .map(|value| value.parse::<i32>())
        .transpose();
    let (Ok(limit), Ok(offset), Ok(agent)) = (integer("limit"), integer("offset"), agent) else {
        return problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid authorization filters",
        );
    };
    let limit = limit.unwrap_or(50);
    let offset = offset.unwrap_or(0);
    let query = fields.get("q").map_or("", String::as_str).trim();
    if !(1..=500).contains(&limit) || offset < 0 || query.chars().count() > 500 {
        return problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid authorization filters",
        );
    }
    let filter = ReviewFilter {
        agent,
        status: fields.get("status").map(String::as_str),
        query,
        limit,
        offset,
    };
    match service::list(&mut connection, &scope(&caller), &filter).await {
        Ok(mut page) => {
            if let Some(items) = page["items"]
                .as_array_mut()
                .filter(|items| !items.is_empty())
            {
                let Ok(title) = caller
                    .message(&mut connection, "approval_preview.actions.file_create")
                    .await
                else {
                    return internal();
                };
                for item in items {
                    item["title"] = json!(title);
                }
            }
            Json(page).into_response()
        }
        Err(_) => internal(),
    }
}

async fn detail(
    State(context): State<Context>,
    headers: HeaderMap,
    Path(identifier): Path<String>,
) -> Response {
    let Ok(mut connection) = context.api.pool().acquire().await else {
        return internal();
    };
    let caller = match context
        .api
        .authorize_context_on(&mut connection, &headers, READ)
        .await
    {
        Ok(caller) => caller,
        Err(denial) => return denial,
    };
    if let Err(denial) = browser(&caller) {
        return denial;
    }
    let Some(id) = uuid(&identifier) else {
        return problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid authorization UUID",
        );
    };
    match service::detail(&mut connection, &scope(&caller), &id).await {
        Ok(Some(mut item)) => {
            let Ok(title) = caller
                .message(&mut connection, "approval_preview.actions.file_create")
                .await
            else {
                return internal();
            };
            item["title"] = json!(title);
            if item["can_answer"] == true {
                let Ok(message) = caller
                    .message(&mut connection, "approval_preview.once")
                    .await
                else {
                    return internal();
                };
                item["decision_scope"] = json!(message);
            }
            Json(item).into_response()
        }
        Ok(None) => problem(StatusCode::NOT_FOUND, "Authorization not found"),
        Err(_) => internal(),
    }
}

#[derive(Deserialize)]
struct Decision {
    approved: bool,
    #[serde(default)]
    remember: bool,
}

async fn answer(
    State(context): State<Context>,
    Path(identifier): Path<String>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let preliminary = match context.api.authorize(&parts.headers, DECIDE).await {
        Ok(identity) => identity,
        Err(denial) => return denial,
    };
    if !matches!(preliminary.method, AccessMethod::BrowserJwt { .. }) {
        return problem(StatusCode::FORBIDDEN, "Browser session required");
    }
    let Some(id) = uuid(&identifier) else {
        return problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid authorization UUID",
        );
    };
    let Ok(bytes) = to_bytes(body, 1024).await else {
        return problem(StatusCode::PAYLOAD_TOO_LARGE, "Decision is too large");
    };
    let Ok(decision) = serde_json::from_slice::<Decision>(&bytes) else {
        return problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid authorization decision",
        );
    };
    if decision.remember {
        return problem(StatusCode::CONFLICT, "This authorization is one-time only");
    }
    let Ok(mut tx) = context.writer.begin().await else {
        return internal();
    };
    let user = preliminary.user_id;
    let Some(role) = preliminary.role_id else {
        return problem(StatusCode::FORBIDDEN, "PERMISSION_DECIDE is required");
    };
    let allowed = async {
        Ok::<_, galaris_database::Error>(
            lock_bound_credential(&mut tx, user, preliminary.bound_credential()).await?
                && lock_effective_privilege(&mut tx, user, Some(role), DECIDE[0]).await?,
        )
    }
    .await;
    match allowed {
        Ok(true) => (),
        Ok(false) => return problem(StatusCode::FORBIDDEN, "PERMISSION_DECIDE is required"),
        Err(_) => return internal(),
    }
    let caller = match context
        .api
        .authorize_context_on(&mut tx, &parts.headers, DECIDE)
        .await
    {
        Ok(caller) if caller.identity == preliminary => caller,
        Ok(_) => return problem(StatusCode::FORBIDDEN, "PERMISSION_DECIDE is required"),
        Err(denial) => return denial,
    };
    let result = service::answer(&mut tx, &scope(&caller), &id, decision.approved).await;
    let response: Value = json!({"accepted":true});
    match result {
        Ok(Answer::Accepted) => {
            if tx.commit().await.is_ok() {
                Json(response).into_response()
            } else {
                internal()
            }
        }
        Ok(Answer::NotFound) => problem(StatusCode::NOT_FOUND, "Authorization not found"),
        Ok(Answer::Closed) => {
            if tx.commit().await.is_ok() {
                problem(
                    StatusCode::CONFLICT,
                    "Authorization already closed or approver no longer authorized",
                )
            } else {
                internal()
            }
        }
        Err(_) => internal(),
    }
}

async fn cancel(
    State(context): State<Context>,
    headers: HeaderMap,
    Path(identifier): Path<String>,
) -> Response {
    let preliminary = match context.api.authorize(&headers, REVOKE).await {
        Ok(identity) => identity,
        Err(denial) => return denial,
    };
    if !matches!(preliminary.method, AccessMethod::BrowserJwt { .. }) {
        return problem(StatusCode::FORBIDDEN, "Browser session required");
    }
    let Some(id) = uuid(&identifier) else {
        return problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid authorization UUID",
        );
    };
    let Ok(mut tx) = context.writer.begin().await else {
        return internal();
    };
    let user = preliminary.user_id;
    let Some(role) = preliminary.role_id else {
        return problem(StatusCode::FORBIDDEN, "PERMISSION_REVOKE is required");
    };
    let allowed = async {
        Ok::<_, galaris_database::Error>(
            lock_bound_credential(&mut tx, user, preliminary.bound_credential()).await?
                && lock_effective_privilege(&mut tx, user, Some(role), REVOKE[0]).await?,
        )
    }
    .await;
    match allowed {
        Ok(true) => {}
        Ok(false) => return problem(StatusCode::FORBIDDEN, "PERMISSION_REVOKE is required"),
        Err(_) => return internal(),
    }
    let caller = match context
        .api
        .authorize_context_on(&mut tx, &headers, REVOKE)
        .await
    {
        Ok(caller) if caller.identity == preliminary => caller,
        Ok(_) => return problem(StatusCode::FORBIDDEN, "PERMISSION_REVOKE is required"),
        Err(denial) => return denial,
    };
    let mut scope = scope(&caller);
    if scope.global {
        match lock_effective_privilege(&mut tx, user, Some(role), "AGENT_MANAGE_ALL").await {
            Ok(global) => scope.global = global,
            Err(_) => return internal(),
        }
    }
    match service::cancel(&mut tx, &scope, &id).await {
        Ok(Cancellation::Cancelled) => {
            if tx.commit().await.is_ok() {
                Json(json!({"cancelled": true})).into_response()
            } else {
                internal()
            }
        }
        Ok(Cancellation::NotFound) => problem(StatusCode::NOT_FOUND, "Authorization not found"),
        Ok(Cancellation::AgentUnavailable) => {
            problem(StatusCode::CONFLICT, "The agent is no longer available")
        }
        Ok(Cancellation::Closed) => problem(
            StatusCode::CONFLICT,
            "The action is already closed or dispatched",
        ),
        Err(_) => internal(),
    }
}
