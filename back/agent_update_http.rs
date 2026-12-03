//! Standalone Agent profile edits, separate from Harness and team routes.

use axum::{
    Router,
    body::to_bytes,
    extract::{Path, Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::put,
};
use galaris_agent::{
    creation::Actor,
    defaults::Initializer,
    management_update::{self, Draft, ManagerProjection, Rejection},
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{PgConnection, PgPool, Settings};
use galaris_http::{ApplicationReads, AuthorizedRead, secure_routes};
use serde_json::{Value, json};

const EDIT: &[&str] = &["AGENT_EDIT"];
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
    project: Initializer,
    settings: Settings,
    project_manager: ManagerProjection,
}

pub fn router(
    api: ApplicationReads,
    writer: PgPool,
    project: Initializer,
    settings: Settings,
    project_manager: ManagerProjection,
) -> Router {
    secure_routes(
        Router::new()
            .route("/api/agents/{id}", put(update))
            .with_state(Context {
                api,
                writer,
                project,
                settings,
                project_manager,
            }),
    )
}

async fn update(State(context): State<Context>, Path(raw): Path<String>, req: Request) -> Response {
    if let Err(denial) = context.api.authorize(req.headers(), EDIT).await {
        return denial;
    }
    let (parts, bytes) = req.into_parts();
    let multipart = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("multipart/form-data"));
    let require_profile = parts
        .headers
        .get("x-editorial-profile-version")
        .is_none_or(|value| value != "1");
    if multipart && require_profile {
        return editorial_conflict();
    }
    let bytes = match to_bytes(bytes, MAX_BODY_BYTES).await {
        Ok(bytes) => bytes,
        Err(_) => return detail(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large"),
    };
    let body: Value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(_) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({"detail":[{
                    "loc":["body"],"type":"json_invalid","msg":"Invalid JSON request body"
                }]})),
            )
                .into_response();
        }
    };
    if require_profile
        && body.as_object().is_some_and(|object| {
            EDITORIAL_FIELDS
                .iter()
                .any(|field| object.contains_key(*field))
        })
    {
        return editorial_conflict();
    }
    let draft = match Draft::parse(&body) {
        Ok(draft) => draft,
        Err(error) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({"detail":[error]})),
            )
                .into_response();
        }
    };
    let Ok(mut tx) = context.writer.begin().await else {
        return internal();
    };
    if draft.lock_sharing(&mut tx).await.is_err() {
        return internal();
    }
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
        Ok(false) => return detail(StatusCode::FORBIDDEN, "AGENT_EDIT is required"),
        Err(_) => return internal(),
    }
    let global = match lock_effective_privilege(&mut tx, user, role, "AGENT_MANAGE_ALL").await {
        Ok(global) => global,
        Err(_) => return internal(),
    };
    // These are static catalogue endpoints. They do not refer to an Agent
    // and PUT does not turn them into a profile-management surface.
    if matches!(
        raw.as_str(),
        "titles" | "groups" | "drivers" | "managers" | "avatar-generation"
    ) {
        return galaris_http::reject_method().await;
    }
    let Ok(id) = raw.trim().parse::<i64>() else {
        return localized(
            &caller,
            &mut tx,
            StatusCode::FORBIDDEN,
            "authorize_api.errors.assertion_denied",
        )
        .await;
    };
    match management_update::update(
        &mut tx,
        Actor { user, global },
        id,
        draft,
        context.project,
        &context.settings,
        context.project_manager,
        |db, agent| {
            Box::pin(galaris_harnesses::selection_write::lock_pending_codex(
                db, agent,
            ))
        },
    )
    .await
    {
        Ok(updated) => match tx.commit().await {
            Ok(()) => Json(updated).into_response(),
            Err(_) => internal(),
        },
        Err(Rejection::NotManaged) => {
            localized(
                &caller,
                &mut tx,
                StatusCode::FORBIDDEN,
                "authorize_api.errors.assertion_denied",
            )
            .await
        }
        Err(Rejection::NotFound) => {
            localized(
                &caller,
                &mut tx,
                StatusCode::NOT_FOUND,
                "agent_api.errors.agent_not_found",
            )
            .await
        }
        Err(Rejection::Invalid(key)) => {
            localized(&caller, &mut tx, StatusCode::BAD_REQUEST, key).await
        }
        Err(Rejection::ManagerScope) => detail(
            StatusCode::FORBIDDEN,
            "Only a global Agent manager can assign another human manager.",
        ),
        Err(Rejection::ManagerBusy) => detail(
            StatusCode::CONFLICT,
            "The Agent is busy. Retry the manager transfer.",
        ),
        Err(Rejection::MissingProfile(id)) => {
            match caller
                .message(&mut tx, "llm_api.errors.profile_not_found")
                .await
            {
                Ok(message) => detail(
                    StatusCode::BAD_REQUEST,
                    &message.replace("${profile_id}", &id.to_string()),
                ),
                Err(_) => internal(),
            }
        }
        Err(Rejection::InvalidVoiceResource(message)) => detail(StatusCode::BAD_REQUEST, &message),
        Err(Rejection::OtherDriver) => detail(
            StatusCode::BAD_REQUEST,
            "Native Agent editing requires an existing internal Harness.",
        ),
        Err(Rejection::DriverChange) => detail(
            StatusCode::BAD_REQUEST,
            "Harness selection cannot be changed through the Agent API; use /harnesses/agents/{id} so the previous runtime is destroyed first.",
        ),
        Err(Rejection::Teams) => detail(
            StatusCode::BAD_REQUEST,
            "Team membership cannot be changed through native Agent editing.",
        ),
        Err(Rejection::Projection(stage)) => {
            eprintln!("Native Agent update projection failed: {stage}");
            internal()
        }
        Err(Rejection::Database(error)) => {
            let code = error.as_database_error().and_then(|error| error.code());
            eprintln!(
                "Native Agent update failed (SQLSTATE {})",
                code.as_deref().unwrap_or("unknown")
            );
            internal()
        }
    }
}

async fn localized(
    caller: &AuthorizedRead,
    connection: &mut PgConnection,
    status: StatusCode,
    key: &'static str,
) -> Response {
    match caller.message(connection, key).await {
        Ok(message) => detail(status, message),
        Err(_) => internal(),
    }
}

fn editorial_conflict() -> Response {
    detail(
        StatusCode::CONFLICT,
        "Editorial HTML profile 1 is required. Reload the application and preserve your draft before retrying.",
    )
}

fn detail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"detail":message}))).into_response()
}

fn internal() -> Response {
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}
