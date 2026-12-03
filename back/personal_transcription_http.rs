//! Standalone multipart microphone input used by the document editor.

use std::{sync::Arc, time::Duration};

use axum::{
    Router,
    extract::{DefaultBodyLimit, FromRequest, Multipart, Request, State, multipart::MultipartError},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::post,
};
use galaris_database::{PgConnection, PgPool, Settings, query};
use galaris_http::{ApplicationReads, AuthorizedRead, deployment_encryption, reject_method, secure_routes};
use galaris_llm::{
    standalone_personal_transcription::{self as personal, Selection},
    standalone_transcription::{
        Admission, Audio, Binding, Format, PERSONAL_AUDIO_LIMIT, PERSONAL_LANGUAGE_LIMIT,
        Receipt, ResultKind, Submission,
    },
};
use galaris_params::ParameterEncryption;
use serde_json::{Value, json};
use tokio::sync::oneshot;

const USER: &[&str] = &["user"];

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
    database: Settings,
    encryption: Option<Arc<ParameterEncryption>>,
}

pub fn router(reader: PgPool, writer: PgPool, database: Settings) -> Router {
    secure_routes(Router::new()
        .route("/api/llm/me/transcription", post(transcribe).fallback(reject_method))
        .layer(DefaultBodyLimit::max(PERSONAL_AUDIO_LIMIT + 64 * 1024))
        .with_state(Context {
            api: ApplicationReads::new(reader), writer, database, encryption: deployment_encryption(),
        }))
}

fn detail(status: StatusCode, reason: &str) -> Response {
    (status, Json(json!({"detail":reason}))).into_response()
}

fn unavailable() -> Response {
    detail(StatusCode::INTERNAL_SERVER_ERROR, "Personal transcription is unavailable.")
}

async fn localized(caller: &AuthorizedRead, db: &mut PgConnection, status: StatusCode, key: &'static str) -> Response {
    match caller.message(db, key).await {
        Ok(message) => detail(status, message),
        Err(_) => unavailable(),
    }
}

async fn current_error(ctx: &Context, headers: &HeaderMap, status: StatusCode, key: &'static str) -> Response {
    let Ok(mut db) = ctx.api.pool().acquire().await else { return unavailable() };
    match ctx.api.authorize_context_on(&mut db, headers, USER).await {
        Ok(caller) => localized(&caller, &mut db, status, key).await,
        Err(denial) => denial,
    }
}

enum MediaFault {
    MissingFile,
    Malformed,
    InvalidAudio,
    Large,
    LanguageType,
    LanguageLength,
}

fn invalid(field: &str, ty: &str, message: &str, context: Option<Value>) -> Response {
    let mut issue = json!({"type":ty, "loc":["body",field], "msg":message});
    if let Some(context) = context { issue["ctx"] = context; }
    (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail":[issue]}))).into_response()
}

fn multipart_error(error: MultipartError) -> MediaFault {
    if error.status() == StatusCode::PAYLOAD_TOO_LARGE { MediaFault::Large } else { MediaFault::Malformed }
}

async fn media(request: Request) -> Result<Audio, MediaFault> {
    let mut parts = Multipart::from_request(request, &()).await.map_err(|_| MediaFault::Malformed)?;
    let mut recording = None;
    let mut language = String::new();
    while let Some(mut part) = parts.next_field().await.map_err(multipart_error)? {
        match part.name() {
            Some("file") => {
                if part.file_name().is_none() {
                    return Err(MediaFault::MissingFile);
                }
                let format = part.content_type().and_then(Format::for_personal);
                let mut audio = Vec::new();
                while let Some(chunk) = part.chunk().await.map_err(multipart_error)? {
                    if chunk.len() > PERSONAL_AUDIO_LIMIT.saturating_sub(audio.len()) { return Err(MediaFault::Large); }
                    audio.extend_from_slice(&chunk);
                }
                recording = Some((format, audio));
            }
            Some("language") => {
                if part.file_name().is_some() { return Err(MediaFault::LanguageType); }
                language = part.text().await.map_err(multipart_error)?;
            }
            _ => {}
        }
    }
    if language.chars().count() > PERSONAL_LANGUAGE_LIMIT { return Err(MediaFault::LanguageLength); }
    let (format, bytes) = recording.ok_or(MediaFault::MissingFile)?;
    Audio::for_personal(bytes, format.ok_or(MediaFault::InvalidAudio)?, language)
        .ok_or(MediaFault::InvalidAudio)
}

async fn media_error(ctx: &Context, headers: &HeaderMap, error: MediaFault) -> Response {
    match error {
        MediaFault::MissingFile => invalid("file", "missing", "Field required", None),
        MediaFault::Malformed => detail(StatusCode::BAD_REQUEST, "There was an error parsing the body"),
        MediaFault::InvalidAudio => current_error(ctx, headers, StatusCode::BAD_REQUEST, "personal_speech.invalid_audio").await,
        MediaFault::Large => current_error(ctx, headers, StatusCode::PAYLOAD_TOO_LARGE, "personal_speech.audio_too_large").await,
        MediaFault::LanguageType => invalid("language", "string_type", "Input should be a valid string", None),
        MediaFault::LanguageLength => invalid("language", "string_too_long", "String should have at most 20 characters",
            Some(json!({"max_length":PERSONAL_LANGUAGE_LIMIT}))),
    }
}

struct Admitted {
    profile: i32,
    binding: Binding,
    submission: Submission,
}

async fn admit(
    ctx: &Context,
    headers: &HeaderMap,
    user: i32,
    audio: &Audio,
    cancelled: &mut oneshot::Receiver<()>,
) -> Result<Admitted, Response> {
    loop {
        if !matches!(cancelled.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
            return Err(unavailable());
        }
        let mut tx = ctx.writer.begin().await.map_err(|_| unavailable())?;
        let caller = ctx.api.authorize_context_on(&mut tx, headers, USER).await?;
        if caller.identity.user_id != user { return Err(unavailable()); }
        let (profile, model) = match personal::lock_selected(&mut tx, user).await.map_err(|_| unavailable())? {
            Selection::Ready { profile, model } => (profile, model),
            Selection::Missing => return Err(localized(&caller, &mut tx, StatusCode::BAD_REQUEST, "personal_speech.transcription_unavailable").await),
            Selection::Unsupported => return Err(detail(StatusCode::NOT_IMPLEMENTED,
                "This personal transcription profile requires its provider bridge.")),
        };
        let Some(key) = ctx.encryption.as_ref().and_then(|encryption| encryption.decrypt_credential(&model.encrypted_key).ok()) else {
            return Err(localized(&caller, &mut tx, StatusCode::BAD_GATEWAY, "personal_speech.provider_failed").await);
        };
        let binding = model.binding();
        if !matches!(cancelled.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
            return Err(unavailable());
        }
        match personal::reserve(&mut tx, model, key, user, audio).await.map_err(|_| unavailable())? {
            Admission::Submission(submission) => {
                tx.commit().await.map_err(|_| unavailable())?;
                return Ok(Admitted { profile, binding, submission });
            }
            Admission::Missing => return Err(localized(&caller, &mut tx, StatusCode::BAD_GATEWAY, "personal_speech.provider_failed").await),
            Admission::Budget(reason) => {
                return Err((StatusCode::TOO_MANY_REQUESTS, Json(json!({"detail":reason}))).into_response());
            }
            Admission::Saturated => {
                tx.rollback().await.map_err(|_| unavailable())?;
                tokio::select! {
                    _ = &mut *cancelled => return Err(unavailable()),
                    _ = tokio::time::sleep(Duration::from_secs(2)) => {},
                }
            }
        }
    }
}

async fn result(
    ctx: &Context,
    headers: &HeaderMap,
    user: i32,
    profile: i32,
    binding: &Binding,
    outcome: (ResultKind, String),
) -> Result<Response, Response> {
    let mut tx = ctx.api.pool().begin().await.map_err(|_| unavailable())?;
    query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx).await.map_err(|_| unavailable())?;
    let caller = ctx.api.authorize_context_on(&mut tx, headers, USER).await?;
    if caller.identity.user_id != user { return Err(unavailable()); }
    let current = personal::selected(&mut tx, user).await.map_err(|_| unavailable())?;
    if !matches!(current, Selection::Ready { profile: current, model } if current == profile && model.binding() == *binding) {
        return Err(localized(&caller, &mut tx, StatusCode::BAD_REQUEST, "personal_speech.transcription_unavailable").await);
    }
    if !matches!(outcome.0, ResultKind::Transcribed) {
        return Err(localized(&caller, &mut tx, StatusCode::BAD_GATEWAY, "personal_speech.provider_failed").await);
    }
    tx.commit().await.map_err(|_| unavailable())?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(json!({"text":outcome.1}))).into_response())
}

async fn run(
    ctx: Context,
    headers: HeaderMap,
    user: i32,
    audio: Audio,
    mut cancelled: oneshot::Receiver<()>,
) -> Result<Response, Response> {
    let Admitted { profile, binding, submission } = admit(&ctx, &headers, user, &audio, &mut cancelled).await?;
    let call_id = submission.call_id().to_owned();
    let receipt = tokio::select! {
        biased;
        _ = &mut cancelled => Receipt::interrupted(),
        receipt = submission.send(audio) => receipt,
    };
    // Close the sole transport and settle the original call/permit even if
    // the browser disappears during commit or the remote request.
    let mut tx = ctx.writer.begin().await.map_err(|_| unavailable())?;
    let recorded = receipt.record(&mut tx, &ctx.database, call_id).await.map_err(|_| unavailable())?;
    tx.commit().await.map_err(|_| unavailable())?;
    if matches!(recorded.0, ResultKind::Interrupted) { return Err(unavailable()); }
    result(&ctx, &headers, user, profile, &binding, recorded).await
}

async fn transcribe(State(ctx): State<Context>, request: Request) -> Response {
    let headers = request.headers().clone();
    let user = match ctx.api.authorize(&headers, USER).await {
        Ok(caller) => caller.user_id,
        Err(denial) => return denial,
    };
    let Some(buffer) = personal::buffer().await else {
        return current_error(&ctx, &headers, StatusCode::BAD_GATEWAY, "personal_speech.provider_failed").await;
    };
    let audio = match media(request).await {
        Ok(audio) => audio,
        Err(fault) => return media_error(&ctx, &headers, fault).await,
    };
    let (active, cancelled) = oneshot::channel::<()>();
    let worker = tokio::spawn(async move {
        let _buffer = buffer;
        run(ctx, headers, user, audio, cancelled).await
    });
    let outcome = worker.await;
    drop(active);
    match outcome {
        Ok(Ok(reply) | Err(reply)) => reply,
        Err(_) => unavailable(),
    }
}
