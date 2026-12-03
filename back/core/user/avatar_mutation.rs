//! Browser profile photo persistence and atomic invalidation.

use galaris_database::{Error, Postgres, Transaction, query, query_scalar};

use crate::profile::{PUBLIC_FIELDS, UserProfile};

pub const MAX_BYTES: usize = 5_000_000;
pub const MEDIA_TYPES: [&str; 4] = ["image/gif", "image/jpeg", "image/png", "image/webp"];

pub enum InvalidAvatar {
    MediaType,
    TooLarge,
    Content,
}

pub struct Replacement {
    bytes: Vec<u8>,
    media_type: &'static str,
}

impl Replacement {
    pub fn new(bytes: Vec<u8>, declared: Option<&str>) -> Result<Self, InvalidAvatar> {
        let media_type = MEDIA_TYPES
            .into_iter()
            .find(|media_type| Some(*media_type) == declared)
            .ok_or(InvalidAvatar::MediaType)?;
        if bytes.len() > MAX_BYTES {
            return Err(InvalidAvatar::TooLarge);
        }
        let matches = match media_type {
            "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
            "image/jpeg" => bytes.starts_with(b"\xff\xd8\xff"),
            "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
            "image/webp" => {
                bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP"
            }
            _ => false,
        };
        if !matches {
            return Err(InvalidAvatar::Content);
        }
        Ok(Self { bytes, media_type })
    }
}

/// Use the same account lock as password/refresh changes. HTTP rechecks the
/// live browser credential after acquiring it, then invalidation and avatar
/// changes are committed together before another owner mutation proceeds.
pub async fn lock_owner(tx: &mut Transaction<'_, Postgres>, user_id: i32) -> Result<bool, Error> {
    let owner = query_scalar::<_, i32>("SELECT id FROM public.users WHERE id = $1 FOR UPDATE")
        .bind(user_id)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(owner.is_some())
}

pub async fn save(
    tx: &mut Transaction<'_, Postgres>,
    user_id: i32,
    replacement: Option<Replacement>,
) -> Result<UserProfile, Error> {
    let (avatar, media_type) = match replacement {
        Some(replacement) => (Some(replacement.bytes), Some(replacement.media_type)),
        None => (None, None),
    };
    let statement = format!(
        "UPDATE public.users
        SET avatar = $2, avatar_mime_type = $3,
            avatar_key = CASE WHEN $2::bytea IS NULL THEN NULL ELSE pg_catalog.gen_random_uuid() END
        WHERE id = $1 RETURNING {PUBLIC_FIELDS}"
    );
    let row = query(&statement)
        .bind(user_id)
        .bind(avatar)
        .bind(media_type)
        .fetch_one(&mut **tx)
        .await?;
    let profile = UserProfile::from_row(row)?;
    query("SELECT pg_catalog.pg_notify('galaris_user_avatar', $1)")
        .bind(user_id.to_string())
        .execute(&mut **tx)
        .await?;
    Ok(profile)
}
