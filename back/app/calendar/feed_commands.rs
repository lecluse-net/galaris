use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use chrono::{TimeDelta, Utc};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use uuid::Uuid;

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
        "Each agent has one automatic personal agenda; additional calendars must come from external Tools",
    ))
}

fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    Ok(Some(Option::deserialize(d)?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Update {
    label: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    owner_label: Option<Option<String>>,
    active: Option<bool>,
    actions_enabled: Option<bool>,
}

pub(super) async fn update(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(data): Json<Update>,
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
    let before = event_store::feed(&mut tx, id, actor.user.id, global, true).await?;
    if !before.connection_active {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Calendar connection is inactive",
        ));
    }
    if data.active == Some(false) && is_personal_default(&mut tx, id).await? {
        return Err(invalid("The default personal agenda cannot be disabled"));
    }
    use crate::core::events::Fact;
    let mut facts = Vec::new();
    if let Some(active) = data.active && active != before.active {
        facts.push(if active { Fact::CalendarEnabled } else { Fact::CalendarDisabled });
    }
    if !facts.is_empty()
        || data.label.as_ref().is_some_and(|label| label != &before.label)
        || data.owner_label.as_ref().is_some_and(|owner| owner != &before.owner_label)
        || data.actions_enabled.is_some_and(|enabled| enabled != before.actions_enabled)
    {
        facts.push(Fact::CalendarUpdated);
    }
    sqlx::query(
        "UPDATE public.calendar_feeds SET label=COALESCE($2,label),
             owner_label=CASE WHEN $3 THEN $4 ELSE owner_label END, active=COALESCE($5,active),
             actions_enabled=COALESCE($6,actions_enabled),updated_at=clock_timestamp(),updated_by=$7
         WHERE id=$1",
    )
    .bind(id)
    .bind(data.label)
    .bind(data.owner_label.is_some())
    .bind(data.owner_label.flatten())
    .bind(data.active)
    .bind(data.actions_enabled)
    .bind(actor.user.id)
    .execute(&mut *tx)
    .await?;
    if data.actions_enabled.is_some() {
        let feed = event_store::feed(&mut tx, id, actor.user.id, global, false).await?;
        let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
        let ids:Vec<Uuid>=sqlx::query_scalar("SELECT id FROM public.calendar_events WHERE calendar_id=$1 AND deleted_at IS NULL ORDER BY id")
            .bind(id).fetch_all(&mut *tx).await?;
        for event_id in ids {
            let event = event_store::by_id(&mut tx, id, event_id, true).await?;
            if !event.deleted {
                let document = event_store::document(&mut tx, &event, key).await?;
                event_store::project_revision(&mut tx, &feed, &event, &document, key).await?;
            }
        }
    }
    let views = feeds::list(&mut tx, actor.user.id, global, None, None, Some(id)).await?;
    let result = views
        .into_iter()
        .next()
        .ok_or_else(|| missing("Calendar not found"))?
        .project(state.encryption.as_deref(), true)?;
    crate::core::events::commit(tx, facts).await?;
    Ok(Json(result))
}

async fn is_personal_default(db: &mut sqlx::PgConnection, id: i32) -> Result<bool, ApiError> {
    Ok(sqlx::query_scalar(
        "SELECT is_default AND source_kind='internal' FROM public.calendar_feeds WHERE id=$1",
    )
    .bind(id)
    .fetch_one(db)
    .await?)
}

pub(super) async fn delete(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    let (mut tx, global) = begin_edit(&state, &actor, &headers).await?;
    event_store::feed(&mut tx, id, actor.user.id, global, true).await?;
    if is_personal_default(&mut tx, id).await? {
        return Err(invalid("The default personal agenda cannot be deleted"));
    }
    sqlx::query(
        "UPDATE public.calendar_feeds SET deleted_at=clock_timestamp(),deleted_by=$2,
          lease_token=NULL,lease_expires_at=NULL WHERE id=$1",
    )
    .bind(id)
    .bind(actor.user.id)
    .execute(&mut *tx)
    .await?;
    crate::app::connection::resources::forget_calendar(&mut tx, id, None).await?;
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
    let mut run: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM public.calendar_sync_runs
         WHERE calendar_id=$1 AND state IN ('queued','running') ORDER BY started_at DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    if run.is_none() && feed.source_kind != "internal" {
        let id_run = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO public.calendar_sync_runs(id,calendar_id,source_revision,stage,state)
            SELECT $2,id,source_revision,'queued','queued' FROM public.calendar_feeds WHERE id=$1",
        )
        .bind(id)
        .bind(id_run)
        .execute(&mut *tx)
        .await?;
        run = Some(id_run);
    }
    sqlx::query(
        "UPDATE public.calendar_feeds SET sync_requested=true,next_sync_at=NULL WHERE id=$1",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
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
