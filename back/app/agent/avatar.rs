//! Agent avatars and their live directory visibility.

use std::io::Cursor;

use axum::{
    Router,
    extract::{DefaultBodyLimit, Multipart, Path, State, multipart::MultipartRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Rgb, RgbImage, RgbaImage};
use sha2::{Digest, Sha256};

use crate::core::{
    authorize,
    events::Fact,
    http::{ApiError, AppState, localized},
    user::Actor,
};

pub(crate) mod generation;

const EDIT: &[&str] = &["AGENT_EDIT"];
const GLOBAL: &[&str] = &["AGENT_MANAGE_ALL"];
pub(super) const MAX_BYTES: usize = 15 * 1024 * 1024;
const MAX_SIDE: u32 = 8192;
const MAX_PIXELS: u64 = 16_000_000;
const STORED_SIDE: u32 = 500;

/// Directory profiles are readable by any live agent. Return only whether
/// the current photo still attests the digest, never the image bytes.
pub(crate) fn media_source_sql() -> &'static str {
    r#"SELECT FROM public.agents profile
       WHERE profile.id = CASE
           WHEN source.uri COLLATE "C" ~ '^galaris://agent/[0-9]+/avatar$'
            AND pg_input_is_valid(split_part(source.uri, '/', 4), 'integer')
           THEN split_part(source.uri, '/', 4)::integer END
         AND profile.id > 0 AND profile.deleted_at IS NULL
         AND encode(sha256(profile.avatar), 'hex') = source.digest
         AND EXISTS (SELECT FROM public.agents actor WHERE actor.id=$1 AND actor.deleted_at IS NULL)"#
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/agents/{id}/avatar", post(upload).delete(remove))
        .layer(DefaultBodyLimit::max(MAX_BYTES + 16 * 1024))
        .merge(generation::availability())
        .merge(generation::routes())
}

async fn upload(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    body: Result<Multipart, MultipartRejection>,
) -> Result<StatusCode, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, EDIT).await?;
    // Avoid reading and decoding an image for a target the caller cannot edit.
    // The subsequent locked check is authoritative if access changes meanwhile.
    let global = authorize::check_any(&state.pool, &actor, GLOBAL).await?;
    let manager: Option<i32> =
        sqlx::query_scalar("SELECT user_id FROM public.agents WHERE id=$1 AND deleted_at IS NULL")
            .bind(id)
            .fetch_optional(&state.pool)
            .await?;
    require_target(global, manager, actor.user.id, &headers)?;

    let malformed = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                &headers,
                [
                    "Expected an avatar file",
                    "Un fichier d’avatar est requis",
                    "需要头像文件",
                ],
            ),
        )
    };
    let invalid = || {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            localized(
                &headers,
                [
                    "Choose a valid JPEG, PNG, GIF or WebP avatar up to 15 MiB and 16 million pixels",
                    "Choisissez un avatar JPEG, PNG, GIF ou WebP valide, de 15 Mio et 16 millions de pixels au maximum",
                    "请选择有效的 JPEG、PNG、GIF 或 WebP 头像，不超过 15 MiB 和 1600 万像素",
                ],
            ),
        )
    };
    let mut body = body.map_err(|_| malformed())?;
    let part_error = |error: axum::extract::multipart::MultipartError| {
        if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
            invalid()
        } else {
            malformed()
        }
    };
    let mut bytes = None;
    while let Some(mut part) = body.next_field().await.map_err(part_error)? {
        if part.name() != Some("file") {
            continue;
        }
        if bytes.is_some() {
            return Err(malformed());
        }
        if !matches!(
            part.content_type(),
            Some("image/jpeg" | "image/png" | "image/gif" | "image/webp")
        ) {
            return Err(invalid());
        }
        let mut content = Vec::new();
        while let Some(chunk) = part.chunk().await.map_err(part_error)? {
            if chunk.len() > MAX_BYTES - content.len() {
                return Err(invalid());
            }
            content.extend_from_slice(&chunk);
        }
        bytes = Some(content);
    }
    let bytes = bytes.ok_or_else(malformed)?;
    let normalized = tokio::task::spawn_blocking(move || normalize(&bytes))
        .await
        .map_err(|_| ApiError::internal())?
        .ok_or_else(invalid)?;
    write(state, actor, headers, id, Some(normalized)).await
}

async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, EDIT).await?;
    write(state, actor, headers, id, None).await
}

async fn write(
    state: AppState,
    actor: Actor,
    headers: HeaderMap,
    id: i32,
    avatar: Option<Vec<u8>>,
) -> Result<StatusCode, ApiError> {
    let mut tx = state.pool.begin().await?;
    actor.lock_grant(&mut tx, &headers, EDIT).await?;
    let global = authorize::lock_any(&mut tx, actor.user.id, actor.role_id, GLOBAL).await?;
    let previous: Option<(i32, bool)> = sqlx::query_as(
        "SELECT user_id, sha256(avatar) IS DISTINCT FROM $2::bytea
         FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR NO KEY UPDATE",
    )
    .bind(id)
    .bind(avatar.as_deref().map(|bytes| Sha256::digest(bytes).to_vec()))
    .fetch_optional(&mut *tx)
    .await?;
    require_target(global, previous.map(|v| v.0), actor.user.id, &headers)?;
    let fact = if avatar.is_some() { Fact::AgentAvatarChanged } else { Fact::AgentAvatarRemoved };
    // Optimistic portrait publication must lose even to a same-bytes upload
    // or a clear that finds the avatar already empty.
    replace_avatar_in(&mut tx, id, actor.user.id, avatar).await?;
    fact.commit_if(tx, previous.is_some_and(|v| v.1)).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn replace_avatar_in(
    tx: &mut sqlx::PgConnection,
    id: i32,
    actor: i32,
    avatar: Option<Vec<u8>>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.agents SET avatar=$2,updated_by=$3,
                 updated_at=greatest(clock_timestamp(),updated_at+interval '1 microsecond')
                 WHERE id=$1",
    )
    .bind(id)
    .bind(avatar)
    .bind(actor)
    .execute(tx)
    .await?;
    Ok(())
}

fn require_target(
    global: bool,
    manager: Option<i32>,
    actor: i32,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    if !global && manager != Some(actor) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                headers,
                [
                    "The agent is outside your management scope",
                    "Cet agent n’est pas dans votre périmètre de gestion",
                    "此智能体不在您的管理范围内",
                ],
            ),
        ));
    }
    if manager.is_none() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                headers,
                ["Agent not found", "Agent introuvable", "未找到智能体"],
            ),
        ));
    }
    Ok(())
}

pub(super) fn normalize(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.is_empty() || bytes.len() > MAX_BYTES {
        return None;
    }
    let format = image::guess_format(bytes).ok()?;
    let image = match format {
        ImageFormat::Gif => decode_gif(bytes)?,
        ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP => {
            let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(MAX_SIDE);
            limits.max_image_height = Some(MAX_SIDE);
            limits.max_alloc = Some(160 * 1024 * 1024);
            reader.limits(limits);
            let mut decoder = reader.into_decoder().ok()?;
            dimensions(decoder.dimensions())?;
            let orientation = decoder.orientation().ok()?;
            let mut image = DynamicImage::from_decoder(decoder).ok()?;
            image.apply_orientation(orientation);
            image
        }
        _ => return None,
    };
    let rgba = if image.width().max(image.height()) > STORED_SIDE {
        DynamicImage::ImageRgba8(image.into_rgba8())
            .resize(
                STORED_SIDE,
                STORED_SIDE,
                image::imageops::FilterType::Lanczos3,
            )
            .into_rgba8()
    } else {
        image.into_rgba8()
    };
    let rgb = RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let a = u32::from(a);
        Rgb([r, g, b]
            .map(|component| ((u32::from(component) * a + 255 * (255 - a) + 127) / 255) as u8))
    });
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85)
        .encode_image(&rgb)
        .ok()?;
    Some(jpeg)
}

fn dimensions((width, height): (u32, u32)) -> Option<()> {
    (width > 0
        && height > 0
        && width.max(height) <= MAX_SIDE
        && u64::from(width) * u64::from(height) <= MAX_PIXELS)
        .then_some(())
}

fn decode_gif(bytes: &[u8]) -> Option<DynamicImage> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    options.check_frame_consistency(true);
    options.set_memory_limit(gif::MemoryLimit::Bytes((MAX_PIXELS * 4).try_into().ok()?));
    let mut reader = options.read_info(Cursor::new(bytes)).ok()?;
    let (width, height) = (u32::from(reader.width()), u32::from(reader.height()));
    dimensions((width, height))?;
    let frame = reader.read_next_frame().ok()??;
    let frame_image = RgbaImage::from_raw(
        frame.width.into(),
        frame.height.into(),
        frame.buffer.to_vec(),
    )?;
    let mut canvas = RgbaImage::new(width, height);
    image::imageops::replace(
        &mut canvas,
        &frame_image,
        frame.left.into(),
        frame.top.into(),
    );
    Some(DynamicImage::ImageRgba8(canvas))
}

#[cfg(test)]
mod tests;
