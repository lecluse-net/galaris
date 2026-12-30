//! Chat inbox totals for the current authenticated role and membership.

use axum::{Json, Router, extract::State, routing::get};
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgConnection;

use super::recipients_router::authorize_snapshot;
use crate::core::{
    http::{ApiError, AppState},
    user::LocalizedAccount,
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
    LocalizedAccount(actor, headers): LocalizedAccount,
) -> Result<Json<Summary>, ApiError> {
    // Both badges and their authorization checks describe one journal snapshot.
    let mut db = authorize_snapshot(&state, &actor, &headers, &[ACCESS]).await?;
    let unread_count = unread(&mut db, actor.user.id).await?;
    let (pending_question_count, pending_question_next_expiry) =
        crate::app::messenger::native_history::questions::summary(&mut db, &actor).await?;
    db.commit().await?;
    Ok(Json(Summary {
        unread_count,
        pending_question_count,
        pending_question_next_expiry,
    }))
}

/// A PWA badge and the opened inbox use the same durable unread projection.
pub(super) async fn unread(db: &mut PgConnection, user: i32) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(include_str!("inbox_router/unread_count.sql"))
        .bind(user)
        .fetch_one(db)
        .await
}

#[cfg(test)]
#[path = "tests/inbox_router/mod.rs"]
mod tests;
