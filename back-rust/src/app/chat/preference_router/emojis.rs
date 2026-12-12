//! Composer preferences follow the authenticated human across rooms and roles.

use super::*;
use crate::core::user::LocalizedAccount;
use axum::routing::get;

const LIMIT: i64 = 25;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/chat/emojis/frequent", get(frequent))
        .route("/api/chat/emojis/usage", post(record))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Usage {
    emoji: String,
}

#[derive(Serialize)]
struct Frequent {
    items: Vec<String>,
    limit: i64,
}

// Match the historical Chat repertoire, including joined sequences and keycaps.
fn accepted(value: &str) -> bool {
    !value.chars().any(|c| c.is_whitespace() || matches!(c as u32, 0 | 0x1c..=0x1f))
        && value.chars().any(|c| matches!(c as u32,
            0xa9 | 0xae | 0x203c | 0x2049 | 0x20e3 | 0x2122 | 0x2139 | 0x3030 | 0x303d |
            0x3297 | 0x3299 | 0x2190..=0x23ff | 0x25a0..=0x27bf | 0x2b00..=0x2bff | 0x1f000..=0x1faff))
}

async fn frequent(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
) -> Result<Json<Frequent>, ApiError> {
    let db = authorized(&state, &actor, &headers).await?;
    list(db, actor.user.id).await
}

async fn record(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    input: Result<Json<Usage>, JsonRejection>,
) -> Result<Json<Frequent>, ApiError> {
    let mut db = authorized(&state, &actor, &headers).await?;
    let Json(usage) = input.map_err(|_| invalid(&headers))?;
    if usage.emoji.is_empty() {
        return Err(ApiError::body_validation(
            "emoji",
            "string_too_short",
            "String should have at least 1 character",
        ));
    }
    if usage.emoji.chars().count() > 64 {
        return Err(ApiError::body_validation(
            "emoji",
            "string_too_long",
            "String should have at most 64 characters",
        ));
    }
    if !accepted(&usage.emoji) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid emoji.",
        ));
    }
    sqlx::query(
        "INSERT INTO public.chat_emoji_usages AS usage (user_id, emoji)
         VALUES ($1, $2) ON CONFLICT (user_id, emoji)
         DO UPDATE SET usage_count = usage.usage_count + 1, last_used_at = now()",
    )
    .bind(actor.user.id)
    .bind(usage.emoji)
    .execute(&mut *db)
    .await?;
    list(db, actor.user.id).await
}

async fn list(mut db: Tx, user: i32) -> Result<Json<Frequent>, ApiError> {
    let items = sqlx::query_scalar(
        "SELECT emoji FROM public.chat_emoji_usages WHERE user_id = $1
         ORDER BY usage_count DESC, last_used_at DESC, emoji LIMIT $2",
    )
    .bind(user)
    .bind(LIMIT)
    .fetch_all(&mut *db)
    .await?;
    db.commit().await?;
    Ok(Json(Frequent {
        items,
        limit: LIMIT,
    }))
}
