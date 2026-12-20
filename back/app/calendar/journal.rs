//! Read the durable event revisions, instructions and provider synchronization journal.

use axum::{
    Json,
    extract::{Path, Query, State},
    http::HeaderMap,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgConnection, types::Json as DbJson};
use uuid::Uuid;

use super::{
    ical_wire,
    router::{begin, invalid, missing, page_size},
};
use crate::{
    app::services::management_read::is_sealed_connection_value,
    core::{
        http::{ApiError, AppState},
        params::crypto::Encryption,
        user::Actor,
    },
};

enum JournalEntry {
    Synchronization,
    Revisions(Uuid),
    Actions(Uuid),
}

/// A shared appointment never grants access to the owner's whole journal.
struct Journal<'a> {
    db: &'a mut PgConnection,
    calendar: i32,
    user: i32,
    global: bool,
    key: Option<&'a Encryption>,
}

impl<'a> Journal<'a> {
    fn new(db: &'a mut PgConnection, calendar: i32, user: i32, global: bool, key: Option<&'a Encryption>) -> Self {
        Self { db, calendar, user, global, key }
    }

    async fn require(&mut self, entry: JournalEntry) -> Result<(), ApiError> {
        let (event, historical, agent_only) = match entry {
            JournalEntry::Synchronization => (None, false, false),
            JournalEntry::Revisions(id) => (Some(id), true, false),
            JournalEntry::Actions(id) => (Some(id), false, true),
        };
        let visible: Option<bool> = sqlx::query_scalar(
            "SELECT $4::uuid IS NULL OR EXISTS(
                SELECT FROM public.calendar_events e
                WHERE e.calendar_id=f.id AND e.id=$4 AND ($5 OR e.deleted_at IS NULL))
             FROM public.calendar_feeds f
             JOIN public.connections c ON c.id=f.connection_id
             LEFT JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
             WHERE f.id=$1 AND f.deleted_at IS NULL AND (
                 (a.id IS NOT NULL AND (a.user_id=$2 OR $3)) OR
                 (NOT $6 AND c.active AND c.user_id=$2))",
        )
        .bind(self.calendar).bind(self.user).bind(self.global).bind(event).bind(historical).bind(agent_only)
        .fetch_optional(&mut *self.db).await?;
        match visible {
            None => Err(missing("Calendar not found")),
            Some(false) => Err(missing("Calendar event not found")),
            Some(true) => Ok(()),
        }
    }

    async fn revisions(mut self, event: Uuid, page: Page) -> Result<Vec<Revision>, ApiError> {
        self.require(JournalEntry::Revisions(event)).await?;
        let mut result: Vec<Revision> = sqlx::query_as(
            "SELECT contact_id,process_definition_id,revision,deleting AS deleted,created_at,
                    content_encrypted AS ical
             FROM public.calendar_event_revisions WHERE event_id=$1 ORDER BY revision DESC
             OFFSET $2 LIMIT $3",
        )
        .bind(event)
        .bind(page.skip)
        .bind(page.limit)
        .fetch_all(&mut *self.db)
        .await?;
        for row in &mut result {
            row.ical = decrypt(std::mem::take(&mut row.ical), self.key)?;
        }
        Ok(result)
    }

    async fn conflicts(mut self, page: Page) -> Result<Vec<Conflict>, ApiError> {
        self.require(JournalEntry::Synchronization).await?;
        let mut result: Vec<Conflict> = sqlx::query_as(
            "SELECT id AS event_id,uid,revision,deleted_at IS NOT NULL AS local_deleted,
                    remote_content_encrypted IS NULL AS remote_deleted,content_encrypted AS local_ical,
                    remote_content_encrypted AS remote_ical,recurring
             FROM public.calendar_events WHERE calendar_id=$1 AND conflict
             ORDER BY id OFFSET $2 LIMIT $3",
        )
        .bind(self.calendar)
        .bind(page.skip)
        .bind(page.limit)
        .fetch_all(&mut *self.db)
        .await?;
        let recurring: Vec<_> = result
            .iter()
            .filter(|row| row.recurring)
            .map(|row| row.event_id)
            .collect();
        let mut exceptions = std::collections::BTreeMap::<Uuid, Vec<String>>::new();
        if !recurring.is_empty() {
            for (event, content) in sqlx::query_as::<_, (Uuid, String)>(
                "SELECT event_id,content_encrypted FROM public.calendar_event_exceptions
                 WHERE event_id=ANY($1) ORDER BY event_id,recurrence_key",
            )
            .bind(&recurring)
            .fetch_all(&mut *self.db)
            .await?
            {
                exceptions
                    .entry(event)
                    .or_default()
                    .push(decrypt(content, self.key)?);
            }
        }
        for row in &mut result {
            let local = decrypt(
                std::mem::take(&mut row.local_ical),
                self.key,
            )?;
            row.local_ical = if row.recurring {
                ical_wire::join(local, exceptions.remove(&row.event_id).unwrap_or_default())
                    .map_err(|_| invalid("Invalid stored iCalendar resource"))?
            } else {
                local
            };
            row.remote_ical = row
                .remote_ical
                .take()
                .map(|value| decrypt(value, self.key))
                .transpose()?;
        }
        Ok(result)
    }

    async fn actions(mut self, event: Uuid) -> Result<Vec<Action>, ApiError> {
        self.require(JournalEntry::Actions(event)).await?;
        event_actions(self.db, event, self.key).await
    }

    async fn runs(mut self, run_id: Option<Uuid>, page: Page) -> Result<Vec<Run>, ApiError> {
        self.require(JournalEntry::Synchronization).await?;
        let mut result: Vec<Run> = sqlx::query_as(
            "SELECT id,stage,state,operation_id,error_category,http_status,error_location,started_at,
                    finished_at,progress
             FROM public.calendar_sync_runs WHERE calendar_id=$1 AND ($2::uuid IS NULL OR id=$2)
             ORDER BY started_at DESC,id DESC OFFSET $3 LIMIT $4",
        )
        .bind(self.calendar)
        .bind(run_id)
        .bind(page.skip)
        .bind(page.limit)
        .fetch_all(&mut *self.db)
        .await?;
        for row in &mut result {
            if !matches!(row.state.as_str(), "queued" | "running") {
                row.progress.steps.clear();
                row.progress.network_phase = None;
                row.progress.transfer_completed = 0;
                row.progress.transfer_total = None;
            }
        }
        Ok(result)
    }
}

pub(super) fn decrypt(value: String, key: Option<&Encryption>) -> Result<String, ApiError> {
    if is_sealed_connection_value(&value) {
        return key
            .ok_or_else(ApiError::internal)?
            .decrypt(&value)
            .map_err(|_| ApiError::internal());
    }
    Ok(value)
}

#[derive(Deserialize)]
pub(super) struct Page {
    #[serde(default)]
    skip: i64,
    #[serde(default = "page_size")]
    limit: i64,
}

impl Page {
    fn checked(self) -> Result<Self, ApiError> {
        if self.skip < 0 || !(1..=500).contains(&self.limit) {
            return Err(invalid("Invalid Calendar page"));
        }
        Ok(self)
    }
}

#[derive(Serialize, FromRow)]
pub(super) struct Revision {
    contact_id: Option<Uuid>,
    process_definition_id: Option<i32>,
    revision: i32,
    deleted: bool,
    created_at: DateTime<Utc>,
    ical: String,
}

pub(super) async fn history(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, event)): Path<(i32, Uuid)>,
    Query(page): Query<Page>,
) -> Result<Json<Vec<Revision>>, ApiError> {
    let page = page.checked()?;
    let (mut tx, global) = begin(&state, &actor, &headers, false).await?;
    let result = Journal::new(&mut tx, id, actor.user.id, global, state.encryption.as_deref()).revisions(event, page).await?;
    tx.commit().await?;
    Ok(Json(result))
}

#[derive(Serialize, FromRow)]
pub(super) struct Conflict {
    event_id: Uuid,
    uid: String,
    revision: i32,
    local_deleted: bool,
    remote_deleted: bool,
    local_ical: String,
    remote_ical: Option<String>,
    #[serde(skip)]
    recurring: bool,
}

pub(super) async fn conflicts(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(page): Query<Page>,
) -> Result<Json<Vec<Conflict>>, ApiError> {
    let page = page.checked()?;
    let (mut tx, global) = begin(&state, &actor, &headers, false).await?;
    let result = Journal::new(&mut tx, id, actor.user.id, global, state.encryption.as_deref()).conflicts(page).await?;
    tx.commit().await?;
    Ok(Json(result))
}

#[derive(Serialize, FromRow)]
pub(super) struct Action {
    id: Uuid,
    event_id: Uuid,
    recurrence_key: Option<String>,
    anchor: String,
    offset_minutes: i32,
    instructions: String,
    active: bool,
    revision: i32,
    max_lateness_minutes: i32,
}

pub(super) async fn actions(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, event)): Path<(i32, Uuid)>,
) -> Result<Json<Vec<Action>>, ApiError> {
    let (mut tx, global) = begin(&state, &actor, &headers, false).await?;
    let result = Journal::new(&mut tx, id, actor.user.id, global, state.encryption.as_deref()).actions(event).await?;
    tx.commit().await?;
    Ok(Json(result))
}

pub(super) async fn event_actions(
    db: &mut PgConnection,
    event: Uuid,
    key: Option<&Encryption>,
) -> Result<Vec<Action>, ApiError> {
    let mut result: Vec<Action> = sqlx::query_as(
        "SELECT id,event_id,recurrence_key,anchor,offset_minutes,instructions_encrypted AS instructions,
                active,revision,max_lateness_minutes
         FROM public.calendar_actions WHERE event_id=$1 AND deleted_at IS NULL
         ORDER BY created_at,id",
    ).bind(event).fetch_all(db).await?;
    for row in &mut result {
        row.instructions = decrypt(std::mem::take(&mut row.instructions), key)?;
    }
    Ok(result)
}

#[derive(Deserialize)]
pub(super) struct RunPage {
    #[serde(default)]
    skip: i64,
    #[serde(default = "page_size")]
    limit: i64,
    run_id: Option<Uuid>,
}

#[derive(Serialize, Deserialize)]
struct Step {
    stage: String,
    started_at: DateTime<Utc>,
    #[serde(default)]
    finished_at: Option<DateTime<Utc>>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Progress {
    calendar_changed: bool,
    steps: Vec<Step>,
    server_reached: bool,
    network_phase: Option<String>,
    http_requests: u64,
    last_http_status: Option<i32>,
    calendars: u64,
    downloaded: u64,
    download_total: Option<u64>,
    applied: u64,
    apply_total: Option<u64>,
    uploaded: u64,
    upload_total: Option<u64>,
    upload_succeeded: u64,
    conflicts: u64,
    deleted: u64,
    bytes_received: u64,
    bytes_sent: u64,
    transfer_completed: u64,
    transfer_total: Option<u64>,
}

#[derive(Serialize, FromRow)]
pub(super) struct Run {
    id: Uuid,
    stage: String,
    state: String,
    operation_id: Option<Uuid>,
    error_category: Option<String>,
    http_status: Option<i32>,
    error_location: Option<String>,
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    progress: DbJson<Progress>,
}

pub(super) async fn sync_runs(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(filter): Query<RunPage>,
) -> Result<Json<Vec<Run>>, ApiError> {
    let page = Page {
        skip: filter.skip,
        limit: filter.limit,
    }
    .checked()?;
    let (mut tx, global) = begin(&state, &actor, &headers, false).await?;
    let result = Journal::new(&mut tx, id, actor.user.id, global, state.encryption.as_deref()).runs(filter.run_id, page).await?;
    tx.commit().await?;
    Ok(Json(result))
}
