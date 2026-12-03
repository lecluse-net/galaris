//! Standalone read-aloud for an exact, published Chat journal message.

use std::{io::Cursor, pin::Pin, sync::Arc, task::{Context as TaskContext, Poll}};

use axum::{
    Router,
    body::Body,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::{get, post},
};
use galaris_chat::standalone_room_read::{Caller, READ_PRIVILEGES, ReadFault, message_speech as chat};
use galaris_database::{Error, PgConnection, PgPool, query};
use galaris_http::{ApplicationReads, AuthorizedRead, query_fields, reject_method, secure_routes};
use galaris_llm::standalone_speech::{self as speech, Selection, Voice};
use galaris_params::ParameterEncryption;
use galaris_storage::legacy_read::native_resource_id;
use serde_json::{Value, json};
use tokio::{io::{AsyncRead, ReadBuf}, sync::SemaphorePermit};
use tokio_util::io::ReaderStream;

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    encryption: Option<Arc<ParameterEncryption>>,
}

pub fn router(reader: PgPool) -> Router {
    let encryption = std::env::var("ENCRYPTION_MASTER_KEY").ok().filter(|master| {
        std::env::var("APP_ENV").as_deref() == Ok("dev") || master.trim().chars().count() >= 32
    }).and_then(|master| ParameterEncryption::new(&master).ok()).map(Arc::new);
    secure_routes(Router::new()
        .route("/api/chat/rooms/{room_id}/speech/status", get(status).head(reject_method).fallback(reject_method))
        .route("/api/chat/rooms/{room_id}/messages/{message_id}/speech", post(read).fallback(reject_method))
        .with_state(Context { api: ApplicationReads::new(reader), encryption }))
}

fn detail(status: StatusCode, text: &str) -> Response {
    (status, Json(json!({"detail":text}))).into_response()
}

fn unavailable() -> Response {
    detail(StatusCode::INTERNAL_SERVER_ERROR, "Message speech is unavailable.")
}

fn no_voice() -> Response {
    detail(StatusCode::SERVICE_UNAVAILABLE, "Voice synthesis is not configured.")
}

fn missing() -> Response {
    detail(StatusCode::NOT_FOUND, "Resource not found.")
}

fn provider_error() -> Response {
    detail(StatusCode::BAD_GATEWAY, "Voice synthesis failed.")
}

async fn room_fault(caller: &AuthorizedRead, db: &mut PgConnection, fault: ReadFault) -> Result<Response, Error> {
    Ok(match fault {
        ReadFault::Denied => detail(StatusCode::FORBIDDEN, caller.message(db, "authorize_api.errors.assertion_denied").await?),
        ReadFault::DocumentDenied => detail(StatusCode::FORBIDDEN, "Document access denied."),
        ReadFault::Unsupported(reason) => detail(StatusCode::NOT_IMPLEMENTED, reason),
    })
}

fn invalid(location: &str, field: &str, kind: &str, text: &str, input: &str, context: Option<Value>) -> Response {
    let mut issue = json!({"type":kind, "loc":[location,field], "msg":text, "input":input});
    if let Some(context) = context { issue["ctx"] = context; }
    (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail":[issue]}))).into_response()
}

fn path_id(value: &str, field: &str) -> Result<String, Response> {
    native_resource_id(value).map_err(|_| invalid("path", field, "uuid_parsing", "Input should be a valid UUID", value, None))
}

fn request_query(raw: Option<&str>, playback: bool) -> Result<Option<i32>, Response> {
    let fields = query_fields(raw);
    let agent = fields.get("agent_id").map(|value| {
        let integer = value.trim().parse::<i32>().map_err(|_| invalid(
            "query", "agent_id", "int_parsing", "Input should be a valid integer", value, None,
        ))?;
        if integer < 1 {
            return Err(invalid("query", "agent_id", "greater_than_equal", "Input should be greater than or equal to 1",
                value, Some(json!({"ge":1}))));
        }
        Ok(integer)
    }).transpose()?;
    // The pinned direct OpenAI speech transport has no language request field.
    // The browser's locale remains accepted with FastAPI's same length bound.
    if playback {
        if let Some(language) = fields.get("language").filter(|value| value.chars().count() > 10) {
            return Err(invalid("query", "language", "string_too_long", "String should have at most 10 characters",
                language, Some(json!({"max_length":10}))));
        }
    }
    Ok(agent)
}

fn caller(verified: &AuthorizedRead) -> Caller<'_> {
    Caller { user: verified.identity.user_id, codes: &verified.codes }
}

fn credential(encryption: Option<&ParameterEncryption>, voice: &Voice) -> Option<String> {
    encryption?.decrypt_credential(voice.encrypted_key()).ok().filter(|key| !key.trim().is_empty())
}

async fn status(
    State(context): State<Context>,
    Path(room): Path<String>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> Response {
    let Context { api, encryption } = context;
    api.authorized_response(&headers, READ_PRIVILEGES, move |db, verified| Box::pin(async move {
        let room = match path_id(&room, "room_id") { Ok(value) => value, Err(response) => return Ok(response) };
        let agent = match request_query(raw.as_deref(), false) { Ok(value) => value, Err(response) => return Ok(response) };
        let ids = match chat::authors(db, caller(&verified), &room, agent).await? {
            Ok(ids) => ids,
            Err(fault) => return Ok(room_fault(&verified, db, fault).await?),
        };
        let active = speech::agent_selections(db, &ids).await?.into_iter().filter_map(|(id, selection)| {
            let Selection::Voice(voice) = selection else { return None };
            credential(encryption.as_deref(), &voice).map(|_| id)
        }).collect::<Vec<_>>();
        Ok(Json(json!({"available_agent_ids":active})).into_response())
    })).await
}

struct Location {
    room: String,
    message: String,
    agent: Option<i32>,
}

struct Binding {
    user: i32,
    source: chat::Source,
    selection: Selection,
}

async fn bound(context: &Context, headers: &HeaderMap, location: &Location) -> Result<Binding, Response> {
    let mut snapshot = context.api.pool().begin().await.map_err(|_| unavailable())?;
    query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *snapshot).await.map_err(|_| unavailable())?;
    let verified = context.api.authorize_context_on(&mut snapshot, headers, READ_PRIVILEGES).await?;
    let source = chat::message(&mut snapshot, caller(&verified), &location.room, &location.message, location.agent)
        .await.map_err(|_| unavailable())?;
    let (author, source) = match source {
        Ok(source) => source,
        Err(chat::MessageFault::Room(fault)) => return Err(room_fault(&verified, &mut snapshot, fault).await.map_err(|_| unavailable())?),
        Err(chat::MessageFault::Missing) => return Err(missing()),
        Err(chat::MessageFault::NotAnAgent) => return Err(detail(StatusCode::UNPROCESSABLE_ENTITY,
            "Only messages authored by a configured agent can be synthesized.")),
    };
    let selection = speech::agent_selections(&mut snapshot, &[author]).await.map_err(|_| unavailable())?
        .pop().map_or(Selection::Unavailable, |(_, selection)| selection);
    snapshot.commit().await.map_err(|_| unavailable())?;
    Ok(Binding { user: verified.identity.user_id, source, selection })
}

struct Audio {
    bytes: Cursor<Vec<u8>>,
    // Keep the shared capacity while the authorized body is still live.
    _slot: SemaphorePermit<'static>,
}

impl AsyncRead for Audio {
    fn poll_read(mut self: Pin<&mut Self>, task: &mut TaskContext<'_>, output: &mut ReadBuf<'_>)
        -> Poll<std::io::Result<()>>
    {
        Pin::new(&mut self.bytes).poll_read(task, output)
    }
}

async fn read(
    State(context): State<Context>,
    Path((room, message)): Path<(String, String)>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> Response {
    if let Err(denial) = context.api.authorize(&headers, READ_PRIVILEGES).await { return denial; }
    let location = match (|| Ok(Location {
        room: path_id(&room, "room_id")?,
        message: path_id(&message, "message_id")?,
        agent: request_query(raw.as_deref(), true)?,
    }))() { Ok(location) => location, Err(response) => return response };
    let Some(slot) = speech::speech_buffer().await else { return provider_error(); };
    let original = match bound(&context, &headers, &location).await {
        Ok(binding) => binding,
        Err(response) => return response,
    };
    let text = original.source.text();
    let text = text.trim();
    if text.is_empty() {
        return detail(StatusCode::UNPROCESSABLE_ENTITY, "The message has no text to synthesize.");
    }
    if text.chars().count() > 10_000 {
        return detail(StatusCode::UNPROCESSABLE_ENTITY, "The message is too long for voice synthesis.");
    }
    let spoken = chat::spoken_text(text);
    if spoken.is_empty() { return provider_error(); }
    let voice = match original.selection {
        Selection::Voice(voice) => voice,
        Selection::Unavailable => return no_voice(),
        Selection::Unsupported => return detail(StatusCode::NOT_IMPLEMENTED, "This message voice requires its provider bridge."),
    };
    let Some(key) = credential(context.encryption.as_deref(), &voice) else { return provider_error(); };
    // No DB snapshot, file, task, or detached provider call survives this await.
    let result = voice.mp3(&key, &spoken).await;
    let current = match bound(&context, &headers, &location).await {
        Ok(binding) => binding,
        Err(response) => return response,
    };
    if current.user != original.user || current.source != original.source { return missing(); }
    if !matches!(current.selection, Selection::Voice(current_voice) if current_voice == voice) { return no_voice(); }
    let Ok(audio) = result else { return provider_error(); };
    let body = ReaderStream::with_capacity(Audio { bytes: Cursor::new(audio), _slot: slot }, 64 * 1024);
    Response::builder().header(header::CONTENT_TYPE, "audio/mpeg").header(header::CACHE_CONTROL, "private, no-store")
        .body(Body::from_stream(body)).unwrap_or_else(|_| unavailable())
}
