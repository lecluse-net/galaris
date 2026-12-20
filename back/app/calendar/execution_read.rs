//! Reminder history and summaries. Execution details remain owned by Work and Process.

use std::collections::BTreeMap;

use axum::{
    Json,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use super::{
    journal::decrypt,
    router::{begin, begin_execution, invalid, missing, page_size},
};
use crate::{
    app::{process::scheduled_status as process, work::scheduled_status as work},
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};

// Snapshot the actual projection in the write transaction. An implicit start,
// another action and a manual relaunch are never proof of a requested alarm.
pub(super) async fn next_trigger(
    db: &mut PgConnection,
    event: Uuid,
    action: Option<Uuid>,
) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT min(t.occurrence_at) FROM public.calendar_triggers t
         JOIN public.calendar_events e ON e.id=t.event_id AND e.revision=t.event_revision
         JOIN public.calendar_feeds f ON f.id=e.calendar_id AND f.id=t.calendar_id
         JOIN public.connections c ON c.id=f.connection_id
         WHERE e.id=$1 AND e.deleted_at IS NULL AND NOT e.conflict
           AND c.active AND f.active AND f.actions_enabled AND f.deleted_at IS NULL
           AND t.status='scheduled' AND t.completed_at IS NULL AND t.launch_number=0
           AND t.work_id IS NULL AND t.process_run_id IS NULL AND t.occurrence_at>clock_timestamp()
           AND CASE WHEN $2::uuid IS NULL THEN t.action_key LIKE 'ical:%'
                    ELSE t.action_key=$2::uuid::text END",
    )
    .bind(event)
    .bind(action)
    .fetch_one(db)
    .await
}

pub(super) async fn lock_action_revision(
    db: &mut PgConnection,
    event: Uuid,
    action: Uuid,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT revision FROM public.calendar_actions
         WHERE id=$1 AND event_id=$2 AND deleted_at IS NULL FOR SHARE",
    ).bind(action).bind(event).fetch_optional(db).await
}

/// Both summaries and reminder pages use the same authorized agent and
/// transaction when consulting Work and Process delivery receipts.
struct History<'a> {
    db: &'a mut PgConnection,
    connection: i32,
    agent: i32,
}

impl<'a> History<'a> {
    async fn open(
        db: &'a mut PgConnection,
        connection: i32,
        user: i32,
        global: bool,
    ) -> Result<Self, ApiError> {
        let (agent, calendar): (i32, bool) = sqlx::query_as(
            "SELECT a.id,(s.code='calendar' OR (s.calendar_config IS NOT NULL AND s.calendar_config <> 'null'::jsonb))
             FROM public.connections c JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
             JOIN public.services s ON s.id=c.service_id
             WHERE c.id=$1 AND (a.user_id=$2 OR $3)",
        ).bind(connection).bind(user).bind(global).fetch_optional(&mut *db).await?
            .ok_or_else(|| missing("Calendar connection not found"))?;
        if !calendar {
            return Err(invalid("Connection is not a Calendar connection"));
        }
        Ok(Self { db, connection, agent })
    }

    async fn reminders(
        self,
        filter: ReminderFilter,
        key: Option<&crate::core::params::crypto::Encryption>,
        process_links: bool,
    ) -> Result<ReminderPage, ApiError> {
        const FILTER: &str = " FROM public.calendar_triggers t
            JOIN public.calendar_feeds f ON f.id=t.calendar_id AND f.deleted_at IS NULL
            WHERE f.connection_id=$1 AND ($2::uuid IS NULL OR t.event_id=$2)
              AND ($3::text IS NULL OR t.recurrence_key=$3)";
        let total: i64 = sqlx::query_scalar(&format!("SELECT count(*){FILTER}"))
            .bind(self.connection)
            .bind(filter.event_id)
            .bind(&filter.recurrence_key)
            .fetch_one(&mut *self.db)
            .await?;
        if filter.skip >= total {
            return Ok(ReminderPage { items: Vec::new(), total });
        }
        let rows = sqlx::query_as::<_, ReminderRow>(&format!(
            "SELECT t.id,t.calendar_id,f.label AS calendar_label,t.event_id,t.event_uid,
                    t.occurrence_at AS reminder_at,t.recurrence_key,t.action_key,t.error_message AS reason,
                    t.dispatch_encrypted,t.work_id,t.process_run_id,t.status AS dispatch_status
             {FILTER} ORDER BY t.occurrence_at DESC,t.id OFFSET $4 LIMIT $5",
        )).bind(self.connection).bind(filter.event_id).bind(filter.recurrence_key)
            .bind(filter.skip).bind(filter.limit).fetch_all(&mut *self.db).await?;
        let destinations =
            Destinations::read(self.db, self.agent, rows.iter().map(|row| &row.delivery)).await?;
        let mut items = Vec::with_capacity(rows.len());
        for row in rows {
            let snapshot = decrypt(row.dispatch_encrypted, key)?;
            let snapshot: Value = serde_json::from_str(&snapshot).map_err(|_| {
                ApiError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "Invalid Calendar reminder snapshot",
                )
            })?;
            let event_summary = snapshot
                .pointer("/payload/event/summary")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .unwrap_or(&row.event_uid)
                .to_owned();
            let state_code = destinations.state(&row.delivery);
            let work = destinations.work(&row.delivery);
            let process = process_links
                .then(|| destinations.process(&row.delivery))
                .flatten();
            items.push(Reminder {
                id: row.id,
                calendar_id: row.calendar_id,
                calendar_label: row.calendar_label,
                event_id: row.event_id,
                event_uid: row.event_uid,
                event_summary,
                reminder_at: row.reminder_at,
                recurrence_key: row.recurrence_key,
                action_key: row.action_key,
                reason: row.reason,
                state: state_code,
                treated: state_code == "done",
                work_uri: work.map(|work| format!("galaris://work/{}", work.id)),
                work_status: work.map(|work| work.phase.clone()),
                task_uri: work.map(|work| format!("galaris://task/{}", work.id)),
                task_status: work.map(|work| work.phase.clone()),
                process_run_id: process.map(|run| run.id),
                process_run_engine: process.map(|run| run.engine.clone()),
                dispatch_status: row.delivery.dispatch_status,
            });
        }
        Ok(ReminderPage { items, total })
    }

    async fn states(self, occurrences: Vec<Occurrence>) -> Result<Vec<Summary>, ApiError> {
        let mut summaries = BTreeMap::new();
        for occurrence in occurrences {
            summaries
                .entry((occurrence.event_id, occurrence.recurrence_key.clone()))
                .or_insert(Summary {
                    event_id: occurrence.event_id,
                    recurrence_key: occurrence.recurrence_key,
                    total: 0,
                    states: BTreeMap::new(),
                });
        }
        let (ids, keys): (Vec<_>, Vec<_>) = summaries.keys().cloned().unzip();
        let rows = sqlx::query_as::<_, Latest>(
            "SELECT DISTINCT ON (t.event_id,t.recurrence_key,t.action_key)
                    t.event_id,t.recurrence_key,t.work_id,t.process_run_id,t.status AS dispatch_status,
                    COUNT(*) OVER (PARTITION BY t.event_id,t.recurrence_key) AS total
             FROM unnest($2::uuid[],$3::text[]) AS wanted(event_id, recurrence_key)
             JOIN public.calendar_triggers t USING(event_id,recurrence_key)
             JOIN public.calendar_feeds f ON f.id=t.calendar_id AND f.deleted_at IS NULL
             WHERE f.connection_id=$1
             ORDER BY t.event_id,t.recurrence_key,t.action_key,t.launch_number DESC",
        )
        .bind(self.connection)
        .bind(ids)
        .bind(keys)
        .fetch_all(&mut *self.db)
        .await?;
        let destinations =
            Destinations::read(self.db, self.agent, rows.iter().map(|row| &row.delivery)).await?;
        for row in rows {
            if let Some(summary) = summaries.get_mut(&(row.event_id, row.recurrence_key)) {
                summary.total = row.total;
                *summary
                    .states
                    .entry(destinations.state(&row.delivery))
                    .or_default() += 1;
            }
        }
        Ok(summaries.into_values().collect())
    }
}

#[derive(FromRow)]
struct Delivery {
    work_id: Option<Uuid>,
    process_run_id: Option<Uuid>,
    dispatch_status: String,
}

struct Destinations {
    work: BTreeMap<Uuid, work::Status>,
    process: BTreeMap<Uuid, process::Status>,
}

impl Destinations {
    async fn read<'a>(
        db: &mut PgConnection,
        agent: i32,
        deliveries: impl Iterator<Item = &'a Delivery> + Clone,
    ) -> Result<Self, sqlx::Error> {
        let works: Vec<_> = deliveries.clone().filter_map(|row| row.work_id).collect();
        let processes: Vec<_> = deliveries.filter_map(|row| row.process_run_id).collect();
        Ok(Self {
            work: work::inspect(db, agent, &works).await?,
            process: process::inspect(db, agent, &processes).await?,
        })
    }
    fn work(&self, delivery: &Delivery) -> Option<&work::Status> {
        self.work.get(&delivery.work_id?)
    }
    fn process(&self, delivery: &Delivery) -> Option<&process::Status> {
        self.process.get(&delivery.process_run_id?)
    }
    fn state(&self, delivery: &Delivery) -> &'static str {
        if let Some(work) = self.work(delivery) {
            return work.execution_state();
        }
        if let Some(process) = self.process(delivery) {
            return process.execution_state();
        }
        match delivery.dispatch_status.as_str() {
            "scheduled" => "scheduled",
            "cancelled" => "cancelled",
            "skipped" => "skipped",
            "pending" => "pending",
            "error" => "dispatch_error",
            _ => "unavailable",
        }
    }
}

#[derive(Deserialize)]
pub(super) struct ReminderFilter {
    connection_id: i32,
    event_id: Option<Uuid>,
    recurrence_key: Option<String>,
    #[serde(default)]
    skip: i64,
    #[serde(default = "page_size")]
    limit: i64,
}

#[derive(FromRow)]
struct ReminderRow {
    id: Uuid,
    calendar_id: i32,
    calendar_label: String,
    event_id: Uuid,
    event_uid: String,
    reminder_at: DateTime<Utc>,
    recurrence_key: String,
    action_key: String,
    reason: Option<String>,
    dispatch_encrypted: String,
    #[sqlx(flatten)]
    delivery: Delivery,
}

#[derive(Serialize)]
struct Reminder {
    id: Uuid,
    calendar_id: i32,
    calendar_label: String,
    event_id: Uuid,
    event_uid: String,
    event_summary: String,
    reminder_at: DateTime<Utc>,
    recurrence_key: String,
    action_key: String,
    reason: Option<String>,
    dispatch_status: String,
    state: &'static str,
    treated: bool,
    work_uri: Option<String>,
    work_status: Option<String>,
    // The pre-rename frontend in this worktree still reads the Task fields.
    task_uri: Option<String>,
    task_status: Option<String>,
    process_run_id: Option<Uuid>,
    process_run_engine: Option<String>,
}

#[derive(Serialize)]
pub(super) struct ReminderPage {
    items: Vec<Reminder>,
    total: i64,
}

pub(super) async fn reminders(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(filter): Query<ReminderFilter>,
) -> Result<Json<ReminderPage>, ApiError> {
    if filter.connection_id <= 0 || filter.skip < 0 || !(1..=500).contains(&filter.limit) {
        return Err(invalid("Invalid reminder pagination"));
    }
    let (mut tx, global, process_links) = begin_execution(&state, &actor, &headers, false).await?;
    let history = History::open(&mut tx, filter.connection_id, actor.user.id, global).await?;
    let result = history.reminders(filter, state.encryption.as_deref(), process_links).await?;
    tx.commit().await?;
    Ok(Json(result))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Occurrence {
    event_id: Uuid,
    recurrence_key: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Selection {
    connection_id: i32,
    occurrences: Vec<Occurrence>,
}

#[derive(Serialize)]
pub(super) struct Summary {
    event_id: Uuid,
    recurrence_key: String,
    total: i64,
    states: BTreeMap<&'static str, usize>,
}

#[derive(FromRow)]
struct Latest {
    event_id: Uuid,
    recurrence_key: String,
    total: i64,
    #[sqlx(flatten)]
    delivery: Delivery,
}

pub(super) async fn execution_states(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(selection): Json<Selection>,
) -> Result<Json<Vec<Summary>>, ApiError> {
    if selection.connection_id <= 0
        || !(1..=500).contains(&selection.occurrences.len())
        || selection
            .occurrences
            .iter()
            .any(|row| row.recurrence_key.chars().count() > 100)
    {
        return Err(invalid("Invalid Calendar occurrence selection"));
    }
    let (mut tx, global) = begin(&state, &actor, &headers, false).await?;
    let history = History::open(&mut tx, selection.connection_id, actor.user.id, global).await?;
    let result = history.states(selection.occurrences).await?;
    tx.commit().await?;
    Ok(Json(result))
}
