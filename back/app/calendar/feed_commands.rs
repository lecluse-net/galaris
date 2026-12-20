use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use chrono::{TimeDelta, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    event_read, event_store, feeds,
    router::{begin, begin_edit, invalid, missing},
};
use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NewFeed {
    connection_id: i32,
    label: String,
    owner_label: Option<String>,
    #[serde(default = "timezone")]
    timezone: String,
    #[serde(default = "enabled", rename = "active")]
    _active: bool,
    #[serde(default = "enabled", rename = "actions_enabled")]
    _actions_enabled: bool,
    #[serde(default, rename = "source_kind")]
    _source_kind: Kind,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    #[default]
    Internal,
}
fn timezone() -> String {
    "Europe/Paris".into()
}
fn enabled() -> bool {
    true
}

pub(super) async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(data): Json<NewFeed>,
) -> Result<StatusCode, ApiError> {
    if data.connection_id <= 0
        || !(1..=200).contains(&data.label.chars().count())
        || data
            .owner_label
            .as_ref()
            .is_some_and(|s| s.chars().count() > 200)
    {
        return Err(invalid("Invalid Calendar settings"));
    }
    data.timezone
        .parse::<chrono_tz::Tz>()
        .map_err(|_| invalid("Unknown IANA timezone"))?;
    let (mut tx, global) = begin_edit(&state, &actor, &headers).await?;
    let account = feeds::lock_account(&mut tx, data.connection_id, actor.user.id, global)
        .await?
        .ok_or_else(|| missing("Calendar connection not found"))?;
    if !account.native && !account.external {
        return Err(invalid("Connection is not a Calendar connection"));
    }
    if !account.active {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Calendar connection is inactive",
        ));
    }
    Err(invalid(
        "Each user and agent has one built-in calendar. Additional calendars require an external connection.",
    ))
}

pub(super) async fn update(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(data): Json<feeds::Changes>,
) -> Result<Json<feeds::View>, ApiError> {
    if data
        .label
        .as_ref()
        .is_some_and(|s| !(1..=200).contains(&s.chars().count()))
        || data
            .owner_label
            .as_ref()
            .and_then(Option::as_ref)
            .is_some_and(|s| s.chars().count() > 200)
    {
        return Err(invalid("Invalid Calendar label length"));
    }
    let (mut tx, global) = begin_edit(&state, &actor, &headers).await?;
    let facts = feeds::update(
        &mut tx, id, actor.user.id, global, data, state.encryption.as_deref(),
    ).await?;
    let views = feeds::list(&mut tx, actor.user.id, global, None, None, Some(id)).await?;
    let result = views
        .into_iter()
        .next()
        .ok_or_else(|| missing("Calendar not found"))?
        .project(state.encryption.as_deref(), true)?;
    crate::core::events::commit(tx, facts).await?;
    Ok(Json(result))
}

pub(super) async fn delete(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    let (mut tx, global) = begin_edit(&state, &actor, &headers).await?;
    let feed = event_store::feed(&mut tx, id, actor.user.id, global, true).await?;
    if feed.personal_default() {
        return Err(invalid("The default personal agenda cannot be deleted"));
    }
    feeds::delete(&mut tx, id, actor.user.id).await?;
    crate::core::events::Fact::CalendarDeleted.commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn test(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    let (mut tx, global) = begin(&state, &actor, &headers, true).await?;
    let feed = event_store::feed(&mut tx, id, actor.user.id, global, true).await?;
    if !feed.connection_active || !feed.active {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Calendar is inactive"));
    }
    let run = feeds::request_sync(&mut tx, &feed).await?;
    let now = Utc::now();
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let ok = !feed.stale(now);
    let events = event_read::window(
        &mut tx,
        key,
        &[feed],
        now,
        now + TimeDelta::days(30),
        Some(&[id]),
    )
    .await?;
    let next:Vec<_>=events.items.into_iter().take(3).map(|event| json!({"uid":event["uid"],
        "summary":event["summary"],"start":event["start"],"end":event["end"],"all_day":event["all_day"]})).collect();
    tx.commit().await?;
    Ok(Json(
        json!({"calendar_id":id,"ok":ok,"sync_run_id":run,"events_seen":events.total,"next_events":next}),
    ))
}
