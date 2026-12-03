//! Metadata and inline bytes for an exact managed PNG already published in Chat.

use std::{io::Cursor, pin::Pin, task::{Context, Poll}};

use axum::{
    Router,
    body::Body,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_chat::standalone_room_read::{Caller, READ_PRIVILEGES, ReadFault, published_preview_references};
use galaris_conversation::standalone_round::attachment::{
    DOCUMENT_PRIVILEGES, IMAGE_BYTES_LIMIT, document_png_uri,
};
use galaris_database::{Error, PgConnection, PgPool, query};
use galaris_document::attachments::{self, Attachment, Read, Reader};
use galaris_http::{ApplicationReads, AuthorizedRead, query_fields, reject_method, secure_routes};
use galaris_messenger::standalone_room_read::message_previews::References;
use galaris_storage::legacy_read::native_resource_id;
use serde_json::{Value, json};
use tokio::{io::{AsyncRead, ReadBuf}, sync::{Semaphore, SemaphorePermit}};
use tokio_util::io::ReaderStream;

static BODY_SLOTS: Semaphore = Semaphore::const_new(4);

pub fn router(reader: PgPool) -> Router {
    secure_routes(Router::new()
        .route("/api/chat/rooms/{room_id}/messages/{message_id}/previews",
            get(previews).head(reject_method).fallback(reject_method))
        .route("/api/chat/rooms/{room_id}/messages/{message_id}/previews/content",
            get(content).head(reject_method).fallback(reject_method))
        .route("/api/chat/rooms/{room_id}/messages/{message_id}/previews/image",
            get(thumbnail).head(reject_method).fallback(reject_method))
        .with_state(ApplicationReads::new(reader)))
}

fn failure(status: StatusCode, detail: &str) -> Response {
    (status, Json(json!({"detail":detail}))).into_response()
}

fn missing() -> Response {
    failure(StatusCode::NOT_FOUND, "Resource not found.")
}

fn unavailable() -> Response {
    failure(StatusCode::INTERNAL_SERVER_ERROR, "Message preview is unavailable.")
}

fn invalid(location: &str, field: &str, kind: &str, description: &str) -> Response {
    (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail":[{
        "loc":[location,field], "type":kind, "msg":description,
    }]}))).into_response()
}

struct Location {
    room: String,
    message: String,
    agent: Option<i32>,
    uri: Option<String>,
}

impl Location {
    fn new((room, message): (String, String), raw: Option<&str>, needs_uri: bool) -> Result<Self, Response> {
        let id = |value: &str, field: &str| native_resource_id(value)
            .map_err(|_| invalid("path", field, "uuid_parsing", "Input should be a valid UUID"));
        let fields = query_fields(raw);
        let agent = fields.get("agent_id").map(|value| {
            value.trim().parse::<i32>().ok().filter(|id| *id > 0).ok_or_else(||
                invalid("query", "agent_id", "int_parsing", "An active agent identifier is required"))
        }).transpose()?;
        let uri = if needs_uri {
            let uri = fields.get("uri").ok_or_else(|| invalid("query", "uri", "missing", "Field required"))?;
            if uri.is_empty() || uri.chars().count() > 2048 {
                return Err(invalid("query", "uri", "value_error", "A reference must contain from 1 to 2048 characters"));
            }
            Some(uri.clone())
        } else { None };
        Ok(Self { room: id(&room, "room_id")?, message: id(&message, "message_id")?, agent, uri })
    }
}

async fn published(
    db: &mut PgConnection, caller: &AuthorizedRead, location: &Location,
) -> Result<Result<References, Response>, Error> {
    let viewer = Caller { user:caller.identity.user_id, codes:&caller.codes };
    Ok(match published_preview_references(db, viewer, &location.room, &location.message, location.agent).await? {
        Ok(Some(references)) => Ok(references),
        Ok(None) => Err(missing()),
        Err(ReadFault::Denied) => Err(failure(StatusCode::FORBIDDEN,
            &caller.message(db, "authorize_api.errors.assertion_denied").await?)),
        Err(ReadFault::DocumentDenied) => Err(failure(StatusCode::FORBIDDEN, "Document access denied.")),
        Err(ReadFault::Unsupported(reason)) => Err(failure(StatusCode::NOT_IMPLEMENTED, reason)),
    })
}

async fn source(
    db: &mut PgConnection, caller: &AuthorizedRead, agent: i32, uri: &str,
) -> Result<Option<Attachment>, Error> {
    if !caller.codes.iter().any(|code| DOCUMENT_PRIVILEGES.contains(&code.as_str())) {
        return Ok(None);
    }
    let Some((document, file)) = document_png_uri(uri) else { return Ok(None); };
    let Read::Found(human) = attachments::resolve(db, Reader::Human(caller.identity.user_id), document, file).await? else {
        return Ok(None);
    };
    let Read::Found(recipient) = attachments::resolve(db, Reader::ManagedAgent(agent), document, file).await? else {
        return Ok(None);
    };
    Ok((human == recipient && recipient.metadata.media_type == "image/png"
        && recipient.file.size == recipient.metadata.size_bytes
        && (8..=IMAGE_BYTES_LIMIT as u64).contains(&recipient.file.size)).then_some(recipient))
}

fn describe(uri: &str, attachment: &Attachment) -> Value {
    let (document, file) = document_png_uri(uri).expect("authorized canonical PNG");
    json!({
        "uri":uri,"deleted":false,"kind":"file","title":attachment.metadata.name,
        "subtitle":attachment.metadata.created_at,"description":"","media_type":"image/png",
        "content":null,"content_format":"none","truncated":false,"image_available":false,
        "download_available":true,"open_mode":"inline","external_url":null,"embed_url":null,
        "metadata":{"document_id":document,"attachment_id":file,
            "memory_item_id":attachment.metadata.memory_item_id,"is_collection":false},
    })
}

async fn previews(
    State(api): State<ApplicationReads>, Path(ids): Path<(String, String)>,
    RawQuery(raw): RawQuery, headers: HeaderMap,
) -> Response {
    api.authorized_response(&headers, READ_PRIVILEGES, move |db, caller| Box::pin(async move {
        let location = match Location::new(ids, raw.as_deref(), false) {
            Ok(location) => location,
            Err(error) => return Ok(error),
        };
        let refs = match published(db, &caller, &location).await? {
            Ok(references) => references,
            Err(error) => return Ok(error),
        };
        let mut previews = Vec::new();
        for uri in &refs.uris {
            if let Some(attachment) = source(db, &caller, refs.agent_id, uri).await? {
                previews.push(describe(uri, &attachment));
            }
        }
        Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(previews)).into_response())
    })).await
}

/// Managed PNGs render inline through /content. In the existing contract
/// /image is reserved for generated HTML and public Web thumbnails.
async fn thumbnail(
    State(api): State<ApplicationReads>, Path(ids): Path<(String, String)>,
    RawQuery(raw): RawQuery, headers: HeaderMap,
) -> Response {
    api.authorized_response(&headers, READ_PRIVILEGES, move |db, caller| Box::pin(async move {
        let location = match Location::new(ids, raw.as_deref(), true) {
            Ok(location) => location,
            Err(error) => return Ok(error),
        };
        Ok(match published(db, &caller, &location).await? {
            Ok(_) => missing(),
            Err(error) => error,
        })
    })).await
}

#[derive(PartialEq, Eq)]
struct Bound {
    user: i32,
    role: Option<i32>,
    agent: i32,
    position: Option<i64>,
    attachment: Attachment,
}

async fn bound(api: &ApplicationReads, headers: &HeaderMap, location: &Location) -> Result<Bound, Response> {
    let mut snapshot = api.pool().begin().await.map_err(|_| unavailable())?;
    query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *snapshot).await.map_err(|_| unavailable())?;
    let caller = api.authorize_context_on(&mut snapshot, headers, READ_PRIVILEGES).await?;
    let refs = published(&mut snapshot, &caller, location).await.map_err(|_| unavailable())??;
    let uri = location.uri.as_deref().filter(|uri| refs.uris.iter().any(|stored| stored.as_str() == *uri))
        .ok_or_else(missing)?;
    let attachment = source(&mut snapshot, &caller, refs.agent_id, uri).await
        .map_err(|_| unavailable())?.ok_or_else(missing)?;
    snapshot.commit().await.map_err(|_| unavailable())?;
    Ok(Bound { user:caller.identity.user_id, role:caller.identity.role_id,
        agent:refs.agent_id, position:refs.position, attachment })
}

struct PngBody {
    bytes: Cursor<Vec<u8>>,
    // Keep the memory bound in force through the last outbound chunk.
    _permit: SemaphorePermit<'static>,
}

impl AsyncRead for PngBody {
    fn poll_read(mut self: Pin<&mut Self>, task: &mut Context<'_>, output: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.bytes).poll_read(task, output)
    }
}

async fn content(
    State(api): State<ApplicationReads>, Path(ids): Path<(String, String)>,
    RawQuery(raw): RawQuery, headers: HeaderMap,
) -> Response {
    if let Err(denial) = api.authorize(&headers, READ_PRIVILEGES).await { return denial; }
    let location = match Location::new(ids, raw.as_deref(), true) {
        Ok(location) => location,
        Err(error) => return error,
    };
    let original = match bound(&api, &headers, &location).await {
        Ok(source) => source,
        Err(error) => return error,
    };
    let Ok(permit) = BODY_SLOTS.try_acquire() else {
        return failure(StatusCode::SERVICE_UNAVAILABLE, "Message previews are temporarily busy.");
    };
    let file = original.attachment.file.clone();
    let Ok(Ok((bytes, permit))) = tokio::task::spawn_blocking(move || {
        file.read_bounded(IMAGE_BYTES_LIMIT).map(|bytes| (bytes, permit))
    }).await else {
        return missing();
    };
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") { return missing(); }
    match bound(&api, &headers, &location).await {
        Ok(current) if current == original => {}
        Ok(_) => return missing(),
        Err(error) => return error,
    }
    let stream = ReaderStream::with_capacity(PngBody { bytes:Cursor::new(bytes), _permit:permit }, 64 * 1024);
    Response::builder()
        .header(header::CONTENT_TYPE, "image/png")
        .header(header::CONTENT_LENGTH, original.attachment.file.size.to_string())
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(Body::from_stream(stream)).unwrap_or_else(|_| unavailable())
}
