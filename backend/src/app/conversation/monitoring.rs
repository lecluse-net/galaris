//! Administrative view of inbound messages admitted to a conversation.
use axum::{
    Json, Router,
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use chrono::{Datelike, NaiveDate};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::Actor,
};

#[cfg(test)]
mod tests;

pub(crate) fn routes() -> Router<AppState> {
    super::rounds::routes().route("/api/conversations/messages", get(messages))
}

#[derive(Deserialize)]
struct Filters {
    page: Option<i64>,
    page_size: Option<i64>,
    agent_id: Option<i32>,
    status: Option<String>,
    active: Option<String>,
    errors_only: Option<String>,
    channel_kind: Option<String>,
    topic_id: Option<Uuid>,
    date_from: Option<NaiveDate>,
    date_to: Option<NaiveDate>,
    search: Option<String>,
}

fn boolean(value: Option<&str>) -> Result<Option<bool>, ()> {
    match value.map(str::to_ascii_lowercase).as_deref() {
        None => Ok(None),
        Some("true" | "1" | "yes" | "y" | "on" | "t") => Ok(Some(true)),
        Some("false" | "0" | "no" | "n" | "off" | "f") => Ok(Some(false)),
        _ => Err(()),
    }
}

async fn messages(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Filters>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    if !authorize::check_any_in(
        &mut *tx,
        &actor,
        &["CONVERSATION_ACCESS", "CONVERSATION_CONTROL"],
    )
    .await?
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                &headers,
                [
                    "Conversation access is required",
                    "L’accès aux conversations est requis",
                    "需要会话访问权限",
                ],
            ),
        ));
    }
    let global = authorize::check_any_in(&mut *tx, &actor, &["AGENT_MANAGE_ALL"]).await?;
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                &headers,
                [
                    "Invalid conversation filters",
                    "Filtres de conversation invalides",
                    "会话筛选条件无效",
                ],
            ),
        )
    };
    let Query(q) = query.map_err(|_| invalid())?;
    let page = q.page.unwrap_or(1);
    let size = q.page_size.unwrap_or(50);
    if page < 1
        || !(1..=500).contains(&size)
        || q.agent_id.is_some_and(|id| id < 1)
        || q.status.as_deref().is_some_and(|s| {
            !matches!(
                s,
                "IDLE" | "READY" | "RUNNING" | "WAITING_APPROVAL" | "PAUSED"
            )
        })
        || q.channel_kind
            .as_ref()
            .is_some_and(|v| v.contains('\0') || v.chars().count() > 100)
        || q.search
            .as_ref()
            .is_some_and(|v| v.contains('\0') || v.chars().count() > 200)
        || [q.date_from, q.date_to]
            .into_iter()
            .flatten()
            .any(|d| !(1..=9999).contains(&d.year()))
    {
        return Err(invalid());
    }
    let active = boolean(q.active.as_deref()).map_err(|_| invalid())?;
    let errors = boolean(q.errors_only.as_deref())
        .map_err(|_| invalid())?
        .unwrap_or(false);
    let pattern = q
        .search
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("%{s}%"));
    let data: Value = sqlx::query_scalar(include_str!("monitoring.sql"))
        .bind((!global).then_some(actor.user.id))
        .bind(q.agent_id)
        .bind(q.channel_kind.filter(|s| !s.is_empty()))
        .bind(q.topic_id)
        .bind(q.date_from)
        .bind(q.date_to)
        .bind(pattern)
        .bind(q.status)
        .bind(active)
        .bind(errors)
        .bind(page)
        .bind(size)
        .bind((page - 1).saturating_mul(size))
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(data))
}
