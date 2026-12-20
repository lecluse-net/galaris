use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Multipart, Path, State, multipart::MultipartRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use uuid::Uuid;

use super::{Actor, PROFILE_COLUMNS, Profile, WebAccount, account_language, profile};
use crate::core::http::{ApiError, AppState, localized};

const MAX_BYTES: usize = 5_000_000;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/auth/avatars/{key}", get(avatar))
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
    let image = Avatar { data: bytes, content_type: media.to_owned() };
    Ok(Json(Avatar::replace(&state.pool, &actor, &headers, Some(image)).await?))
}

async fn remove(
    State(state): State<AppState>,
    WebAccount(actor, headers): WebAccount,
) -> Result<Json<Profile>, ApiError> {
    Ok(Json(Avatar::replace(&state.pool, &actor, &headers, None).await?))
}

async fn avatar(
    State(state): State<AppState>,
    Path(key): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let key = Uuid::parse_str(&key)
        .map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid avatar UUID"))?;
    let Some(Avatar { data, content_type }) = Avatar::load(&state.pool, key).await? else {
        // The avatar itself is public and immutable. Authentication only
        // contributes a language preference to the localized error.
        let actor = Actor::from_headers(&state, &headers).await.map(|(actor, _)| actor);
        let preference = actor
            .as_ref()
            .ok()
            .and_then(|actor| actor.user.language.as_deref());
        let headers = account_language(&state, preference).await?;
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                &headers,
                ["Avatar not found", "Avatar introuvable", "未找到头像"],
            ),
        ));
    };
    let content_type =
        header::HeaderValue::from_str(&content_type).map_err(|_| ApiError::internal())?;
    let mut response = data.into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, content_type);
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    Ok(response)
}

#[derive(sqlx::FromRow)]
struct Avatar {
    data: Vec<u8>,
    content_type: String,
}

impl Avatar {
    async fn load(pool: &sqlx::PgPool, key: Uuid) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as(
            "SELECT avatar AS data,avatar_mime_type AS content_type FROM public.users
             WHERE avatar_key=$1 AND avatar IS NOT NULL AND avatar_mime_type IS NOT NULL",
        )
        .bind(key)
        .fetch_optional(pool)
        .await
    }

    /// Each upload receives a new immutable key. Removing the same avatar
    /// twice returns the locked account without a second event or write.
    async fn replace(
        pool: &sqlx::PgPool,
        actor: &Actor,
        headers: &HeaderMap,
        image: Option<Self>,
    ) -> Result<Profile, ApiError> {
        use crate::core::events::Fact;
        let mut tx = pool.begin().await?;
        actor.lock_web_session(&mut tx, headers).await?;
        let (data, media, key, fact) = match image {
            Some(image) => (Some(image.data), Some(image.content_type), Some(Uuid::new_v4()), Fact::UserAvatarChanged),
            None => (None, None, None, Fact::UserAvatarRemoved),
        };
        let row: Option<Profile> = sqlx::query_as(&format!(
            "UPDATE public.users SET avatar=$2,avatar_mime_type=$3,avatar_key=$4
             WHERE id=$1 AND ($4::uuid IS NOT NULL OR avatar IS NOT NULL OR avatar_mime_type IS NOT NULL OR avatar_key IS NOT NULL)
             RETURNING {PROFILE_COLUMNS}"
        ))
        .bind(actor.user.id)
        .bind(data)
        .bind(media)
        .bind(key)
        .fetch_optional(&mut *tx)
        .await?;
        let changed = row.is_some();
        let updated = match row {
            Some(account) => account,
            None => profile(&mut *tx, actor.user.id).await?,
        };
        fact.commit_if(tx, changed).await?;
        Ok(updated)
    }
}
