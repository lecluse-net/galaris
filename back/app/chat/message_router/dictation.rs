//! Microphone segments are transient. Only the room's agent can select the
//! transcription profile and no message, attachment or draft is created.
use super::*;
use crate::app::{llm::chat_dictation, messenger::native_history::direct_room_agent};
use axum::extract::{
    DefaultBodyLimit, Multipart,
    multipart::{MultipartError, MultipartRejection},
    rejection::PathRejection,
};

const MAX_SEGMENT: usize = 2_000_000;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/chat/rooms/{room_id}/dictation",
        post(transcribe).layer(DefaultBodyLimit::max(MAX_SEGMENT + 64 * 1024)),
    )
}

async fn transcribe(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    room: Result<Path<Uuid>, PathRejection>,
    form: Result<Multipart, MultipartRejection>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &[SEND]).await?;
    let Path(room) = room.map_err(|_| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Chat room identifier.",
        )
    })?;
    // Do not keep a database lock while reading the browser microphone upload.
    let segment = Segment::read(form.map_err(|_| invalid())?).await?;
    let denied = || ApiError::new(StatusCode::FORBIDDEN, "Chat room access denied.");
    let missing = || ApiError::new(StatusCode::NOT_FOUND, "Resource not found.");
    let mut db = state.pool.begin().await?;
    let agent = direct_room_agent(&mut db, room, actor.user.id)
        .await?
        .ok_or_else(denied)?;
    if authorize::lock_grant_language(&mut db, &actor, &[SEND]).await?.is_none()
        || !lock_human_dialogue_for_role(&mut db, agent, actor.user.id, actor.role_id).await?
    {
        return Err(denied());
    }
    if !journal::channel_enabled(&mut db).await? {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Chat is disabled.",
        ));
    }
    let target = journal::text_target(&mut db, room, actor.user.id)
        .await
        .map_err(|_| ApiError::internal())?
        .ok_or_else(missing)?;
    if target.agent_id != agent || !journal::target_enabled(&mut db, &target).await? {
        return Err(missing());
    }
    let text = chat_dictation::transcribe(
        &state,
        db,
        &actor,
        agent,
        &segment.mime,
        segment.bytes,
        segment.language,
    )
    .await?;
    Ok(Json(json!({"text": text})))
}

struct Segment {
    bytes: Vec<u8>,
    mime: String,
    language: String,
}

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid dictation segment.",
    )
}

fn too_large() -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "The dictation audio segment is too large.",
    )
}

fn multipart(error: MultipartError) -> ApiError {
    if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
        too_large()
    } else {
        invalid()
    }
}

impl Segment {
    async fn read(mut form: Multipart) -> Result<Self, ApiError> {
        let mut audio = None;
        let mut language = None;
        while let Some(mut field) = form.next_field().await.map_err(multipart)? {
            match field.name() {
                Some("audio") if audio.is_none() && field.file_name().is_some() => {
                    let mime = field
                        .content_type()
                        .unwrap_or_default()
                        .split(';')
                        .next()
                        .unwrap_or_default()
                        .trim()
                        .to_ascii_lowercase();
                    if !matches!(mime.as_str(), "audio/webm" | "audio/ogg" | "audio/mp4") {
                        return Err(ApiError::new(
                            StatusCode::UNSUPPORTED_MEDIA_TYPE,
                            "Unsupported dictation audio type.",
                        ));
                    }
                    let mut bytes = Vec::new();
                    while let Some(chunk) = field.chunk().await.map_err(multipart)? {
                        if bytes.len() + chunk.len() > MAX_SEGMENT {
                            return Err(too_large());
                        }
                        bytes.extend_from_slice(&chunk);
                    }
                    if bytes.is_empty() {
                        return Err(ApiError::new(
                            StatusCode::UNPROCESSABLE_ENTITY,
                            "The dictation audio segment is empty.",
                        ));
                    }
                    audio = Some((mime, bytes));
                }
                Some("language") if language.is_none() && field.file_name().is_none() => {
                    let raw = field.bytes().await.map_err(multipart)?;
                    let value = std::str::from_utf8(&raw).map_err(|_| invalid())?;
                    if value.chars().count() > 10 || value.chars().any(char::is_control) {
                        return Err(invalid());
                    }
                    language = Some(value.to_owned());
                }
                _ => return Err(invalid()),
            }
        }
        let (mime, bytes) = audio.ok_or_else(invalid)?;
        Ok(Self {
            bytes,
            mime,
            language: language.unwrap_or_default(),
        })
    }
}
