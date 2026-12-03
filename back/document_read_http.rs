//! Stored Document reads, personal folder writes and Dataset compatibility reads.

use axum::{
    Router,
    body::to_bytes,
    extract::{Path, RawQuery, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::{MethodRouter, get, post, put},
};
use galaris_agent::authorization::{managed_for_read, managed_scope_for_read};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{PgPool, Settings};
use galaris_document::sharing_inheritance;
use galaris_document::standalone_library::{self as library, Filters, Rejection};
use galaris_document::standalone_read::{self as documents, Caller, ReadFault};
use galaris_document::standalone_tags;
use galaris_http::{ApplicationReads, query_fields, reject_method};
use galaris_params::memory_resource_max_bytes;
use galaris_storage::legacy_read::native_resource_id;
use galaris_user::access::lock_bound_credential;
use serde_json::json;

const DOCUMENT: &[&str] = &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"];
const DATASET: &[&str] = &[
    "DOCUMENT_ACCESS",
    "DOCUMENT_EDIT",
    "DOCUMENT_ADMIN",
    "DATASET_READ",
    "DATASET_EDIT",
    "DATASET_ADMIN",
];

#[derive(Clone, Copy)]
enum Kind {
    Document,
    Summary,
    DocumentRevision,
    Dataset,
    DatasetRevision,
}

impl Kind {
    fn is_data(self) -> bool {
        matches!(self, Self::Dataset | Self::DatasetRevision)
    }

    fn is_revision(self) -> bool {
        matches!(self, Self::DocumentRevision | Self::DatasetRevision)
    }
}

#[derive(Clone)]
struct TagWriter {
    api: ApplicationReads,
    writer: PgPool,
    database: Settings,
}

pub(super) fn router(api: ApplicationReads, writer: PgPool, database: Settings, edit: MethodRouter) -> Router {
    let detail = get(document).head(reject_method).with_state(api.clone())
        .merge(edit)
        .fallback(reject_method);
    let tag_writer = TagWriter { api: api.clone(), writer, database };
    let tag_methods = get(tags).head(reject_method).with_state(api.clone())
        .merge(post(create_tag).with_state(tag_writer.clone()))
        .fallback(reject_method);
    let tag_rename = put(rename_tag).with_state(tag_writer).fallback(reject_method);
    Router::new()
        .route("/api/documents/library", post(browse).fallback(reject_method))
        .route("/api/documents/tags", tag_methods)
        .route("/api/documents/tags/{id}", tag_rename)
        .route(
            "/api/documents/{id}/summary",
            get(summary).head(reject_method).fallback(reject_method),
        )
        .route(
            "/api/documents/{id}/content-revisions/{revision}",
            get(document_revision)
                .head(reject_method)
                .fallback(reject_method),
        )
        .route(
            "/api/datasets/{id}",
            get(dataset).head(reject_method).fallback(reject_method),
        )
        .route(
            "/api/datasets/{id}/revisions/{revision}",
            get(dataset_revision)
                .head(reject_method)
                .fallback(reject_method),
        )
        .with_state(api)
        .route("/api/documents/{id}", detail)
}

async fn create_tag(State(ctx): State<TagWriter>, request: Request) -> Response {
    tag_write_response(write_tag(ctx, request, None).await)
}

async fn rename_tag(State(ctx): State<TagWriter>, Path(id): Path<String>, request: Request) -> Response {
    tag_write_response(write_tag(ctx, request, Some(id)).await)
}

fn tag_write_response(result: Result<standalone_tags::Tag, Response>) -> Response {
    let mut response = match result {
        Ok(tag) => Json(tag).into_response(),
        Err(response) => response,
    };
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    response
}

enum TagCommand {
    Create(standalone_tags::Create),
    Rename(String, standalone_tags::Rename),
}

async fn write_tag(ctx: TagWriter, request: Request, target: Option<String>) -> Result<standalone_tags::Tag, Response> {
    let error = if target.is_some() { "Document folder rename could not be completed" }
        else { "Document folder creation could not be completed" };
    let unavailable = || detail(StatusCode::INTERNAL_SERVER_ERROR, error);
    fn rejected(rejection: standalone_tags::Rejection) -> Response {
        match rejection {
            standalone_tags::Rejection::MissingTag => detail(StatusCode::NOT_FOUND, "Tag not found"),
            standalone_tags::Rejection::Invalid(message) => detail(StatusCode::UNPROCESSABLE_ENTITY, message),
            standalone_tags::Rejection::UnsupportedIcon => detail(StatusCode::NOT_IMPLEMENTED,
                "Only the built-in folder colors can be set on creation here"),
            standalone_tags::Rejection::UnsupportedRenameChange => detail(StatusCode::NOT_IMPLEMENTED,
                "Renaming here cannot move the folder or change its icon"),
        }
    }
    let first = ctx.api.authorize(request.headers(), DOCUMENT).await?;
    let (parts, body) = request.into_parts();
    let bytes = to_bytes(body, 256 * 1024).await.map_err(|_| {
        detail(StatusCode::PAYLOAD_TOO_LARGE, "Document folder request is too large")
    })?;
    let command = if let Some(target) = target {
        let id = native_resource_id(&target).map_err(|_| rejected(standalone_tags::Rejection::Invalid("Input should be a valid UUID")))?;
        TagCommand::Rename(id, standalone_tags::Rename::from_json(&bytes).map_err(rejected)?)
    } else {
        TagCommand::Create(standalone_tags::Create::from_json(&bytes).map_err(rejected)?)
    };
    let mut tx = ctx.writer.begin().await.map_err(|_| unavailable())?;
    let user = first.user_id;
    let role = first.role_id;
    let credential = first.bound_credential();
    sharing_inheritance::lock_tree(&mut tx, &ctx.database, user).await.map_err(|_| unavailable())?;
    let credential_live = lock_bound_credential(&mut tx, user, credential).await.map_err(|_| unavailable())?;
    let mut held = Vec::new();
    if credential_live {
        for privilege in DOCUMENT {
            if lock_effective_privilege(&mut tx, user, role, privilege).await.map_err(|_| unavailable())? {
                held.push(*privilege);
            }
        }
    }
    let live = ctx.api.authorize_context_on(&mut tx, &parts.headers, DOCUMENT).await?;
    if !credential_live || live.identity.user_id != user || live.identity.role_id != role
        || live.identity.bound_credential() != credential
        || !live.codes.iter().any(|code| held.contains(&code.as_str()))
    {
        return Err(detail(StatusCode::FORBIDDEN, "Document access denied"));
    }
    let tag = match command {
        TagCommand::Create(input) => {
            let tag = standalone_tags::create(&mut tx, &ctx.database, user, input).await
                .map_err(|_| unavailable())?.map_err(rejected)?;
            galaris_memory::document_updates::stage_folder_creation_projection(&mut tx, &tag.id)
                .await.map_err(|_| unavailable())?;
            tag
        }
        TagCommand::Rename(id, input) => {
            let tag = standalone_tags::rename(&mut tx, &ctx.database, user, &id, input).await
                .map_err(|_| unavailable())?.map_err(rejected)?;
            galaris_memory::document_updates::stage_folder_rename_projection(&mut tx, &tag.id)
                .await.map_err(|_| unavailable())?;
            tag
        }
    };
    tx.commit().await.map_err(|_| unavailable())?;
    Ok(tag)
}

async fn tags(State(api): State<ApplicationReads>, headers: HeaderMap) -> Response {
    let mut response = api.authorized_response(&headers, DOCUMENT, |db, verified| {
        Box::pin(async move {
            Ok(Json(standalone_tags::catalogue(db, verified.identity.user_id).await?).into_response())
        })
    }).await;
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    response
}

async fn browse(State(api): State<ApplicationReads>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let mut response = api.authorized_response(&parts.headers, DOCUMENT, move |db, verified| {
        Box::pin(async move {
            let Ok(bytes) = to_bytes(body, 256 * 1024).await else {
                return Ok(detail(StatusCode::PAYLOAD_TOO_LARGE, "Document library body is too large"));
            };
            let filters = match Filters::from_json(&bytes) {
                Ok(filters) => filters,
                Err(message) => return Ok(detail(StatusCode::UNPROCESSABLE_ENTITY, message)),
            };
            let user = verified.identity.user_id;
            let agents = managed_scope_for_read(db, user, &verified.codes).await?;
            Ok(match library::browse(db, user, agents.as_deref(), filters).await? {
                Ok(page) => Json(page).into_response(),
                Err(Rejection::Invalid(message)) => detail(StatusCode::UNPROCESSABLE_ENTITY, message),
                Err(Rejection::MissingTag) => detail(StatusCode::NOT_FOUND, "Tag not found"),
                Err(Rejection::MissingParent) => detail(StatusCode::NOT_FOUND, "Document not found"),
            })
        })
    }).await;
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    response
}

async fn document(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    read(&api, &headers, Kind::Document, id, query).await
}

async fn summary(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    read(&api, &headers, Kind::Summary, id, query).await
}

async fn document_revision(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    Path((id, revision)): Path<(String, String)>,
) -> Response {
    read(&api, &headers, Kind::DocumentRevision, id, Some(revision)).await
}

async fn dataset(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    read(&api, &headers, Kind::Dataset, id, None).await
}

async fn dataset_revision(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    Path((id, revision)): Path<(String, String)>,
) -> Response {
    read(&api, &headers, Kind::DatasetRevision, id, Some(revision)).await
}

async fn read(
    api: &ApplicationReads,
    headers: &HeaderMap,
    kind: Kind,
    id: String,
    extra: Option<String>,
) -> Response {
    let privileges = if kind.is_data() { DATASET } else { DOCUMENT };
    let mut response = api
        .authorized_response(headers, privileges, move |db, verified| {
            Box::pin(async move {
                let id = match native_resource_id(&id) {
                    Ok(id) => id,
                    Err(_) if matches!(kind, Kind::Document | Kind::DocumentRevision) => {
                        let reason = verified
                            .message(db, "authorize_api.errors.assertion_denied")
                            .await?;
                        return Ok(detail(StatusCode::FORBIDDEN, reason));
                    }
                    Err(_) => {
                        return Ok(invalid(
                            "path",
                            if kind.is_data() {
                                "identity"
                            } else {
                                "document_id"
                            },
                            "uuid_parsing",
                            "Input should be a valid UUID",
                        ));
                    }
                };
                let revision = if kind.is_revision() {
                    match extra.as_deref().and_then(|value| value.parse::<i32>().ok()) {
                        Some(number) => number,
                        None => {
                            return Ok(invalid(
                                "path",
                                if kind.is_data() { "number" } else { "revision" },
                                "int_parsing",
                                "Input should be a valid integer",
                            ));
                        }
                    }
                } else {
                    0
                };
                let user = verified.identity.user_id;
                let requested = if matches!(kind, Kind::Document | Kind::Summary) {
                    match requested_agent(extra.as_deref()) {
                        Ok(id) => id,
                        Err(response) => return Ok(response),
                    }
                } else {
                    None
                };
                if let Some(agent) = requested
                    && !managed_for_read(db, agent, user, &verified.codes).await?
                {
                    return Ok(detail(StatusCode::NOT_FOUND, "Agent not found"));
                }
                let managed = if matches!(kind, Kind::Summary) {
                    Some(requested.into_iter().collect())
                } else {
                    managed_scope_for_read(db, user, &verified.codes).await?
                };
                let caller = Caller {
                    user,
                    managed_agents: managed.as_deref(),
                    dataset_admin: verified
                        .codes
                        .iter()
                        .any(|code| matches!(code.as_str(), "DOCUMENT_ADMIN" | "DATASET_ADMIN")),
                };
                let maximum = if kind.is_data() {
                    0
                } else {
                    memory_resource_max_bytes(db).await?
                };
                let maximum = usize::try_from(maximum).unwrap_or(usize::MAX);
                let outcome = match kind {
                    Kind::Document => {
                        documents::document(db, &caller, &id, requested, maximum).await?
                    }
                    Kind::Summary => {
                        documents::summary(db, &caller, &id, requested, maximum).await?
                    }
                    Kind::DocumentRevision => {
                        documents::document_revision(db, &caller, &id, revision, maximum).await?
                    }
                    Kind::Dataset => documents::dataset(db, &caller, &id).await?,
                    Kind::DatasetRevision => {
                        documents::dataset_revision(db, &caller, &id, revision).await?
                    }
                };
                Ok(match outcome {
                    Ok(body) => Json(body).into_response(),
                    Err(ReadFault::Denied) => detail(
                        StatusCode::FORBIDDEN,
                        verified
                            .message(db, "authorize_api.errors.assertion_denied")
                            .await?,
                    ),
                    Err(ReadFault::AgentMissing) => {
                        detail(StatusCode::NOT_FOUND, "Agent not found")
                    }
                    Err(ReadFault::SummaryDenied) => {
                        detail(StatusCode::FORBIDDEN, "Document access denied")
                    }
                    Err(ReadFault::DocumentMissing) => {
                        detail(StatusCode::NOT_FOUND, "Document not found")
                    }
                    Err(ReadFault::RevisionMissing) => detail(
                        StatusCode::NOT_FOUND,
                        "Document content revision not found.",
                    ),
                    Err(ReadFault::DatasetMissing) => {
                        detail(StatusCode::NOT_FOUND, "Dataset not found or unavailable")
                    }
                    Err(ReadFault::DatasetRevisionMissing) => {
                        detail(StatusCode::NOT_FOUND, "Dataset revision not found")
                    }
                    Err(ReadFault::ContentMissing) => {
                        detail(StatusCode::NOT_FOUND, "Document content not available")
                    }
                    Err(ReadFault::ContentChanged) => detail(
                        StatusCode::CONFLICT,
                        "Document content does not match its resource",
                    ),
                    Err(ReadFault::Unsupported) => detail(
                        StatusCode::NOT_IMPLEMENTED,
                        "Document content requires its storage provider",
                    ),
                    Err(ReadFault::TooLarge) => detail(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        &format!("Document exceeds the configured {maximum}-byte resource quota"),
                    ),
                })
            })
        })
        .await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

fn requested_agent(query: Option<&str>) -> Result<Option<i32>, Response> {
    let fields = query_fields(query);
    fields
        .get("agent_id")
        .map(|value| {
            value
                .trim()
                .parse::<i32>()
                .ok()
                .filter(|value| *value > 0)
                .ok_or_else(|| {
                    invalid(
                        "query",
                        "agent_id",
                        "greater_than",
                        "An active agent identifier is required",
                    )
                })
        })
        .transpose()
}

fn invalid(where_: &str, field: &str, kind: &str, message: &str) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail":[{"loc":[where_,field],"type":kind,"msg":message}]})),
    )
        .into_response()
}

fn detail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"detail":message}))).into_response()
}
