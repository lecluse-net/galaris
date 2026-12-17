use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Multipart, State, multipart::MultipartRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use uuid::Uuid;

use super::{Profile, WebAccount, profile};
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
                "The avatar must not exceed 5 MB",
                "L’avatar ne doit pas dépasser 5 Mo",
                "头像大小不得超过 5 MB",
            ],
        ),
    )
}

async fn upload(
    State(state): State<AppState>,
    WebAccount(actor, headers): WebAccount,
    body: Result<Multipart, MultipartRejection>,
) -> Result<Json<Profile>, ApiError> {
    let malformed = || ApiError::body_validation("file", "missing", "Field required");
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
        // FormData selects the last value when the same field occurs twice.
        let declared = part.content_type().map(str::to_owned);
        let mut bytes = Vec::new();
        while let Some(chunk) = part.chunk().await.map_err(parse_error)? {
            if chunk.len() > MAX_BYTES - bytes.len() {
                return Err(too_large(&headers));
            }
            bytes.extend_from_slice(&chunk);
        }
        upload = Some((bytes, declared));
    }
    let (bytes, declared) = upload.ok_or_else(malformed)?;
    let Some(media @ ("image/png" | "image/jpeg" | "image/gif" | "image/webp")) = declared.as_deref() else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            localized(
                &headers,
                [
                    "Unsupported avatar type. Allowed types: image/gif, image/jpeg, image/png, image/webp",
                    "Type d’avatar non pris en charge. Types autorisés : image/gif, image/jpeg, image/png, image/webp",
                    "不支持此头像类型。允许的类型：image/gif, image/jpeg, image/png, image/webp",
                ],
            ),
        ));
    };
    if detect(&bytes) != Some(media) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            localized(
                &headers,
                [
                    "The selected file is not a valid supported image",
                    "Le fichier sélectionné n’est pas une image valide prise en charge",
                    "所选文件不是有效的受支持图片",
                ],
            ),
        ));
    }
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
    crate::core::events::Fact::UserAvatarChanged.commit(tx).await?;
    Ok(Json(updated))
}

async fn remove(
    State(state): State<AppState>,
    WebAccount(actor, headers): WebAccount,
) -> Result<Json<Profile>, ApiError> {
    let mut tx = state.pool.begin().await?;
    actor.lock_web_session(&mut tx, &headers).await?;
    let removed = sqlx::query("UPDATE users SET avatar=NULL, avatar_mime_type=NULL, avatar_key=NULL
        WHERE id=$1 AND (avatar IS NOT NULL OR avatar_mime_type IS NOT NULL OR avatar_key IS NOT NULL)")
        .bind(actor.user.id)
        .execute(&mut *tx)
        .await?;
    let updated = profile(&mut *tx, actor.user.id).await?;
    crate::core::events::Fact::UserAvatarRemoved.commit_if(tx, removed.rows_affected() > 0).await?;
    Ok(Json(updated))
}
