//! Self-service and administrative account removal for validated browsers.

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::delete,
};
use galaris_authorize::{
    assignment_storage::{
        lock_administrator_change, preserves_administrator_after_user_deactivation,
    },
    role_privileges::lock_effective_privilege,
};
use galaris_database::{Error, PgConnection, PgPool, query};
use galaris_i18n::{default_language, render_prompt, t};
use galaris_user::{
    access::{AccessMethod, lock_bound_credential},
    account_removal::{self, Outcome},
};
use serde_json::json;

use crate::{
    application_route::{ApplicationReads, AuthorizedRead, secure_routes},
    browser_login::{internal_error, issue, validation_error},
    readiness::HttpError,
    user_directory::integer,
};

const WEB: &str = "user_api.errors.web_session_required";
const NOT_FOUND: &str = "user_api.errors.user_not_found";
const LAST_ADMIN: &str = "user_api.errors.last_administrator";
const ACCOUNT_IN_USE: &str = "user_api.errors.account_in_use";
const REMOVE: &[&str] = &["DELETE_USER"];
const USER: &[&str] = &["user"];

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
}

pub fn router(api: ApplicationReads, writer: PgPool) -> Router {
    // Merge these methods with the existing GET/PUT routes and their fallback.
    secure_routes(
        Router::new()
            .route("/api/auth/me", delete(remove_current))
            .route("/api/auth/users/{user_id}", delete(remove_user))
            .with_state(Context { api, writer }),
    )
}

async fn remove_current(State(context): State<Context>, headers: HeaderMap) -> Response {
    remove(context, headers, None).await
}

async fn remove_user(
    State(context): State<Context>,
    Path(target): Path<String>,
    headers: HeaderMap,
) -> Response {
    remove(context, headers, Some(target)).await
}

async fn remove(context: Context, headers: HeaderMap, target: Option<String>) -> Response {
    let administrative = target.is_some();
    let privileges = if administrative { REMOVE } else { USER };
    let (initial, target) = {
        let Ok(mut db) = context.api.pool().acquire().await else {
            return internal_error();
        };
        let initial = match context
            .api
            .authorize_context_on(&mut db, &headers, privileges)
            .await
        {
            Ok(caller) => caller,
            Err(denial) => return denial,
        };
        if !matches!(initial.identity.method, AccessMethod::BrowserJwt { .. }) {
            return localized(&mut db, &initial, StatusCode::FORBIDDEN, WEB)
                .await
                .unwrap_or_else(|error| database_error(&error));
        }
        let target = match target {
            Some(raw) => {
                let Some(id) = integer(&raw) else {
                    return validation_error(vec![issue(
                        json!(["path", "user_id"]),
                        "int_parsing",
                        "Input should be a valid integer, unable to parse string as an integer",
                    )]);
                };
                let Ok(id) = i32::try_from(id) else {
                    return localized(&mut db, &initial, StatusCode::NOT_FOUND, NOT_FOUND)
                        .await
                        .unwrap_or_else(|error| database_error(&error));
                };
                id
            }
            None => initial.identity.user_id,
        };
        (initial, target)
    };
    effect(
        &context,
        &headers,
        initial,
        target,
        administrative,
        privileges,
    )
    .await
    .unwrap_or_else(|error| database_error(&error))
}

async fn effect(
    context: &Context,
    headers: &HeaderMap,
    initial: AuthorizedRead,
    target: i32,
    administrative: bool,
    privileges: &[&str],
) -> Result<Response, Error> {
    let mut tx = context.writer.begin().await?;
    query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *tx)
        .await?;
    lock_administrator_change(&mut tx).await?;
    let identity = &initial.identity;
    let found = account_removal::lock_accounts(&mut tx, identity.user_id, target).await?;
    let live =
        lock_bound_credential(&mut tx, identity.user_id, identity.bound_credential()).await?;
    let grant = live
        && (!administrative
            || lock_effective_privilege(&mut tx, identity.user_id, identity.role_id, REMOVE[0])
                .await?);
    let caller = match context
        .api
        .authorize_context_on(&mut tx, headers, privileges)
        .await
    {
        Ok(caller) => caller,
        Err(denial) => return Ok(denial),
    };
    if !live
        || caller.identity.user_id != identity.user_id
        || caller.identity.bound_credential() != identity.bound_credential()
        || !matches!(caller.identity.method, AccessMethod::BrowserJwt { .. })
    {
        let configured = galaris_params::instance_default_language(&mut tx).await?;
        let language = default_language(configured.as_deref());
        return Ok((
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            Json(HttpError {
                detail: t("authorize_api.errors.not_authenticated", language, language),
            }),
        )
            .into_response());
    }
    if !grant || (administrative && caller.identity.role_id != identity.role_id) {
        let message = caller
            .message(&mut tx, "authorize_api.errors.missing_privilege")
            .await?;
        let detail = render_prompt(message, &[], &[("privileges", Some("['DELETE_USER']"))]);
        return Ok((StatusCode::FORBIDDEN, Json(json!({"detail":detail}))).into_response());
    }
    if !found {
        return localized(&mut tx, &caller, StatusCode::NOT_FOUND, NOT_FOUND).await;
    }
    if !preserves_administrator_after_user_deactivation(&mut tx, target).await? {
        return localized(&mut tx, &caller, StatusCode::CONFLICT, LAST_ADMIN).await;
    }

    // The failed DELETE or COMMIT cannot service localization queries. Resolve
    // the verified caller's locale before attempting either statement.
    let conflict = caller.message(&mut tx, ACCOUNT_IN_USE).await?;
    let missing = caller.message(&mut tx, NOT_FOUND).await?;
    Ok(match account_removal::delete_locked(tx, target).await? {
        Outcome::Deleted => StatusCode::NO_CONTENT.into_response(),
        Outcome::Missing => {
            (StatusCode::NOT_FOUND, Json(HttpError { detail: missing })).into_response()
        }
        Outcome::AccountInUse => {
            (StatusCode::CONFLICT, Json(HttpError { detail: conflict })).into_response()
        }
    })
}

async fn localized(
    db: &mut PgConnection,
    caller: &AuthorizedRead,
    status: StatusCode,
    key: &'static str,
) -> Result<Response, Error> {
    Ok((
        status,
        Json(HttpError {
            detail: caller.message(db, key).await?,
        }),
    )
        .into_response())
}

fn database_error(error: &Error) -> Response {
    let code = error.as_database_error().and_then(|db| db.code());
    eprintln!(
        "Native account removal failed ({})",
        code.as_deref().unwrap_or("unknown")
    );
    internal_error()
}
