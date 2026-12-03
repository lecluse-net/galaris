//! Standalone Agent editor creation using the selected human role.

use axum::{
    Router,
    body::to_bytes,
    extract::{Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::post,
};
use galaris_agent::{
    creation::{self, Actor, Draft, Rejection},
    defaults::Initializer,
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::PgPool;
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
    initialize: Initializer,
}

pub fn router(api: ApplicationReads, writer: PgPool, initialize: Initializer) -> Router {
    secure_routes(
        Router::new()
            .route("/api/agents", post(create))
            .with_state(Context {
                api,
                writer,
                initialize,
            }),
    )
}

async fn create(State(context): State<Context>, req: Request) -> Response {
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
    // Sharing and activation transactions take this fence before account
    // row locks. Do not deadlock the permission recheck against activation.
    if creation::lock_sharing(&mut tx).await.is_err() {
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
    match creation::create(&mut tx, Actor { user, global }, draft, context.initialize).await {
        Ok(created) => {
            if tx.commit().await.is_err() {
                return internal();
            }
            // The profile is durable. Record that creation without claiming
            // that an external Console observer has provisioned anything.
            eprintln!(
                "Native Agent profile created (agent_id={}): Console provisioning not requested",
                created.id
            );
            (StatusCode::CREATED, Json(created.presentation)).into_response()
        }
        Err(Rejection::ManagerScope) => detail(
            StatusCode::FORBIDDEN,
            "Only a global Agent manager can assign another human manager.",
        ),
        Err(Rejection::Invalid(key)) => match caller.message(&mut tx, key).await {
            Ok(message) => detail(StatusCode::BAD_REQUEST, message),
            Err(_) => internal(),
        },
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
        Err(Rejection::Unsupported) => detail(
            StatusCode::BAD_REQUEST,
            "Native Agent creation requires the internal Harness and no initial team memberships.",
        ),
        Err(Rejection::Projection(stage)) => {
            eprintln!("Native Agent creation projection failed: {stage}");
            internal()
        }
        Err(Rejection::Database(error)) => {
            let code = error.as_database_error().and_then(|error| error.code());
            eprintln!(
                "Native Agent creation failed (SQLSTATE {})",
                code.as_deref().unwrap_or("unknown")
            );
            internal()
        }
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
