//! Standalone routes used by the Document sharing panel.

use std::{future::Future, pin::Pin};

use axum::{
    Router,
    body::to_bytes,
    extract::{Path, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::{get, put},
};
use galaris_agent::{authorization::managed_scope_for_read, sharing_directory};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{Error, PgConnection, PgPool, Settings};
use galaris_document::standalone_sharing::{self as documents, Caller, Rejection};
use galaris_http::{ApplicationReads, reject_method};
use galaris_share::runtime::{Collaborator, Update};
use galaris_storage::legacy_read::native_resource_id;
use galaris_user::access::lock_bound_credential;
use serde_json::json;

const READ: &[&str] = &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"];
const EDIT: &[&str] = &["DOCUMENT_EDIT", "DOCUMENT_ADMIN"];
const MANAGE_ALL: &str = "AGENT_MANAGE_ALL";
const ADMIN: &str = "DOCUMENT_ADMIN";

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
    database: Settings,
}

pub(super) fn router(api: ApplicationReads, writer: PgPool, database: Settings) -> Router {
    Router::new()
        .route(
            "/api/documents/{id}/sharing",
            get(sharing).head(reject_method).fallback(reject_method),
        )
        .route(
            "/api/documents/{id}/sharing-level",
            put(replace).fallback(reject_method),
        )
        .with_state(Context {
            api,
            writer,
            database,
        })
}

async fn sharing(
    State(ctx): State<Context>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    no_cache(
        ctx.api
            .authorized_response(&headers, READ, |db, verified| {
                Box::pin(async move {
                    let id = match resource_id(&raw) {
                        Ok(id) => id,
                        Err(error) => return Ok(error),
                    };
                    let user = verified.identity.user_id;
                    let agents = managed_scope_for_read(db, user, &verified.codes).await?;
                    let caller = Caller {
                        user,
                        agents: agents.as_deref(),
                        document_admin: has(&verified.codes, ADMIN),
                    };
                    let Some(view) = documents::read(db, &id, &caller).await? else {
                        return Ok(problem(Rejection::Missing));
                    };
                    let roster = directory(db).await?;
                    Ok(Json(view.state(&roster)).into_response())
                })
            })
            .await,
    )
}

async fn replace(
    State(ctx): State<Context>,
    Path(raw): Path<String>,
    request: Request,
) -> Response {
    no_cache(match replace_checked(ctx, raw, request).await {
        Ok(response) | Err(response) => response,
    })
}

async fn replace_checked(
    ctx: Context,
    raw: String,
    request: Request,
) -> Result<Response, Response> {
    let first = ctx.api.authorize(request.headers(), EDIT).await?;
    let id = resource_id(&raw)?;
    let (parts, entity) = request.into_parts();
    let bytes = to_bytes(entity, 2 * 1024 * 1024).await.map_err(|_| {
        error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Sharing request is too large",
        )
    })?;
    let update: Update = serde_json::from_slice(&bytes).map_err(|_| {
        error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Document sharing request",
        )
    })?;

    let mut tx = ctx.writer.begin().await.map_err(|_| unavailable())?;
    documents::lock_mutation(&mut tx, &ctx.database)
        .await
        .map_err(|_| unavailable())?;
    let user = first.user_id;
    let role = first.role_id;
    let credential = first.bound_credential();
    if !lock_bound_credential(&mut tx, user, credential)
        .await
        .map_err(|_| unavailable())?
    {
        return Err(problem(Rejection::Forbidden));
    }
    let admin = lock_effective_privilege(&mut tx, user, role, ADMIN)
        .await
        .map_err(|_| unavailable())?;
    let edit = lock_effective_privilege(&mut tx, user, role, "DOCUMENT_EDIT")
        .await
        .map_err(|_| unavailable())?;
    let manages_all = lock_effective_privilege(&mut tx, user, role, MANAGE_ALL)
        .await
        .map_err(|_| unavailable())?;
    let live = ctx
        .api
        .authorize_context_on(&mut tx, &parts.headers, EDIT)
        .await?;
    if !(admin || edit)
        || user != live.identity.user_id
        || role != live.identity.role_id
        || credential != live.identity.bound_credential()
    {
        return Err(problem(Rejection::Forbidden));
    }
    let mut codes = live.codes;
    // A role added while this request waited cannot lend a privilege whose
    // actual grant was not locked through commit by this invocation.
    if !manages_all {
        codes.retain(|code| code != MANAGE_ALL);
    }
    let agents = managed_scope_for_read(&mut tx, user, &codes)
        .await
        .map_err(|_| unavailable())?;
    let caller = Caller {
        user,
        agents: agents.as_deref(),
        document_admin: admin && has(&codes, ADMIN),
    };
    let saved = documents::replace(&mut tx, &ctx.database, &id, &caller, update, directory)
        .await
        .map_err(|_| unavailable())?
        .map_err(problem)?;
    galaris_memory::document_updates::stage_revision_projection(&mut tx, &id, saved.lock_version)
        .await
        .map_err(|_| unavailable())?;
    tx.commit().await.map_err(|_| unavailable())?;
    Ok(match saved.state {
        Some(state) => Json(state).into_response(),
        None => problem(Rejection::Missing),
    })
}

fn directory(
    db: &mut PgConnection,
) -> Pin<Box<dyn Future<Output = Result<Vec<Collaborator>, Error>> + Send + '_>> {
    Box::pin(async move {
        sharing_directory::collaborators(db)
            .await?
            .into_iter()
            .map(|value| {
                serde_json::from_value(value)
                    .map_err(|_| Error::Protocol("Invalid sharing principal directory".into()))
            })
            .collect()
    })
}

fn resource_id(raw: &str) -> Result<String, Response> {
    native_resource_id(raw).map_err(|_| {
        error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Input should be a valid UUID",
        )
    })
}

fn has(codes: &[String], required: &str) -> bool {
    codes.iter().any(|code| code == required)
}

fn no_cache(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

fn problem(fault: Rejection) -> Response {
    match fault {
        Rejection::Missing => error(StatusCode::NOT_FOUND, "Document not found"),
        Rejection::Forbidden => error(StatusCode::FORBIDDEN, "Only the owner can manage sharing"),
        Rejection::Conflict => error(
            StatusCode::CONFLICT,
            "Document sharing changed; reload and retry",
        ),
        Rejection::PrincipalMissing => error(StatusCode::NOT_FOUND, "Collaborator not found"),
        Rejection::Invalid(detail) => error(StatusCode::UNPROCESSABLE_ENTITY, detail),
    }
}

fn unavailable() -> Response {
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Document sharing could not be completed",
    )
}

fn error(status: StatusCode, detail: &str) -> Response {
    (status, Json(json!({"detail":detail}))).into_response()
}
