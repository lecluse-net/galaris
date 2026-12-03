//! Browser-only review of the standalone one-use File Create and Chat Task approvals.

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
use galaris_conversation::chat_task_review::{self as task_review, Change};
use galaris_database::{PgConnection, PgPool};
use galaris_http::{ApplicationReads, AuthorizedRead, query_fields, reject_method, secure_routes};
use galaris_services::private_file_create_authorization::{
    self as service, Answer, Cancellation, ReviewFilter, ReviewScope,
};
use galaris_task::recent_read::uuid;
use galaris_user::access::{AccessMethod, lock_bound_credential};
use serde::Deserialize;
use serde_json::{Value, json};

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
    task_keys: Option<Arc<task_review::Keys>>,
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
            .with_state(Context {
                api,
                writer,
                task_keys: task_review::Keys::from_environment().map(Arc::new),
            }),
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
    let Ok(task_title) = caller
        .message(&mut connection, "approval_preview.actions.task_run")
        .await
    else {
        return internal();
    };
    match task_review::list(&mut connection, &scope(&caller), &filter, &task_title).await {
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
                    item["title"] = json!(if item["capability_name"] == "task_run" {
                        &task_title
                    } else {
                        &title
                    });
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
    let current = scope(&caller);
    match task_review::visible(&mut connection, &current, &id).await {
        Ok(true) => return task_detail(&context, &headers, &caller, &mut connection, &id).await,
        Ok(false) => (),
        Err(_) => return internal(),
    }
    match service::detail(&mut connection, &current, &id).await {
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

async fn task_detail(
    context: &Context,
    headers: &HeaderMap,
    previous: &AuthorizedRead,
    reader: &mut PgConnection,
    id: &str,
) -> Response {
    let Ok(mut tx) = context.writer.begin().await else {
        return internal();
    };
    let user = previous.identity.user_id;
    match lock_bound_credential(&mut tx, user, previous.identity.bound_credential()).await {
        Ok(true) => (),
        Ok(false) => return problem(StatusCode::FORBIDDEN, "Browser session required"),
        Err(_) => return internal(),
    }
    let caller = match context
        .api
        .authorize_context_on(&mut tx, headers, READ)
        .await
    {
        Ok(caller) if caller.identity == previous.identity => caller,
        Ok(_) => return problem(StatusCode::FORBIDDEN, "Browser session required"),
        Err(denial) => return denial,
    };
    let mut scoped = scope(&caller);
    if let Some(role) = caller.identity.role_id {
        if scoped.may_decide {
            match lock_effective_privilege(&mut tx, user, Some(role), DECIDE[0]).await {
                Ok(live) => scoped.may_decide = live,
                Err(_) => return internal(),
            }
        }
        if scoped.global {
            match lock_effective_privilege(&mut tx, user, Some(role), "AGENT_MANAGE_ALL").await {
                Ok(live) => scoped.global = live,
                Err(_) => return internal(),
            }
        }
    } else {
        scoped.may_decide = false;
        scoped.global = false;
    }
    let detail = task_review::detail(&mut tx, context.task_keys.as_deref(), &scoped, id).await;
    if tx.rollback().await.is_err() {
        return internal();
    }
    let mut detail = match detail {
        Ok(Some(detail)) => detail,
        Ok(None) => return problem(StatusCode::NOT_FOUND, "Authorization not found"),
        Err(_) => return internal(),
    };
    let Ok(title) = caller
        .message(reader, "approval_preview.actions.task_run")
        .await
    else {
        return internal();
    };
    detail.value["title"] = json!(title);
    if let Some(objective) = detail.objective {
        let Ok(label) = caller.message(reader, "approval_preview.objective").await else {
            return internal();
        };
        let Ok(once) = caller.message(reader, "approval_preview.once").await else {
            return internal();
        };
        detail.value["decision_scope"] = json!(once);
        detail.value["presentation"] =
            json!({"title":title,"fields":[{"label":label,"value":objective,"format":"html"}]});
    }
    Json(detail.value).into_response()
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
    let scope = scope(&caller);
    let result = match task_review::answer(
        &mut tx,
        context.task_keys.as_deref(),
        &scope,
        &id,
        decision.approved,
    )
    .await
    {
        Ok(Some(Change::Accepted)) => Ok(Answer::Accepted),
        Ok(Some(Change::Closed | Change::Unavailable)) => Ok(Answer::Closed),
        Ok(None) => service::answer(&mut tx, &scope, &id, decision.approved).await,
        Err(error) => Err(error),
    };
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
    let result = match task_review::cancel(&mut tx, context.task_keys.as_deref(), &scope, &id).await
    {
        Ok(Some(Change::Accepted)) => Ok(Cancellation::Cancelled),
        Ok(Some(Change::Closed)) => Ok(Cancellation::Closed),
        Ok(Some(Change::Unavailable)) => Ok(Cancellation::AgentUnavailable),
        Ok(None) => service::cancel(&mut tx, &scope, &id).await,
        Err(error) => Err(error),
    };
    match result {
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
