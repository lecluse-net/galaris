use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Multipart, State, multipart::MultipartRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use uuid::Uuid;

use super::{Actor, Profile, profile};
use crate::core::http::{ApiError, AppState, localized};

const MAX_BYTES: usize = 5_000_000;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/auth/me/avatar", post(upload).delete(remove))
        .layer(DefaultBodyLimit::max(MAX_BYTES + 16 * 1024))
}

fn detect(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else {
        None
    }
}

fn too_large(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        localized(
            headers,
            [
                "The avatar must be no larger than 5 MB",
                "L’avatar ne doit pas dépasser 5 Mo",
                "头像不能超过 5 MB",
            ],
        ),
    )
}

async fn upload(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Multipart, MultipartRejection>,
) -> Result<Json<Profile>, ApiError> {
    actor.require_web_session(&headers)?;
    let malformed = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Expected an avatar file");
    let parse_error = |error: axum::extract::multipart::MultipartError| {
        if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
            too_large(&headers)
        } else {
            malformed()
        }
    };
    let mut body = body.map_err(|_| malformed())?;
    let mut upload = None;
    while let Some(mut part) = body.next_field().await.map_err(parse_error)? {
        if part.name() != Some("file") {
            continue;
        }
        let declared = match part.content_type() {
            Some(value @ ("image/png" | "image/jpeg" | "image/gif" | "image/webp")) => {
                value.to_owned()
            }
            _ => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    localized(
                        &headers,
                        [
                            "Select a PNG, JPEG, GIF, or WebP avatar",
                            "Choisissez un avatar PNG, JPEG, GIF ou WebP",
                            "请选择 PNG、JPEG、GIF 或 WebP 头像",
                        ],
                    ),
                ));
            }
        };
        let mut bytes = Vec::new();
        while let Some(chunk) = part.chunk().await.map_err(parse_error)? {
            if chunk.len() > MAX_BYTES - bytes.len() {
                return Err(too_large(&headers));
            }
            bytes.extend_from_slice(&chunk);
        }
        if detect(&bytes) != Some(&declared) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                localized(
                    &headers,
                    [
                        "The avatar does not match the declared format",
                        "L’avatar ne correspond pas au format annoncé",
                        "头像与声明的格式不符",
                    ],
                ),
            ));
        }
        upload = Some((bytes, declared));
        break;
    }
    let (bytes, media) = upload.ok_or_else(malformed)?;
    let mut tx = state.pool.begin().await?;
    actor.lock_web_session(&mut tx, &headers).await?;
    sqlx::query("UPDATE users SET avatar=$2, avatar_mime_type=$3, avatar_key=$4 WHERE id=$1")
        .bind(actor.user.id)
        .bind(bytes)
        .bind(media)
        .bind(Uuid::new_v4())
        .execute(&mut *tx)
        .await?;
    let updated = profile(&mut *tx, actor.user.id).await?;
    tx.commit().await?;
    Ok(Json(updated))
}

async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Profile>, ApiError> {
    let mut tx = state.pool.begin().await?;
    actor.lock_web_session(&mut tx, &headers).await?;
    sqlx::query("UPDATE users SET avatar=NULL, avatar_mime_type=NULL, avatar_key=NULL WHERE id=$1")
        .bind(actor.user.id)
        .execute(&mut *tx)
        .await?;
    let updated = profile(&mut *tx, actor.user.id).await?;
    tx.commit().await?;
    Ok(Json(updated))
}
