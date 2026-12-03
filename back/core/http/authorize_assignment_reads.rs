//! Bind the assignment lookup used by the current user's role menu.

use std::sync::Arc;

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_authorize::{assignment_reads, role_privileges::effective_codes};
use galaris_database::PgPool;
use galaris_params::ParameterEncryption;
use galaris_user::{admin_directory, profile::UserProfile};
use serde::Serialize;
use serde_json::json;

use crate::{
    application_route::{ApplicationReads, reject_method, secure_routes},
    user_directory::integer,
};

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
                "/api/authorize/users/{user_id}/assignments",
                get(read).head(reject_method).fallback(reject_method),
            )
            .with_state(ApplicationReads::with_encryption(reader, encryption)),
    )
}

async fn read(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    api.authorized_response(&headers, &["user"], move |connection, caller| {
        Box::pin(async move {
            let identity = &caller.identity;
            // The former ownership assertion parses the path as an integer
            // before considering the fallback. Malformed owners are forbidden
            // even for managers, not a way to trigger directory validation.
            let target = (!raw.contains('.')).then(|| integer(&raw)).flatten();
            let allowed = match target {
                Some(id) if id == i64::from(identity.user_id) => true,
                Some(_) => effective_codes(connection, identity.user_id, identity.role_id)
                    .await?
                    .iter()
                    .any(|code| code == "MANAGE_ASSIGNMENT"),
                None => false,
            };
            if !allowed {
                let message = caller
                    .message(connection, "authorize_api.errors.assertion_denied")
                    .await?;
                return Ok((StatusCode::FORBIDDEN, Json(json!({"detail":message}))).into_response());
            }
            if let Some(target) = target.and_then(|id| i32::try_from(id).ok()) {
                let assignments = assignment_reads::for_user(connection, target).await?;
                if !assignments.is_empty()
                    && let Some(user) = admin_directory::detail(connection, target).await?
                {
                    let entries: Vec<_> = assignments
                        .into_iter()
                        .map(|assignment| WithUser {
                            assignment,
                            user: &user,
                        })
                        .collect();
                    return Ok(Json(entries).into_response());
                }
            }
            Ok(Json(Vec::<WithUser<'_>>::new()).into_response())
        })
    })
    .await
}
