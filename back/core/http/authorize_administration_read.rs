//! Live, snapshot-consistent projections for Authorization administration.

use std::sync::Arc;

use axum::{
    Router,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_authorize::{administration_read as read, assignment_reads};
use galaris_database::{Error, PgPool};
use galaris_params::ParameterEncryption;
use galaris_user::{admin_directory, profile::UserProfile};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    application_route::{ApplicationReads, query_fields, reject_method, secure_routes},
    browser_login::validation_error,
    user_directory::{input_error, integer},
};

const INT_ERROR: &str = "Input should be a valid integer, unable to parse string as an integer";

#[derive(Clone, Copy)]
enum Catalogue {
    Roles,
    RoleOptions,
    Privileges,
    PrivilegeLists,
}

#[derive(Serialize)]
struct WithUser<'a> {
    #[serde(flatten)]
    assignment: assignment_reads::Assignment,
    user: &'a UserProfile,
}

pub(crate) fn router(reader: PgPool, encryption: Option<Arc<ParameterEncryption>>) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/authorize/roles",
                get(roles).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/authorize/roles/{id}",
                get(role).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/authorize/role-options",
                get(role_options)
                    .head(reject_method)
                    .fallback(reject_method),
            )
            .route(
                "/api/authorize/privileges",
                get(privileges).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/authorize/privilege-lists",
                get(privilege_lists)
                    .head(reject_method)
                    .fallback(reject_method),
            )
            .route(
                "/api/authorize/assignment-user-options",
                get(assignment_user_options)
                    .head(reject_method)
                    .fallback(reject_method),
            )
            .route(
                "/api/authorize/assignments",
                get(assignments).head(reject_method).fallback(reject_method),
            )
            .with_state(ApplicationReads::with_encryption(reader, encryption)),
    )
}

async fn roles(State(api): State<ApplicationReads>, headers: HeaderMap) -> Response {
    catalogue(api, &headers, Catalogue::Roles).await
}

async fn role_options(State(api): State<ApplicationReads>, headers: HeaderMap) -> Response {
    catalogue(api, &headers, Catalogue::RoleOptions).await
}

async fn privileges(State(api): State<ApplicationReads>, headers: HeaderMap) -> Response {
    catalogue(api, &headers, Catalogue::Privileges).await
}

async fn privilege_lists(State(api): State<ApplicationReads>, headers: HeaderMap) -> Response {
    catalogue(api, &headers, Catalogue::PrivilegeLists).await
}

async fn catalogue(api: ApplicationReads, headers: &HeaderMap, subject: Catalogue) -> Response {
    let codes = match subject {
        Catalogue::Roles => read::ROLES,
        Catalogue::RoleOptions => read::ASSIGNMENTS,
        Catalogue::Privileges | Catalogue::PrivilegeLists => read::PRIVILEGE_CATALOGUE,
    };
    api.authorized(headers, codes, move |db| {
        Box::pin(async move {
            match subject {
                Catalogue::Roles => read::all_roles(db).await,
                Catalogue::RoleOptions => read::role_options(db).await,
                Catalogue::Privileges => read::privileges(db).await,
                Catalogue::PrivilegeLists => read::privilege_lists(db).await,
            }
        })
    })
    .await
}

async fn role(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    api.authorized_response(&headers, read::ROLES, move |db, caller| {
        Box::pin(async move {
            let Some(id) = integer(&raw) else {
                return Ok(validation_error(vec![input_error(
                    "path",
                    "id",
                    "int_parsing",
                    INT_ERROR,
                    &raw,
                )]));
            };
            if let Ok(id) = i32::try_from(id)
                && let Some(role) = read::role(db, id).await?
            {
                return Ok(Json(role).into_response());
            }
            let detail = caller
                .message(db, "authorize_api.errors.role_not_found")
                .await?;
            Ok((StatusCode::NOT_FOUND, Json(json!({"detail":detail}))).into_response())
        })
    })
    .await
}

async fn assignment_user_options(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
) -> Response {
    api.authorized_response(&headers, read::ASSIGNMENT_USERS, move |db, _| {
        Box::pin(async move {
            let input = query_fields(raw.as_deref());
            let Some(search) = input.get("q") else {
                return Ok(validation_error(vec![
                    json!({"loc":["query","q"],"type":"missing","msg":"Field required"}),
                ]));
            };
            let count = search.chars().count();
            let issue = match count {
                0 => Some((
                    "string_too_short",
                    "String should have at least 1 character",
                )),
                201.. => Some((
                    "string_too_long",
                    "String should have at most 200 characters",
                )),
                _ => None,
            };
            if let Some((kind, message)) = issue {
                return Ok(validation_error(vec![input_error(
                    "query", "q", kind, message, search,
                )]));
            }
            Ok(Json(admin_directory::assignment_options(db, search).await?).into_response())
        })
    })
    .await
}

async fn assignments(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
) -> Response {
    api.authorized_response(&headers, read::ASSIGNMENTS, move |db, _| {
        Box::pin(async move {
            let input = query_fields(raw.as_deref());
            let skip = bound(input.get("skip"), "skip", 0, 0, None);
            let limit = bound(input.get("limit"), "limit", 50, 1, Some(500));
            let (skip, limit) = match (skip, limit) {
                (Ok(skip), Ok(limit)) => (skip, limit),
                (skip, limit) => {
                    return Ok(validation_error(
                        skip.err().into_iter().chain(limit.err()).collect(),
                    ));
                }
            };
            let (total, assignments) = assignment_reads::page(db, skip, limit).await?;
            let mut users = assignments
                .iter()
                .map(|assignment| assignment.user_id)
                .collect::<Vec<_>>();
            users.sort_unstable();
            users.dedup();
            let profiles = if users.is_empty() {
                Default::default()
            } else {
                admin_directory::profiles_for_assignments(db, &users).await?
            };
            let entries = assignments
                .into_iter()
                .map(|assignment| {
                    let user = profiles.get(&assignment.user_id).ok_or_else(|| {
                        Error::Protocol("An assignment has no live account projection".to_owned())
                    })?;
                    Ok(WithUser { assignment, user })
                })
                .collect::<Result<Vec<_>, Error>>()?;
            Ok(Json(json!({"items":entries, "total":total})).into_response())
        })
    })
    .await
}

fn bound(
    raw: Option<&String>,
    field: &str,
    fallback: i64,
    min: i64,
    max: Option<i64>,
) -> Result<i64, Value> {
    let Some(raw) = raw else { return Ok(fallback) };
    let issue = match integer(raw) {
        None => input_error("query", field, "int_parsing", INT_ERROR, raw),
        Some(value) if value < min => input_error(
            "query",
            field,
            "greater_than_equal",
            &format!("Input should be greater than or equal to {min}"),
            raw,
        ),
        Some(value) if max.is_some_and(|max| value > max) => input_error(
            "query",
            field,
            "less_than_equal",
            &format!(
                "Input should be less than or equal to {}",
                max.unwrap_or_default()
            ),
            raw,
        ),
        Some(value) => return Ok(value),
    };
    Err(issue)
}
