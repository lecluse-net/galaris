//! Chat inbox totals for the current authenticated role and membership.

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::get,
};
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgConnection;

use super::message_router::lock_chat_grant;
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    params,
    user::Actor,
};

const ACCESS: &str = "CHAT_ACCESS";

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/api/chat/inbox", get(read))
}

#[derive(Serialize)]
struct Summary {
    unread_count: i64,
    pending_question_count: i64,
    pending_question_next_expiry: Option<DateTime<Utc>>,
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Summary>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &[ACCESS]).await?;
    let mut db = state.pool.begin().await?;
    if lock_chat_grant(&mut db, &actor, ACCESS).await?.is_none() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                &headers,
                [
                    "Chat access denied.",
                    "Accès au Chat refusé.",
                    "拒绝访问聊天。",
                ],
            ),
        ));
    }
    let configured = params::stored_value_in(&mut *db, "MESSENGER_ENABLED_CHANNELS").await?;
    let channels = enabled_channels(configured.as_deref());
    let may_decide = authorize::check_any_in(&mut *db, &actor, &["PERMISSION_DECIDE"]).await?;
    let may_edit_mail =
        may_decide && authorize::check_any_in(&mut *db, &actor, &["MAIL_EDIT"]).await?;
    let unread_count = unread(&mut db, actor.user.id).await?;
    let (pending_question_count, pending_question_next_expiry) =
        sqlx::query_as(include_str!("inbox_router/pending.sql"))
            .bind(actor.user.id)
            .bind(&channels)
            .bind(may_decide)
            .bind(may_edit_mail)
            .fetch_one(&mut *db)
            .await?;
    db.commit().await?;
    Ok(Json(Summary {
        unread_count,
        pending_question_count,
        pending_question_next_expiry,
    }))
}

fn enabled_channels(configured: Option<&str>) -> Vec<String> {
    let configured = configured.unwrap_or(r#"["internal"]"#);
    serde_json::from_str::<Vec<serde_json::Value>>(configured)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|value| match value {
            serde_json::Value::String(kind) => Some(kind),
            _ => None,
        })
        .collect()
}

/// A PWA badge and the opened inbox use the same durable unread projection.
pub(super) async fn unread(db: &mut PgConnection, user: i32) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(include_str!("inbox_router/unread_count.sql"))
        .bind(user)
        .fetch_one(db)
        .await
}

#[cfg(test)]
mod tests;
