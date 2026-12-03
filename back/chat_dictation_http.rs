//! Standalone browser dictation. It never writes to the conversation journal.

use std::{sync::Arc, time::Duration};

use axum::{
    Router,
    extract::{DefaultBodyLimit, FromRequest, Multipart, Path, Request, State, multipart::MultipartError},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::post,
};
use galaris_chat::standalone_room_read::{Caller, DictationTarget, dictation_target};
use galaris_database::{PgConnection, PgPool, Settings};
use galaris_http::{ApplicationReads, reject_method, secure_routes};
use galaris_llm::standalone_transcription::{
    self as stt, AUDIO_LIMIT, Admission, Audio, Format, LANGUAGE_LIMIT, Receipt, ResultKind, Selection,
};
use galaris_params::ParameterEncryption;
use galaris_storage::legacy_read::native_resource_id;
use serde_json::{Value, json};

const SEND: &[&str] = &["CHAT_SEND"];

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
    database: Settings,
    encryption: Option<Arc<ParameterEncryption>>,
}

pub fn router(reader: PgPool, writer: PgPool, database: Settings) -> Router {
    let encryption = std::env::var("ENCRYPTION_MASTER_KEY").ok().filter(|master| {
        std::env::var("APP_ENV").as_deref() == Ok("dev") || master.trim().chars().count() >= 32
    }).and_then(|master| ParameterEncryption::new(&master).ok()).map(Arc::new);
    secure_routes(Router::new()
        .route("/api/chat/rooms/{room_id}/dictation", post(transcribe).fallback(reject_method))
        // The extra space is for form framing, not the audio part. This also
        // bounds skipped fields and malformed requests without Content-Length.
        .layer(DefaultBodyLimit::max(AUDIO_LIMIT + 64 * 1024))
        .with_state(Context { api: ApplicationReads::new(reader), writer, database, encryption }))
}

fn detail(status: StatusCode, text: &str) -> Response {
    (status, Json(json!({"detail":text}))).into_response()
}

fn invalid(field: &str, kind: &str, text: &str) -> Response {
    (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail":[{
        "type":kind, "loc":["body",field], "msg":text, "input":null,
    }]}))).into_response()
}

fn unavailable() -> Response {
    detail(StatusCode::INTERNAL_SERVER_ERROR, "Voice transcription is unavailable.")
}

fn not_configured() -> Response {
    detail(StatusCode::SERVICE_UNAVAILABLE, "Voice transcription is not configured.")
}

fn oversized() -> Response {
    detail(StatusCode::PAYLOAD_TOO_LARGE, "The dictation audio segment is too large.")
}

fn malformed(error: MultipartError) -> Response {
    if error.status() == StatusCode::PAYLOAD_TOO_LARGE { oversized() }
    else { detail(StatusCode::BAD_REQUEST, "There was an error parsing the body") }
}

async fn multipart(request: Request) -> Result<Audio, Response> {
    if !request.headers().get(axum::http::header::CONTENT_TYPE).and_then(|header| header.to_str().ok())
        .and_then(|media| media.split(';').next()).is_some_and(|media| media.trim().eq_ignore_ascii_case("multipart/form-data"))
    {
        return Err(invalid("audio", "missing", "Field required"));
    }
    let mut parts = Multipart::from_request(request, &()).await
        .map_err(|_| detail(StatusCode::BAD_REQUEST, "There was an error parsing the body"))?;
    let mut language = String::new();
    let mut recording = None;
    while let Some(mut part) = parts.next_field().await.map_err(malformed)? {
        match part.name() {
            Some("audio") => {
                let filename = part.file_name().map(|name| name.chars().take(512).collect::<String>());
                let format = part.content_type().and_then(Format::from_content_type);
                let mut bytes = Vec::new();
                while let Some(chunk) = part.chunk().await.map_err(malformed)? {
                    if chunk.len() > AUDIO_LIMIT.saturating_sub(bytes.len()) {
                        return Err(oversized());
                    }
                    bytes.extend_from_slice(&chunk);
                }
                recording = Some((filename, format, bytes));
            }
            Some("language") => {
                if part.file_name().is_some() {
                    return Err(invalid("language", "string_type", "Input should be a valid string"));
                }
                language = part.text().await.map_err(malformed)?;
            }
            _ => {}
        }
    }
    if language.chars().count() > LANGUAGE_LIMIT {
        return Err((StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail":[{
            "type":"string_too_long", "loc":["body","language"],
            "msg":"String should have at most 10 characters", "input":language,
            "ctx":{"max_length":LANGUAGE_LIMIT},
        }]}))).into_response());
    }
    let Some((filename, format, bytes)) = recording else {
        return Err(invalid("audio", "missing", "Field required"));
    };
    if filename.is_none() {
        return Err(invalid("audio", "value_error", "Expected an uploaded audio file"));
    }
    let format = format.ok_or_else(|| detail(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Unsupported dictation audio type."))?;
    Audio::new(bytes, format, filename, language).ok_or_else(|| {
        detail(StatusCode::UNPROCESSABLE_ENTITY, "The dictation audio segment is empty.")
    })
}

async fn scope(context: &Context, db: &mut PgConnection, headers: &HeaderMap, room: &str) -> Result<(i32, i32), Response> {
    let caller = context.api.authorize_context_on(db, headers, SEND).await?;
    let user = caller.identity.user_id;
    let gate = dictation_target(db, Caller { user, codes:&caller.codes }, room).await.map_err(|_| unavailable())?;
    match gate {
        DictationTarget::AgentId(agent) => Ok((user, agent)),
        DictationTarget::Denied => {
            let reason = caller.message(db, "authorize_api.errors.assertion_denied").await.map_err(|_| unavailable())?;
            Err(detail(StatusCode::FORBIDDEN, reason))
        }
        DictationTarget::ChatDisabled => Err(detail(StatusCode::SERVICE_UNAVAILABLE, "Chat is disabled.")),
        DictationTarget::AgentUnavailable => Err(detail(StatusCode::NOT_FOUND, "Resource not found.")),
    }
}

async fn read_scope(context: &Context, headers: &HeaderMap, room: &str) -> Result<(i32, i32), Response> {
    let mut connection = context.api.pool().acquire().await.map_err(|_| unavailable())?;
    scope(context, &mut connection, headers, room).await
}

fn budget(detail: Value) -> Response {
    (StatusCode::TOO_MANY_REQUESTS, Json(json!({"detail":detail}))).into_response()
}

async fn admitted(context: &Context, headers: &HeaderMap, room: &str, expected: (i32, i32), audio: &Audio)
    -> Result<stt::Submission, Response>
{
    loop {
        let mut tx = context.writer.begin().await.map_err(|_| unavailable())?;
        let (user, agent) = scope(context, &mut tx, headers, room).await?;
        if (user, agent) != expected {
            return Err(detail(StatusCode::FORBIDDEN, "The dictation room changed."));
        }
        let model = match stt::model(&mut tx, agent).await.map_err(|_| unavailable())? {
            Selection::Missing => return Err(not_configured()),
            Selection::Unsupported => return Err(detail(StatusCode::NOT_IMPLEMENTED,
                "This transcription profile requires its provider bridge.")),
            Selection::Model(model) => model,
        };
        let key = context.encryption.as_ref().and_then(|encryption| encryption.decrypt_credential(&model.encrypted_key).ok())
            .ok_or_else(not_configured)?;
        match stt::reserve(&mut tx, model, key, agent, user, audio).await.map_err(|_| unavailable())? {
            Admission::Missing => return Err(not_configured()),
            Admission::Budget(denial) => return Err(budget(denial)),
            Admission::Submission(submission) => {
                tx.commit().await.map_err(|_| unavailable())?;
                return Ok(submission);
            }
            Admission::Saturated => {
                // While waiting no auth/room/model snapshot or database lock is
                // carried to the next normal admission attempt.
                tx.rollback().await.map_err(|_| unavailable())?;
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    }
}

async fn transcribe(State(context): State<Context>, Path(raw): Path<String>, request: Request) -> Response {
    let headers = request.headers().clone();
    let room = match native_resource_id(&raw) {
        Ok(room) => room,
        Err(_) => {
            if let Err(denial) = context.api.authorize(&headers, SEND).await { return denial; }
            return (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail":[{
                "type":"uuid_parsing", "loc":["path","room_id"], "msg":"Input should be a valid UUID", "input":raw,
            }]}))).into_response();
        }
    };
    let expected = match read_scope(&context, &headers, &room).await {
        Ok(expected) => expected,
        Err(denial) => return denial,
    };
    let audio = match multipart(request).await {
        Ok(audio) => audio,
        Err(denial) => return denial,
    };
    let submission = match admitted(&context, &headers, &room, expected, &audio).await {
        Ok(submission) => submission,
        Err(denial) => return denial,
    };
    let call_id = submission.call_id().to_owned();
    let writer = context.writer.clone();
    let database = context.database.clone();
    let (active, mut cancelled) = tokio::sync::oneshot::channel::<()>();
    // Dropping the browser request drops this sender. The owned task then
    // closes its sole provider transport and settles/releases the admitted call.
    let worker = tokio::spawn(async move {
        let receipt = tokio::select! {
            _ = &mut cancelled => Receipt::interrupted(),
            receipt = submission.send(audio) => receipt,
        };
        let mut tx = writer.begin().await.map_err(|_| ())?;
        let outcome = receipt.record(&mut tx, &database, call_id).await.map_err(|_| ())?;
        tx.commit().await.map_err(|_| ())?;
        Ok::<_, ()>(outcome)
    });
    let completed = worker.await;
    drop(active);
    let Ok(Ok((result, text))) = completed else { return unavailable() };
    if !matches!(result, ResultKind::Transcribed | ResultKind::Empty) {
        return detail(StatusCode::BAD_GATEWAY, "Voice transcription failed.");
    }
    match read_scope(&context, &headers, &room).await {
        Ok(current) if current == expected => (
            [(axum::http::header::CACHE_CONTROL, "no-store")], Json(json!({"text":text})),
        ).into_response(),
        Ok(_) => detail(StatusCode::FORBIDDEN, "The dictation room changed."),
        Err(denial) => denial,
    }
}
