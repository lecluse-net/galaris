//! Update the browser's future default without changing the current role.

use std::sync::Arc;

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::put,
};
use galaris_authorize::{
    assignment_default,
    role_privileges::{effective_codes, lock_effective_privilege},
};
use galaris_database::{PgConnection, PgPool, query};
use galaris_i18n::t;
use galaris_params::{ParamReadError, ParameterEncryption};
use galaris_user::access::{AccessMethod, lock_bound_credential};
use serde_json::json;

use crate::{
    application_route::{ApplicationReads, AuthorizedRead, reject_method, secure_routes},
    browser_login::{internal_error, issue, validation_error},
    protected_routes::instance_language,
    user_directory::integer,
};

const WEB_SESSION: &str = "user_api.errors.web_session_required";
const NOT_FOUND: &str = "authorize_api.errors.assignment_not_found";
const NOT_OWNER: &str = "authorize_api.errors.own_assignments_only";
const MANAGE: &str = "MANAGE_ASSIGNMENT";

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
}

pub(crate) fn router(
    reader: PgPool,
    writer: PgPool,
    encryption: Option<Arc<ParameterEncryption>>,
) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/authorize/assignments/{id}/default",
                put(change).fallback(reject_method),
            )
            .with_state(Context {
                api: ApplicationReads::with_encryption(reader, encryption),
                writer,
            }),
    )
}

async fn change(
    State(context): State<Context>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    change_default(&context, &headers, &raw)
        .await
        .unwrap_or_else(|_| internal_error())
}

async fn change_default(
    context: &Context,
    headers: &HeaderMap,
    raw: &str,
) -> Result<Response, ParamReadError> {
    let mut tx = context.writer.begin().await?;
    query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *tx)
        .await?;
    let caller = match context
        .api
        .authorize_context_on(&mut tx, headers, &["user"])
        .await
    {
        Ok(caller) => caller,
        Err(denial) => return Ok(denial),
    };
    if !matches!(caller.identity.method, AccessMethod::BrowserJwt { .. }) {
        return reply(&mut tx, &caller, StatusCode::FORBIDDEN, WEB_SESSION).await;
    }
    let Some(id) = integer(raw) else {
        return Ok(validation_error(vec![issue(
            json!(["path", "id"]),
            "int_parsing",
            "Input should be a valid integer, unable to parse string as an integer",
        )]));
    };
    let Ok(id) = i32::try_from(id) else {
        return reply(&mut tx, &caller, StatusCode::NOT_FOUND, NOT_FOUND).await;
    };
    let identity = &caller.identity;
    let Some(target) = assignment_default::find_target(&mut tx, id).await? else {
        return reply(&mut tx, &caller, StatusCode::NOT_FOUND, NOT_FOUND).await;
    };
    let own = target.owner() == identity.user_id;
    if !own
        && !effective_codes(&mut tx, identity.user_id, identity.role_id)
            .await?
            .iter()
            .any(|code| code == MANAGE)
    {
        return reply(&mut tx, &caller, StatusCode::FORBIDDEN, NOT_OWNER).await;
    }
    let target_exists =
        assignment_default::lock_accounts(&mut tx, identity.user_id, &target).await?;
    if !lock_bound_credential(&mut tx, identity.user_id, identity.bound_credential()).await? {
        let language = instance_language(&mut tx).await?;
        let message = t("authorize_api.errors.not_authenticated", language, language);
        return Ok((
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"detail":message})),
        )
            .into_response());
    }
    if !target_exists {
        return reply(&mut tx, &caller, StatusCode::NOT_FOUND, NOT_FOUND).await;
    }
    if !own
        && !lock_effective_privilege(&mut tx, identity.user_id, identity.role_id, MANAGE).await?
    {
        return reply(&mut tx, &caller, StatusCode::FORBIDDEN, NOT_OWNER).await;
    }
    if !assignment_default::lock_assignments(&mut tx, &target).await? {
        return reply(&mut tx, &caller, StatusCode::NOT_FOUND, NOT_FOUND).await;
    }
    // Expiration while waiting cannot authorize the write. A refreshed role
    // preference is not authority for the Bearer in this request.
    if let Err(denial) = context
        .api
        .authorize_context_on(&mut tx, headers, &["user"])
        .await
    {
        return Ok(denial);
    }
    let assignment = assignment_default::apply(&mut tx, &target, identity.user_id).await?;
    tx.commit().await?;
    Ok(Json(assignment).into_response())
}

async fn reply(
    db: &mut PgConnection,
    caller: &AuthorizedRead,
    status: StatusCode,
    key: &'static str,
) -> Result<Response, ParamReadError> {
    let message = caller.message(db, key).await?;
    Ok((status, Json(json!({"detail":message}))).into_response())
}
