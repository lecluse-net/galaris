//! Standalone binding for public Task admission and its commit boundary.

use axum::{
    Router,
    body::to_bytes,
    extract::{Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::post,
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{Error, PgPool};
use galaris_http::{ApplicationReads, AuthorizedRead, secure_routes};
use galaris_task::http_create::{self, Actor, Draft, Invalid, Rejection};
use serde_json::{Value, json};

const EDIT: &[&str] = &["TASK_EDIT"];
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
const EDITORIAL_FIELDS: &[&str] = &[
    "personality",
    "job_description",
    "objective",
    "description",
    "tracking_content",
    "payload",
    "content",
];

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
}

pub fn router(api: ApplicationReads, writer: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route("/api/tasks", post(create))
            .with_state(Context { api, writer }),
    )
}

async fn create(State(context): State<Context>, req: Request) -> Response {
    if let Err(denial) = context.api.authorize(req.headers(), EDIT).await {
        return denial;
    }
    let (parts, body) = req.into_parts();
    let body = match to_bytes(body, MAX_BODY_BYTES).await {
        Ok(body) => body,
        Err(_) => return detail(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large"),
    };
    let body: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => {
            return invalid(Invalid {
                field: None,
                kind: "json_invalid",
                message: "Invalid JSON request body".into(),
            });
        }
    };
    let multipart = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("multipart/form-data"));
    if (multipart
        || body.as_object().is_some_and(|object| {
            EDITORIAL_FIELDS
                .iter()
                .any(|field| object.contains_key(*field))
        }))
        && parts
            .headers
            .get("x-editorial-profile-version")
            .is_none_or(|value| value != "1")
    {
        return detail(
            StatusCode::CONFLICT,
            "Editorial HTML profile 1 is required. Reload the application and preserve your draft before retrying.",
        );
    }
    let draft = match Draft::parse(&body) {
        Ok(draft) => draft,
        Err(error) => return invalid(error),
    };

    let mut transaction = match context.writer.begin().await {
        Ok(transaction) => transaction,
        Err(error) => return database_error(error),
    };
    let identity = match context
        .api
        .authorize_on(&mut transaction, &parts.headers, EDIT)
        .await
    {
        Ok(identity) => identity,
        Err(denial) => return denial,
    };
    let (user, role) = (identity.user_id, identity.role_id);
    match lock_effective_privilege(&mut transaction, user, role, EDIT[0]).await {
        Ok(true) => {}
        Ok(false) => return detail(StatusCode::FORBIDDEN, "TASK_EDIT is required"),
        Err(error) => return database_error(error),
    }
    let global =
        match lock_effective_privilege(&mut transaction, user, role, "AGENT_MANAGE_ALL").await {
            Ok(global) => global,
            Err(error) => return database_error(error),
        };
    match http_create::create(&mut transaction, Actor { user, global }, draft).await {
        Ok(value) => match transaction.commit().await {
            Ok(()) => (StatusCode::CREATED, Json(value)).into_response(),
            Err(error) => database_error(error),
        },
        Err(error @ (Rejection::NotFound | Rejection::PeerForbidden)) => {
            let (status, key) = match error {
                Rejection::NotFound => (StatusCode::NOT_FOUND, "task_api.errors.not_found"),
                Rejection::PeerForbidden => (
                    StatusCode::FORBIDDEN,
                    "agent_dialogue.galaris_peer_forbidden",
                ),
                _ => unreachable!(),
            };
            localized(
                status,
                key,
                AuthorizedRead {
                    identity,
                    codes: Vec::new(),
                },
                &mut transaction,
            )
            .await
        }
        Err(Rejection::Invalid(error)) => invalid(error),
        Err(Rejection::Database(error)) => database_error(error),
    }
}

async fn localized(
    status: StatusCode,
    key: &'static str,
    caller: AuthorizedRead,
    db: &mut galaris_database::PgConnection,
) -> Response {
    match caller.message(db, key).await {
        Ok(message) => detail(status, message),
        Err(error) => database_error(error),
    }
}

fn invalid(error: Invalid) -> Response {
    let loc = match error.field {
        Some(field) => json!(["body", field]),
        None => json!(["body"]),
    };
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail": [{"loc": loc, "type": error.kind, "msg": error.message}]})),
    )
        .into_response()
}

fn detail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"detail":message}))).into_response()
}

fn database_error(error: Error) -> Response {
    if error
        .as_database_error()
        .and_then(|error| error.code())
        .as_deref()
        == Some("22021")
    {
        return invalid(Invalid {
            field: None,
            kind: "value_error",
            message: "Unsupported character in Task data".into(),
        });
    }
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}
