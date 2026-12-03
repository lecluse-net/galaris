//! Native PATCH for the ordinary Text and signed binary editors.

use axum::{
    body::to_bytes,
    extract::{Path, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::{MethodRouter, patch},
};
use galaris_agent::authorization::lock_manager;
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{PgConnection, PgPool, Postgres, Transaction};
use galaris_document::{
    attachments::Reader,
    conversation_access::DocumentAccess,
    live_events,
    standalone_edit::{self as documents, Rejection},
};
use galaris_http::{ApplicationReads, query_fields};
use galaris_plugin::{admin::CatalogueRevocations, document_projection::HostPolicy};
use galaris_storage::legacy_read::native_resource_id;
use galaris_user::access::{AccessIdentity, lock_bound_credential};
use serde_json::{Value, json};

#[path = "document_wasm_edit_http.rs"]
mod document_wasm_edit_http;

const EDIT: &[&str] = &["DOCUMENT_EDIT", "DOCUMENT_ADMIN"];

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
    policy: HostPolicy,
    revocations: CatalogueRevocations,
}

pub(super) fn method(
    api: ApplicationReads,
    writer: PgPool,
    policy: HostPolicy,
    revocations: CatalogueRevocations,
) -> MethodRouter {
    patch(edit).with_state(Context {
        api,
        writer,
        policy,
        revocations,
    })
}

async fn edit(State(ctx): State<Context>, Path(raw): Path<String>, request: Request) -> Response {
    let mut response = match edit_checked(ctx, raw, request).await {
        Ok(body) => Json(body).into_response(),
        Err(response) => response,
    };
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

async fn edit_checked(ctx: Context, raw: String, request: Request) -> Result<Value, Response> {
    let first = ctx.api.authorize(request.headers(), EDIT).await?;
    let document = native_resource_id(&raw).map_err(|_| {
        problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Input should be a valid UUID",
        )
    })?;
    let params = query_fields(request.uri().query());
    let agent = params
        .get("actor_agent_id")
        .map(|raw| {
            raw.parse::<i32>()
                .ok()
                .filter(|value| *value > 0)
                .ok_or_else(|| {
                    problem(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "An active agent identifier is required",
                    )
                })
        })
        .transpose()?;
    let initial_limit = {
        let mut read = ctx.api.pool().acquire().await.map_err(|_| unavailable())?;
        limit(&mut read).await?
    };
    let (parts, body) = request.into_parts();
    // Cover JSON escapes for the quota-sized body and the editor's bounded
    // title and 50 keywords, even when the configured content quota is small.
    let bound = initial_limit.saturating_mul(6).saturating_add(80 * 1024);
    let bytes = to_bytes(body, bound).await.map_err(|_| {
        problem(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Document content exceeds its byte limit",
        )
    })?;
    let raw: Value = serde_json::from_slice(&bytes).map_err(|_| {
        problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Document editor body",
        )
    })?;
    if raw.get("payload").is_some()
        && parts
            .headers
            .get("x-editorial-profile-version")
            .and_then(|value| value.to_str().ok())
            != Some("1")
    {
        return Err(problem(
            StatusCode::CONFLICT,
            "Editorial HTML profile 1 is required. Reload the application and preserve your draft before retrying.",
        ));
    }
    if raw
        .get("payload")
        .and_then(Value::as_object)
        .is_some_and(|payload| payload.contains_key("base64"))
    {
        return document_wasm_edit_http::save(
            ctx,
            parts.headers,
            first,
            document,
            agent,
            raw,
            initial_limit,
        )
        .await;
    }
    if !documents::Request::recognized(&raw) {
        return Err(rejection(Rejection::Unsupported));
    }
    if raw.get("title").is_some_and(Value::is_null) {
        return Err(problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Document title cannot be null",
        ));
    }
    let edit = serde_json::from_value::<documents::Request>(raw)
        .map_err(|_| {
            problem(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Invalid Document Text editor body",
            )
        })?
        .prepare(initial_limit)
        .map_err(rejection)?;

    let mut tx = ctx.writer.begin().await.map_err(|_| unavailable())?;
    let actor = authorize_edit(&mut tx, &ctx.api, &parts.headers, &first, agent).await?;
    let maximum = limit(&mut tx).await?;
    let saved = documents::update(&mut tx, &document, actor, first.user_id, edit, maximum)
        .await
        .map_err(|_| unavailable())?
        .map_err(rejection)?;
    if let Some(version) = saved.update {
        stage_edit(&mut tx, &document, version).await?;
    }
    tx.commit().await.map_err(|_| unavailable())?;
    Ok(saved.metadata)
}

async fn authorize_edit(
    tx: &mut Transaction<'_, Postgres>,
    api: &ApplicationReads,
    headers: &HeaderMap,
    first: &AccessIdentity,
    agent: Option<i32>,
) -> Result<Reader, Response> {
    DocumentAccess::lock_sharing(tx)
        .await
        .map_err(|_| unavailable())?;
    let user = first.user_id;
    let role = first.role_id;
    let credential = first.bound_credential();
    let mut granted = false;
    if lock_bound_credential(tx, user, credential)
        .await
        .map_err(|_| unavailable())?
    {
        for privilege in EDIT {
            if lock_privilege(tx, user, role, privilege).await? {
                granted = true;
                break;
            }
        }
    }
    let live = api.authorize_context_on(tx, headers, EDIT).await?;
    if !granted
        || user != live.identity.user_id
        || role != live.identity.role_id
        || credential != live.identity.bound_credential()
    {
        return Err(problem(StatusCode::FORBIDDEN, "Document access denied"));
    }
    Ok(match agent {
        Some(agent) => {
            let manager = lock_manager(tx, agent).await.map_err(|_| unavailable())?;
            if manager.is_none()
                || manager != Some(user)
                    && !lock_privilege(tx, user, role, "AGENT_MANAGE_ALL").await?
            {
                return Err(problem(StatusCode::NOT_FOUND, "Agent not found"));
            }
            Reader::ManagedAgent(agent)
        }
        None => Reader::Human(user),
    })
}

async fn stage_edit(
    tx: &mut Transaction<'_, Postgres>,
    document: &str,
    version: i32,
) -> Result<(), Response> {
    galaris_memory::document_updates::stage_revision_projection(tx, document, version)
        .await
        .map_err(|_| unavailable())?;
    live_events::queue_update(tx, document)
        .await
        .map_err(|_| unavailable())
}

async fn limit(db: &mut PgConnection) -> Result<usize, Response> {
    galaris_params::memory_resource_max_bytes(db)
        .await
        .map(|maximum| usize::try_from(maximum).unwrap_or(usize::MAX))
        .map_err(|_| unavailable())
}

async fn lock_privilege(
    tx: &mut Transaction<'_, Postgres>,
    user: i32,
    role: Option<i32>,
    privilege: &str,
) -> Result<bool, Response> {
    lock_effective_privilege(tx, user, role, privilege)
        .await
        .map_err(|_| unavailable())
}

fn rejection(rejection: Rejection) -> Response {
    match rejection {
        Rejection::Invalid(reason) => problem(StatusCode::UNPROCESSABLE_ENTITY, reason),
        Rejection::Unsupported => problem(
            StatusCode::NOT_IMPLEMENTED,
            "Only the ordinary Text editor content can be saved here",
        ),
        Rejection::Missing => problem(StatusCode::NOT_FOUND, "Document not found."),
        Rejection::Denied => problem(StatusCode::FORBIDDEN, "Document access denied"),
        Rejection::LockConflict => problem(
            StatusCode::CONFLICT,
            "The document changed while it was being edited; reload and retry.",
        ),
        Rejection::RevisionConflict { expected, current } => problem(
            StatusCode::CONFLICT,
            &format!(
                "Document revision conflict: expected {expected}, current revision is {current}."
            ),
        ),
    }
}

fn unavailable() -> Response {
    problem(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Document autosave could not be completed",
    )
}

fn problem(status: StatusCode, detail: &str) -> Response {
    (status, Json(json!({"detail": detail}))).into_response()
}
