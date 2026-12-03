//! The browser's ordinary private Document creation route.

use std::io::Write;

use axum::{
    Router,
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::post,
};
use galaris_agent::authorization::lock_manager;
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{Connection, PgPool, Postgres, Transaction, query_scalar};
use galaris_document::{
    conversation_access::DocumentAccess,
    formats::Registry,
    live_events,
    standalone_create::{self as documents, BinaryStarter, Creation, Owner, Rejection},
};
use galaris_http::{ApplicationReads, reject_method};
use galaris_plugin::{
    admin::CatalogueRevocations,
    document_projection::{HostPolicy, Selection, read_for_mutation},
};
use galaris_storage::managed_write::{self, Accepted, Cause, FileMetadata, Prepared};
use galaris_user::access::{AccessIdentity, lock_bound_credential};
use serde_json::{Value, json};

const EDIT: &[&str] = &["DOCUMENT_EDIT"];
const ASSIGN: &str = "DOCUMENT_ASSIGN_ALL_USERS";
const MANAGE_ALL: &str = "AGENT_MANAGE_ALL";
const MAX_BODY_BYTES: usize = 64 * 1024;
const FILE_ROOT: &str = "/data/files";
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
    policy: HostPolicy,
    revocations: CatalogueRevocations,
}

pub(super) fn router(
    api: ApplicationReads,
    writer: PgPool,
    policy: HostPolicy,
    revocations: CatalogueRevocations,
) -> Router {
    Router::new()
        .route("/api/documents", post(create).fallback(reject_method))
        .with_state(Context {
            api,
            writer,
            policy,
            revocations,
        })
}

async fn create(State(ctx): State<Context>, req: Request) -> Response {
    match create_checked(ctx, req).await {
        Ok(body) => {
            let mut response = (StatusCode::CREATED, Json(body)).into_response();
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, no-store"),
            );
            response
        }
        Err(response) => response,
    }
}

async fn create_checked(ctx: Context, req: Request) -> Result<Value, Response> {
    let first = ctx.api.authorize(req.headers(), EDIT).await?;
    let (parts, body) = req.into_parts();
    let bytes = to_bytes(body, MAX_BODY_BYTES).await.map_err(|_| {
        problem(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Document creation body is too large",
        )
    })?;
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|_| invalid("Invalid Document creation body"))?;
    if value
        .as_object()
        .is_some_and(|fields| EDITORIAL_FIELDS.iter().any(|key| fields.contains_key(*key)))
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
    let input = serde_json::from_value::<documents::Request>(value)
        .map_err(|_| invalid("Invalid Document creation body"))?;
    let new = input.creation().map_err(|reason| match reason {
        Rejection::Invalid(detail) => invalid(detail),
        Rejection::Unsupported => format_unavailable(),
    })?;

    let mut tx = ctx.writer.begin().await.map_err(|_| unavailable())?;
    authorize_creation(&mut tx, &ctx.api, &parts.headers, &first, &new).await?;
    if new.format() == "text" {
        let receipt = documents::create(&mut tx, first.user_id, new)
            .await
            .map_err(|_| unavailable())?;
        stage_creation(&mut tx, &receipt.id).await?;
        tx.commit().await.map_err(|_| unavailable())?;
        return Ok(receipt.metadata);
    }

    let maximum = galaris_params::memory_resource_max_bytes(&mut tx)
        .await
        .map_err(|_| unavailable())?;
    let releases = read_for_mutation(&mut tx, &ctx.policy, &ctx.revocations, Selection::All)
        .await
        .map_err(|_| unavailable())?;
    tx.commit().await.map_err(|_| unavailable())?;

    let code = new.format().to_owned();
    let starter = tokio::task::spawn_blocking(move || {
        let registry = Registry::from_supported_releases(
            releases
                .into_iter()
                .map(|release| release.into_iter().map(super::bind).collect())
                .collect(),
        );
        BinaryStarter::from_registry(registry, &code)
    })
    .await
    .map_err(|_| unavailable())?
    .ok_or_else(format_unavailable)?;
    create_signed(ctx, parts.headers, first, new, starter, maximum).await
}

async fn authorize_creation(
    tx: &mut Transaction<'_, Postgres>,
    api: &ApplicationReads,
    headers: &HeaderMap,
    first: &AccessIdentity,
    new: &Creation,
) -> Result<(), Response> {
    DocumentAccess::lock_sharing(tx)
        .await
        .map_err(|_| unavailable())?;
    let actor = first.user_id;
    let role = first.role_id;
    let bound = first.bound_credential();
    let granted = lock_bound_credential(tx, actor, bound)
        .await
        .map_err(|_| unavailable())?
        && lock_grant(tx, actor, role, EDIT[0]).await?;
    let live = api.authorize_context_on(tx, headers, EDIT).await?;
    if !granted
        || actor != live.identity.user_id
        || role != live.identity.role_id
        || bound != live.identity.bound_credential()
    {
        let detail = live
            .message(tx, "authorize_api.errors.assertion_denied")
            .await
            .map_err(|_| unavailable())?;
        return Err(problem(StatusCode::FORBIDDEN, detail));
    }

    if let Some(editor) = new.actor() {
        let Some(manager) = lock_manager(tx, editor).await.map_err(|_| unavailable())? else {
            return Err(problem(StatusCode::NOT_FOUND, "Agent not found"));
        };
        if manager != actor && !lock_grant(tx, actor, role, MANAGE_ALL).await? {
            return Err(problem(StatusCode::NOT_FOUND, "Agent not found"));
        }
    }
    if let Owner::User(owner) = new.owner() {
        let active = query_scalar::<_, i32>(
            "SELECT id FROM public.users WHERE id=$1 AND is_active FOR SHARE",
        )
        .bind(owner)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| unavailable())?;
        if active.is_none() {
            return Err(problem(StatusCode::NOT_FOUND, "User not found"));
        }
        if owner != actor && !lock_grant(tx, actor, role, ASSIGN).await? {
            return Err(problem(StatusCode::FORBIDDEN, "User owner denied"));
        }
    }
    Ok(())
}

async fn stage_creation(
    tx: &mut Transaction<'_, Postgres>,
    document: &str,
) -> Result<(), Response> {
    // Both wakeups are tied to the Document, not the submitter. A delegated
    // creation publishes no identified event to a caller without read access.
    galaris_memory::document_updates::stage_creation_projection(tx, document)
        .await
        .map_err(|_| unavailable())?;
    live_events::queue_update(tx, document)
        .await
        .map_err(|_| unavailable())
}

async fn create_signed(
    ctx: Context,
    headers: HeaderMap,
    first: AccessIdentity,
    new: Creation,
    mut starter: BinaryStarter,
    maximum: u64,
) -> Result<Value, Response> {
    if starter.bytes.len() as u64 > maximum {
        return Err(starter_too_large());
    }
    let bytes = std::mem::take(&mut starter.bytes);
    let source = tokio::task::spawn_blocking(move || {
        let mut staged = tempfile::tempfile_in(FILE_ROOT)?;
        staged.write_all(&bytes)?;
        Ok::<_, std::io::Error>(staged)
    })
    .await
    .map_err(|_| unavailable())?
    .map_err(|_| unavailable())?;
    let source = Prepared::read(source, maximum)
        .await
        .map_err(|fault| match fault {
            managed_write::Fault::TooLarge => starter_too_large(),
            _ => unavailable(),
        })?;
    let title = new.title();
    let name = if matches!(title, "." | "..")
        || title.contains(['/', '\\'])
        || title.chars().any(char::is_control)
    {
        "document-source".into()
    } else {
        title.to_owned()
    };
    let metadata = FileMetadata {
        name,
        media_type: starter.media_type.clone(),
        created_by: Some(first.user_id),
    };
    let outcome = managed_write::publish(
        ctx.writer, FILE_ROOT.into(), source, metadata, move |db, file| {
            Box::pin(async move {
                // Storage owns the outer transaction. The savepoint gives the
                // usual Document writer its policy fence without taking a
                // separate connection or ending the outer commit.
                let mut tx = db.begin().await.map_err(|_| unavailable())?;
                authorize_creation(&mut tx, &ctx.api, &headers, &first, &new).await?;
                let selection = Selection::Digest(&starter.digest);
                let releases = read_for_mutation(&mut tx, &ctx.policy, &ctx.revocations, selection)
                    .await.map_err(|_| unavailable())?;
                if !releases.iter().flatten().any(|item| item.code == new.format()) {
                    return Err(problem(StatusCode::CONFLICT,
                        "The signed Document format is no longer active. Refresh the formats before retrying."));
                }
                let limit = galaris_params::memory_resource_max_bytes(&mut tx)
                    .await.map_err(|_| unavailable())?;
                if file.size > limit {
                    return Err(starter_too_large());
                }
                let receipt = documents::create_binary(&mut tx, first.user_id, new, starter, file)
                    .await.map_err(|_| unavailable())?;
                stage_creation(&mut tx, &receipt.id).await?;
                tx.commit().await.map_err(|_| unavailable())?;
                Ok::<_, Response>(Accepted {
                    value: receipt.metadata,
                    alias: Some(format!("document://{}/content-revisions/1", receipt.id)),
                })
            })
        },
    ).await;
    match outcome {
        Ok(receipt) => Ok(receipt.value),
        Err(failure) => match failure.cause {
            Cause::Rejected(rejection) => Err(rejection),
            Cause::CommitUnknown(_) => Err(problem(
                StatusCode::SERVICE_UNAVAILABLE,
                "Document creation outcome is unknown. Refresh the library before retrying.",
            )),
            Cause::Storage(_) => Err(unavailable()),
        },
    }
}

fn starter_too_large() -> Response {
    problem(
        StatusCode::PAYLOAD_TOO_LARGE,
        "The signed Document starter exceeds the resource quota.",
    )
}

fn format_unavailable() -> Response {
    problem(
        StatusCode::NOT_IMPLEMENTED,
        "The requested Document format or import is unavailable here.",
    )
}

async fn lock_grant(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    role: Option<i32>,
    grant: &str,
) -> Result<bool, Response> {
    lock_effective_privilege(tx, actor, role, grant)
        .await
        .map_err(|_| unavailable())
}

fn invalid(message: &'static str) -> Response {
    problem(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn unavailable() -> Response {
    problem(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Document creation could not be completed",
    )
}

fn problem(status: StatusCode, detail: &'static str) -> Response {
    (status, Json(json!({"detail": detail}))).into_response()
}
