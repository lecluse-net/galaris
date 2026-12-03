//! Document attachments backed by the native Document and Storage owners.

use std::{
    io::SeekFrom,
    sync::Arc,
    time::Duration,
};

use axum::{
    Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, FromRequest, Multipart, Path, Request as HttpRequest, State},
    http::{HeaderMap, HeaderValue, StatusCode, Uri, Version, header},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_agent::authorization::managed_for_read;
use galaris_authorize::role_privileges::effective_codes;
use galaris_database::{Error, PgConnection, PgPool, query, query_scalar};
use galaris_document::attachment_media::{ContentError, MimeCatalogue, RasterError};
use galaris_document::attachment_upload::{self, Rejection as UploadRejection};
use galaris_document::attachments::{self, Attachment, List, Read, Reader};
use galaris_document::live_events;
use galaris_http::{ApplicationReads, query_fields, reject_method};
use galaris_plugin::{
    admin::CatalogueRevocations,
    document_projection::HostPolicy,
    preview_projection::{self, Preview},
};
use galaris_storage::legacy_read::native_resource_id;
use galaris_storage::managed_write::{self, Accepted, Cause, FileMetadata, Prepared};
use http_body_util::Limited;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::io::ReaderStream;

use super::signed_file_browser_http::{quoted, range};

const PRIVILEGES: &[&str] = &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"];
const EDIT: &[&str] = &["DOCUMENT_EDIT"];
const FILE_ROOT: &str = "/data/files";
const MULTIPART_FRAMING: u64 = 128 * 1024;

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
    mime: Arc<MimeCatalogue>,
    policy: HostPolicy,
    revocations: CatalogueRevocations,
}

pub(super) fn router(
    api: ApplicationReads,
    writer: PgPool,
    policy: HostPolicy,
    revocations: CatalogueRevocations,
) -> Result<Router, String> {
    let mime = Arc::new(MimeCatalogue::from_distribution()?);
    Ok(Router::new()
        .route(
            "/api/documents/{doc}/attachments",
            get(list)
                .post(upload)
                .head(reject_method)
                .fallback(reject_method)
                .layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/api/documents/{doc}/attachments/{file}",
            get(content).head(reject_method).fallback(reject_method),
        )
        .route(
            "/api/documents/{doc}/attachments/{file}/info",
            get(info).head(reject_method).fallback(reject_method),
        )
        .with_state(Context {
            api,
            writer,
            mime,
            policy,
            revocations,
        }))
}

struct Request {
    document: String,
    attachment: String,
    agent: Option<i32>,
    preview: bool,
}

fn invalid(field: &str, target: &str, kind: &str, message: &str) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail":[{
            "loc":[target,field], "type":kind, "msg":message,
        }]})),
    )
        .into_response()
}

fn document_id(id: &str) -> Result<String, Response> {
    native_resource_id(id)
        .map_err(|_| invalid("document_id", "path", "uuid_parsing", "Invalid UUID"))
}

fn requested_agent(value: Option<&String>, field: &str) -> Result<Option<i32>, Response> {
    value
        .map(|value| {
            value
                .trim()
                .parse::<i32>()
                .ok()
                .filter(|value| *value > 0)
                .ok_or_else(|| {
                    invalid(
                        field,
                        "query",
                        "int_parsing",
                        "An active agent identifier is required",
                    )
                })
        })
        .transpose()
}

async fn reader(
    db: &mut PgConnection,
    agent: Option<i32>,
    user: i32,
    grants: &[String],
) -> Result<Option<Reader>, Error> {
    if let Some(agent) = agent {
        return managed_for_read(db, agent, user, grants)
            .await
            .map(|managed| managed.then_some(Reader::ManagedAgent(agent)));
    }
    Ok(Some(Reader::Human(user)))
}

impl Request {
    fn parse(doc: &str, file: &str, uri: &Uri, content: bool) -> Result<Self, Response> {
        let document = document_id(doc)?;
        let attachment = native_resource_id(file)
            .map_err(|_| invalid("attachment_id", "path", "uuid_parsing", "Invalid UUID"))?;
        let fields = query_fields(uri.query());
        let agent = requested_agent(fields.get("agent_id"), "agent_id")?;
        let preview = if content {
            match fields
                .get("preview")
                .map(|value| value.to_ascii_lowercase())
            {
                None => false,
                Some(value) => match value.as_str() {
                    "false" | "no" | "off" | "0" | "f" | "n" => false,
                    "true" | "yes" | "on" | "1" | "t" | "y" => true,
                    _ => {
                        return Err(invalid(
                            "preview",
                            "query",
                            "bool_parsing",
                            "Invalid boolean",
                        ));
                    }
                },
            }
        } else {
            false
        };
        Ok(Self {
            document,
            attachment,
            agent,
            preview,
        })
    }
}

struct Readable {
    attachment: Attachment,
    converter: Option<Preview>,
}

async fn selected(
    context: &Context,
    headers: &HeaderMap,
    request: &Request,
) -> Result<Readable, Response> {
    let mut snapshot = context
        .api
        .pool()
        .begin()
        .await
        .map_err(|_| unavailable())?;
    query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *snapshot)
        .await
        .map_err(|_| unavailable())?;
    let identity = context
        .api
        .authorize_on(&mut snapshot, headers, PRIVILEGES)
        .await?;
    let subject = if let Some(agent) = request.agent {
        let grants = effective_codes(&mut snapshot, identity.user_id, identity.role_id)
            .await
            .map_err(|_| unavailable())?;
        reader(&mut snapshot, Some(agent), identity.user_id, &grants)
            .await
            .map_err(|_| unavailable())?
            .ok_or_else(agent_missing)?
    } else {
        Reader::Human(identity.user_id)
    };
    let attachment = match attachments::resolve(
        &mut snapshot,
        subject,
        &request.document,
        &request.attachment,
    )
    .await
    .map_err(|_| unavailable())?
    {
        Read::Found(attachment) => attachment,
        Read::DocumentNotFound => return Err(problem(StatusCode::NOT_FOUND, "Document not found")),
        Read::Forbidden => return Err(problem(StatusCode::FORBIDDEN, "Document access denied")),
        Read::AttachmentNotFound => return Err(missing()),
    };
    let converter = if request.preview {
        preview_projection::read(
            &mut snapshot,
            &context.policy,
            &context.revocations,
            None,
            Some(&attachment.metadata.name),
        )
        .await
        .map_err(|_| unavailable())?
        .into_iter()
        .next()
    } else {
        None
    };
    snapshot.commit().await.map_err(|_| unavailable())?;
    Ok(Readable {
        attachment,
        converter,
    })
}

impl Readable {
    fn converter_key(&self) -> Option<(&str, &str)> {
        self.converter
            .as_ref()
            .map(|preview| (preview.code.as_str(), preview.digest.as_str()))
    }

    async fn recheck(
        &self,
        context: &Context,
        headers: &HeaderMap,
        request: &Request,
    ) -> Result<(), Response> {
        let current = selected(context, headers, request).await?;
        if current.attachment != self.attachment || current.converter_key() != self.converter_key()
        {
            return Err(missing());
        }
        Ok(())
    }
}

fn problem(status: StatusCode, detail: &'static str) -> Response {
    (status, Json(json!({"detail":detail}))).into_response()
}

fn missing() -> Response {
    problem(StatusCode::NOT_FOUND, "Document attachment not found.")
}

fn agent_missing() -> Response {
    problem(StatusCode::NOT_FOUND, "Agent not found")
}

fn unavailable() -> Response {
    problem(
        StatusCode::SERVICE_UNAVAILABLE,
        "Document attachment is unavailable",
    )
}

fn file_error(error: std::io::Error) -> Response {
    if error.kind() == std::io::ErrorKind::NotFound {
        missing()
    } else {
        unavailable()
    }
}

async fn list(
    State(context): State<Context>,
    headers: HeaderMap,
    Path(doc): Path<String>,
    uri: Uri,
) -> Response {
    context
        .api
        .authorized_response(&headers, PRIVILEGES, move |db, caller| {
            Box::pin(async move {
                let document = match document_id(&doc) {
                    Ok(id) => id,
                    Err(response) => return Ok(response),
                };
                let agent = match requested_agent(query_fields(uri.query()).get("agent_id"), "agent_id") {
                    Ok(agent) => agent,
                    Err(response) => return Ok(response),
                };
                let Some(subject) =
                    reader(db, agent, caller.identity.user_id, &caller.codes).await?
                else {
                    return Ok(agent_missing());
                };
                Ok(match attachments::list(db, subject, &document).await? {
                    List::Found(entries) => Json(entries).into_response(),
                    List::DocumentNotFound => problem(StatusCode::NOT_FOUND, "Document not found"),
                    List::Forbidden => problem(StatusCode::FORBIDDEN, "Document access denied"),
                })
            })
        })
        .await
}

async fn upload(
    State(context): State<Context>,
    Path(doc): Path<String>,
    request: HttpRequest,
) -> Response {
    let version = request.version();
    match upload_checked(context, &doc, request).await {
        Ok(metadata) => (StatusCode::CREATED, Json(metadata)).into_response(),
        Err(mut denial) => {
            // Early validation/authorization must not leave an unread HTTP/1
            // upload on a reusable connection.
            if matches!(version, Version::HTTP_10 | Version::HTTP_11) {
                denial.headers_mut().insert(header::CONNECTION, HeaderValue::from_static("close"));
            }
            denial
        }
    }
}

async fn upload_reader(
    api: &ApplicationReads,
    db: &mut PgConnection,
    headers: &HeaderMap,
    agent: Option<i32>,
) -> Result<(i32, Reader), Response> {
    let identity = api.authorize_on(db, headers, EDIT).await?;
    let grants = if agent.is_some() {
        effective_codes(db, identity.user_id, identity.role_id)
            .await
            .map_err(|_| unavailable())?
    } else {
        Vec::new()
    };
    let subject = reader(db, agent, identity.user_id, &grants)
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(agent_missing)?;
    Ok((identity.user_id, subject))
}

async fn upload_checked(
    context: Context,
    doc: &str,
    request: HttpRequest,
) -> Result<attachments::Metadata, Response> {
    let headers = request.headers().clone();
    let mut snapshot = context.api.pool().begin().await.map_err(|_| unavailable())?;
    query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *snapshot)
        .await
        .map_err(|_| unavailable())?;
    context.api.authorize_on(&mut snapshot, &headers, EDIT).await?;
    let document = document_id(doc)?;
    let fields = query_fields(request.uri().query());
    let agent = requested_agent(fields.get("actor_agent_id"), "actor_agent_id")?;
    let (user, subject) = upload_reader(&context.api, &mut snapshot, &headers, agent).await?;
    attachment_upload::preflight(&mut snapshot, subject, &document)
        .await
        .map_err(upload_rejection)?;
    let maximum = galaris_params::memory_resource_max_bytes(&mut snapshot)
        .await
        .map_err(|_| unavailable())?;
    snapshot.commit().await.map_err(|_| unavailable())?;

    let form = read_upload_form(request, maximum).await?;
    let name = match safe_file_name(&form.name) {
        Some(name) => name,
        None => query_scalar("SELECT gen_random_uuid()::text")
            .fetch_one(context.api.pool())
            .await
            .map_err(|_| unavailable())?,
    };
    let source = form.file.into_std().await;
    let for_validation = name.clone();
    let (source, media_type) = tokio::task::spawn_blocking(move || {
        let mut reader = std::io::BufReader::new(source);
        let media = context.mime.attachment_type(&mut reader, &for_validation, form.content_type.as_deref())?;
        Ok::<_, ContentError>((reader.into_inner(), media))
    })
    .await
    .map_err(|_| unavailable())?
    .map_err(upload_media_rejection)?;
    let source = Prepared::read(source, maximum)
        .await
        .map_err(|error| match error {
            managed_write::Fault::TooLarge => quota(maximum),
            _ => unavailable(),
        })?;
    let metadata = FileMetadata {
        name: name.clone(),
        media_type: media_type.clone(),
        created_by: Some(user),
    };
    let api = context.api;
    let outcome = managed_write::publish(
        context.writer,
        FILE_ROOT.into(),
        source,
        metadata,
        move |db, file| {
            Box::pin(async move {
                let locked = attachment_upload::lock(db, &document)
                    .await
                    .map_err(upload_rejection)?;
                let (actor_user, subject) = upload_reader(&api, db, &headers, agent).await?;
                if user != actor_user {
                    return Err(problem(StatusCode::FORBIDDEN, "Document edit access denied."));
                }
                let limit = galaris_params::memory_resource_max_bytes(db)
                    .await
                    .map_err(|_| unavailable())?;
                if file.size > limit {
                    return Err(quota(limit));
                }
                let updated = attachment_upload::append(
                    db, locked, subject, actor_user, file, name, media_type,
                )
                .await
                .map_err(upload_rejection)?;
                galaris_memory::document_updates::stage_attachment_projection(db, &document, &file.id)
                    .await
                    .map_err(|_| unavailable())?;
                galaris_goal::document_updates::stage_tracking_change(db, &document, actor_user)
                    .await
                    .map_err(|_| unavailable())?;
                live_events::queue_update(db, &document).await.map_err(|_| unavailable())?;
                Ok::<_, Response>(Accepted {
                    value: updated.metadata,
                    alias: Some(updated.alias),
                })
            })
        },
    )
    .await;
    match outcome {
        Ok(receipt) => Ok(receipt.value),
        Err(failure) => match failure.cause {
            Cause::Rejected(rejection) => Err(rejection),
            Cause::CommitUnknown(_) => Err(problem(
                StatusCode::SERVICE_UNAVAILABLE,
                "Attachment publication outcome is unknown. Refresh the document before retrying.",
            )),
            Cause::Storage(_) => Err(unavailable()),
        },
    }
}

struct UploadForm {
    name: String,
    content_type: Option<String>,
    file: tokio::fs::File,
}

async fn read_upload_form(request: HttpRequest, maximum: u64) -> Result<UploadForm, Response> {
    if !request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.split(';').next().is_some_and(|mime| mime.trim().eq_ignore_ascii_case("multipart/form-data")))
    {
        return Err(missing_file_field());
    }
    let envelope = usize::try_from(maximum.saturating_add(MULTIPART_FRAMING)).unwrap_or(usize::MAX);
    let request = request.map(|body| Body::new(Limited::new(body, envelope)));
    let mut multipart = Multipart::from_request(request, &())
        .await
        .map_err(|_| problem(StatusCode::BAD_REQUEST, "Invalid multipart boundary"))?;
    let error = |status| {
        if status == StatusCode::PAYLOAD_TOO_LARGE {
            quota(maximum)
        } else {
            problem(StatusCode::BAD_REQUEST, "Invalid multipart upload")
        }
    };
    let mut selected = Err(missing_file_field());
    while let Some(mut field) = multipart.next_field().await.map_err(|cause| error(cause.status()))? {
        if field.name() != Some("file") {
            continue;
        }
        let Some(name) = field.file_name().map(str::to_owned) else {
            selected = Err(invalid("file", "body", "value_error", "Expected an uploaded file"));
            continue;
        };
        let content_type = field.content_type().map(str::to_owned);
        let file = tokio::task::spawn_blocking(|| tempfile::tempfile_in(FILE_ROOT))
            .await
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())?;
        let mut file = tokio::fs::File::from_std(file);
        let mut count = 0u64;
        let mut too_large = false;
        while let Some(chunk) = field.chunk().await.map_err(|cause| error(cause.status()))? {
            count = count.saturating_add(chunk.len() as u64);
            if count > maximum {
                too_large = true;
            } else {
                file.write_all(&chunk).await.map_err(|_| unavailable())?;
            }
        }
        // As in the original multipart form, only the last named file is the
        // selected value. Earlier parts were never published.
        selected = if too_large {
            Err(quota(maximum))
        } else {
            file.flush().await.map_err(|_| unavailable())?;
            Ok(UploadForm { name, content_type, file })
        };
    }
    selected
}

fn safe_file_name(name: &str) -> Option<String> {
    let name = name.rsplit(['/', '\\']).find(|part| !part.is_empty())?.trim();
    (!name.is_empty() && !matches!(name, "." | ".."))
        .then(|| name.chars().take(500).collect())
}

fn missing_file_field() -> Response {
    invalid("file", "body", "missing", "Field required")
}

fn quota(limit: u64) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail":format!("The attachment exceeds the {limit}-byte limit.")})),
    )
        .into_response()
}

fn upload_media_rejection(error: ContentError) -> Response {
    match error {
        ContentError::Active => problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "This active or executable attachment type is not accepted.",
        ),
        ContentError::Raster(RasterError::Read(_)) | ContentError::Read(_) => unavailable(),
        ContentError::Raster(error) => problem(StatusCode::UNPROCESSABLE_ENTITY, error.detail()),
    }
}

fn upload_rejection(error: UploadRejection) -> Response {
    match error {
        UploadRejection::Missing => problem(StatusCode::NOT_FOUND, "Document not found"),
        UploadRejection::AccessDenied => problem(StatusCode::FORBIDDEN, "Document access denied"),
        UploadRejection::EditDenied => problem(StatusCode::FORBIDDEN, "Document edit access denied."),
        UploadRejection::TooMany => problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "A document accepts at most 50 attachments.",
        ),
        UploadRejection::Changed => problem(
            StatusCode::CONFLICT,
            "The document changed while the attachment was being added.",
        ),
        UploadRejection::Database(_) => unavailable(),
    }
}

async fn start(
    context: &Context,
    headers: &HeaderMap,
    doc: &str,
    file: &str,
    uri: &Uri,
    content: bool,
) -> Result<(Request, Readable), Response> {
    context.api.authorize(headers, PRIVILEGES).await?;
    let request = Request::parse(doc, file, uri, content)?;
    let asset = selected(context, headers, &request).await?;
    Ok((request, asset))
}

async fn info(
    State(context): State<Context>,
    headers: HeaderMap,
    Path((doc, file)): Path<(String, String)>,
    uri: Uri,
) -> Response {
    let result = async {
        let (request, source) = start(&context, &headers, &doc, &file, &uri, false).await?;
        let check = source.attachment.file.clone();
        tokio::task::spawn_blocking(move || check.open())
            .await
            .map_err(|_| unavailable())?
            .map_err(file_error)?;
        source.recheck(&context, &headers, &request).await?;
        Ok::<_, Response>(Json(source.attachment.metadata).into_response())
    }
    .await;
    result.unwrap_or_else(|denial| denial)
}

async fn content(
    State(context): State<Context>,
    headers: HeaderMap,
    Path((doc, file)): Path<(String, String)>,
    uri: Uri,
) -> Response {
    let result = async {
        let (request, source) = start(&context, &headers, &doc, &file, &uri, true).await?;
        let file = source.attachment.file.clone();
        if let Some(converter) = &source.converter {
            let maximum = converter.max_input_bytes;
            if file.size > maximum as u64 {
                return Err(problem(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "Preview input exceeds the plugin's declared size",
                ));
            }
            let bytes = tokio::task::spawn_blocking(move || file.read_bounded(maximum))
                .await
                .map_err(|_| unavailable())?
                .map_err(file_error)?;
            source.recheck(&context, &headers, &request).await?;
            let converter = converter.clone();
            let body = tokio::time::timeout(
                Duration::from_secs(5),
                tokio::task::spawn_blocking(move || converter.convert(&bytes)),
            )
            .await
            .map_err(|_| {
                problem(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "WebAssembly preview conversion timed out",
                )
            })?
            .map_err(|_| unavailable())?
            .map_err(|_| {
                problem(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "WebAssembly preview conversion failed",
                )
            })?;
            source.recheck(&context, &headers, &request).await?;
            let size = body.len() as u64;
            let (start, length, partial) = range(&headers, size)?;
            let bytes = Bytes::from(body).slice(start as usize..(start + length) as usize);
            return response(
                "preview.txt",
                "text/plain",
                true,
                size,
                start,
                length,
                partial,
            )
            .body(Body::from(bytes))
            .map_err(|_| unavailable());
        }

        let size = file.size;
        let disk = tokio::task::spawn_blocking(move || file.open())
            .await
            .map_err(|_| unavailable())?
            .map_err(file_error)?;
        source.recheck(&context, &headers, &request).await?;
        let (start, length, partial) = range(&headers, size)?;
        let mut disk = tokio::fs::File::from_std(disk);
        disk.seek(SeekFrom::Start(start))
            .await
            .map_err(|_| unavailable())?;
        let metadata = &source.attachment.metadata;
        response(
            &metadata.name,
            &metadata.media_type,
            request.preview,
            size,
            start,
            length,
            partial,
        )
        .body(Body::from_stream(ReaderStream::new(disk.take(length))))
        .map_err(|_| unavailable())
    }
    .await;
    result.unwrap_or_else(|denial| denial)
}

pub(super) fn source_code(name: &str, media: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let suffix = name
        .rsplit_once('.')
        .map(|(_, suffix)| suffix)
        .unwrap_or_default();
    matches!(
        suffix,
        "js" | "mjs"
            | "cjs"
            | "jsx"
            | "ts"
            | "mts"
            | "cts"
            | "tsx"
            | "py"
            | "pyi"
            | "pyw"
            | "sh"
            | "bash"
            | "zsh"
            | "fish"
            | "csh"
            | "ps1"
            | "psm1"
            | "bat"
            | "cmd"
            | "rb"
            | "php"
            | "pl"
            | "pm"
            | "c"
            | "h"
            | "cpp"
            | "cc"
            | "cxx"
            | "hpp"
            | "cs"
            | "java"
            | "kt"
            | "kts"
            | "go"
            | "rs"
            | "swift"
            | "lua"
            | "r"
            | "dart"
            | "vue"
            | "svelte"
            | "css"
            | "scss"
            | "less"
            | "sql"
            | "json"
            | "jsonl"
            | "ipynb"
            | "yaml"
            | "yml"
            | "xml"
            | "xsd"
            | "xsl"
            | "ini"
            | "toml"
            | "conf"
            | "diff"
            | "patch"
            | "env"
    ) || matches!(
        name.as_str(),
        "dockerfile" | "makefile" | "gnumakefile" | ".env"
    ) || name.starts_with("dockerfile.")
        || name.starts_with(".env.")
        || matches!(
            media,
            "application/javascript"
                | "text/javascript"
                | "application/ecmascript"
                | "text/ecmascript"
                | "application/x-javascript"
                | "application/typescript"
                | "text/typescript"
                | "application/x-sh"
                | "application/x-shellscript"
                | "text/x-shellscript"
                | "application/x-csh"
                | "text/x-python"
                | "application/x-python"
                | "application/x-httpd-php"
                | "text/x-php"
                | "text/css"
                | "text/x-c"
                | "text/x-c++"
                | "text/x-java-source"
        )
}

fn response(
    name: &str,
    media: &str,
    attachment: bool,
    size: u64,
    start: u64,
    length: u64,
    partial: bool,
) -> axum::http::response::Builder {
    let mime = media
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let source = source_code(name, &mime);
    let kind = if attachment || source {
        "attachment"
    } else {
        "inline"
    };
    let disposition = format!("{kind}; filename*=utf-8''{}", quoted(name, false));
    let media = if source {
        "text/plain; charset=utf-8".to_owned()
    } else if mime.starts_with("text/") {
        format!("{mime}; charset=utf-8")
    } else {
        mime.clone()
    };
    let media = HeaderValue::from_str(&media)
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or(HeaderValue::from_static("application/octet-stream"));
    let csp = if !source
        && matches!(
            mime.as_str(),
            "image/svg+xml" | "text/html" | "application/xhtml+xml"
        ) {
        "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:"
    } else {
        "sandbox; default-src 'none'"
    };
    let mut out = Response::builder()
        .status(if partial {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        })
        .header(header::CONTENT_TYPE, media)
        .header(header::CONTENT_LENGTH, length)
        .header(header::CONTENT_DISPOSITION, disposition)
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_SECURITY_POLICY, csp)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if partial {
        out = out.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{}/{size}", start + length - 1),
        );
    }
    out
}
