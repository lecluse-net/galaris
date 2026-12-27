//! Write bounded batches in the event transaction. Expansion supplies unique
//! recurrence keys. Several provider alarms can describe the same action.
use super::{Event, Feed, ical, invalid};
use crate::core::{http::ApiError, params::crypto::Encryption};
use chrono::{DateTime, TimeDelta, Utc};
use ical::Occurrence;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, Postgres, QueryBuilder};
use std::collections::BTreeMap;
use uuid::Uuid;

pub(super) const BATCH: usize = 100;

#[derive(FromRow)]
struct Action {
    id: Uuid,
    recurrence_key: Option<String>,
    anchor: String,
    offset_minutes: i32,
    max_lateness_minutes: i32,
    revision: i32,
}

struct Trigger {
    recurrence: String,
    action: String,
    revision: Option<i32>,
    fingerprint: String,
    at: DateTime<Utc>,
    lateness: i32,
    snapshot: String,
}

type Window = (DateTime<Utc>, DateTime<Utc>);

pub(super) struct Schedule {
    actions: Vec<Action>,
    active: bool,
}

impl Schedule {
    pub(super) async fn load(
        db: &mut PgConnection,
        event: &Event,
        active: bool,
    ) -> Result<Self, ApiError> {
        let actions = if active {
            sqlx::query_as(
                "SELECT id,recurrence_key,anchor,offset_minutes,max_lateness_minutes,revision
                 FROM public.calendar_actions WHERE event_id=$1 AND active AND deleted_at IS NULL ORDER BY id",
            ).bind(event.id).fetch_all(db).await?
        } else {
            Vec::new()
        };
        Ok(Self { actions, active })
    }

    /// The rolling horizon is a window of deadlines. An event with a long
    /// lead time can fall well outside the visible dates. Project the shifted
    /// windows directly instead of expanding the years between them.
    pub(super) fn windows(
        &self,
        root: &ical::Component,
        zone: chrono_tz::Tz,
        window: Window,
    ) -> Result<Vec<Window>, ApiError> {
        let mut windows = vec![window];
        if !self.active {
            return Ok(windows);
        }
        let now = Utc::now();
        let mut include = |offset: TimeDelta, grace: TimeDelta| {
            let from = window.0.min(now - grace);
            if let (Some(a), Some(b)) = (
                from.checked_sub_signed(offset),
                window.1.checked_sub_signed(offset),
            ) {
                windows.push((a, b));
            }
        };
        for action in &self.actions {
            include(
                TimeDelta::minutes(i64::from(action.offset_minutes)),
                TimeDelta::minutes(i64::from(action.max_lateness_minutes)),
            );
        }
        for part in root.children.iter().filter(|item| item.name == "VEVENT") {
            if part.children.iter().any(|child| child.name == "VALARM") {
                let item = ical::occurrence(part, zone).map_err(invalid)?;
                for alarm in item.alarms {
                    if let Some(offset) = alarm.offset_seconds.and_then(TimeDelta::try_seconds) {
                        include(offset, TimeDelta::zero());
                    }
                }
            }
        }
        windows.sort_unstable();
        let mut merged: Vec<Window> = Vec::new();
        for (start, end) in windows {
            if let Some((_, upper)) = merged.last_mut()
                && *upper >= start
            {
                *upper = (*upper).max(end);
            } else {
                merged.push((start, end));
            }
        }
        Ok(merged)
    }
}

pub(super) async fn write(
    db: &mut PgConnection,
    feed: &Feed,
    event: &Event,
    key: &Encryption,
    occurrences: &[Occurrence],
    schedule: &Schedule,
) -> Result<bool, ApiError> {
    let mut wake = false;
    let mut triggers = Vec::new();
    for batch in occurrences.chunks(BATCH) {
        let mut rows = Vec::with_capacity(batch.len());
        for occurrence in batch {
            let cancelled = occurrence.status.eq_ignore_ascii_case("CANCELLED");
            let mut payload = serde_json::to_value(occurrence).map_err(|_| ApiError::internal())?;
            payload["description"] = json!("");
            payload["alarms"] = json!([]);
            rows.push((occurrence, payload, cancelled));
        }
        let mut query = QueryBuilder::<Postgres>::new(
            "INSERT INTO public.calendar_occurrences(id,calendar_id,event_id,recurrence_key,
                event_revision,start_at,end_at,transparent,cancelled,payload_encrypted) ",
        );
        query.push_values(&rows, |mut row, (occurrence, payload, cancelled)| {
            row.push_bind(Uuid::new_v5(
                &event.id,
                occurrence.recurrence_key.as_bytes(),
            ))
            .push_bind(feed.id)
            .push_bind(event.id)
            .push_bind(&occurrence.recurrence_key)
            .push_bind(event.revision)
            .push_bind(occurrence.start)
            .push_bind(occurrence.end)
            .push_bind(occurrence.transparent)
            .push_bind(*cancelled)
            .push_bind(key.encrypt(&payload.to_string()));
        });
        query.push(
            " ON CONFLICT(event_id,recurrence_key) DO UPDATE SET
                event_revision=EXCLUDED.event_revision,start_at=EXCLUDED.start_at,
                end_at=EXCLUDED.end_at,transparent=EXCLUDED.transparent,
                cancelled=EXCLUDED.cancelled,payload_encrypted=EXCLUDED.payload_encrypted",
        );
        query
            .build()
            .persistent(rows.len() == 1 || rows.len() == BATCH)
            .execute(&mut *db)
            .await?;
        drop(query);
        if !schedule.active {
            continue;
        }
        for (occurrence, payload, cancelled) in rows {
            if cancelled {
                continue;
            }
            for plan in plans(occurrence, &schedule.actions)? {
                triggers.push(trigger(feed, event, key, occurrence, &payload, plan));
                if triggers.len() == BATCH {
                    wake |= flush(db, feed, event, &triggers).await?;
                    triggers.clear();
                }
            }
        }
    }
    if !triggers.is_empty() {
        wake |= flush(db, feed, event, &triggers).await?;
    }
    Ok(wake)
}

type Plan = (String, DateTime<Utc>, i32, Option<i32>);

fn plans(occurrence: &Occurrence, actions: &[Action]) -> Result<Vec<Plan>, ApiError> {
    // The former per-alarm upsert kept the last value for a repeated alarm
    // identity. A PostgreSQL multi-row upsert must target each key only once.
    let alarms: BTreeMap<_, _> = occurrence
        .alarms
        .iter()
        .map(|alarm| (&alarm.key, alarm.at))
        .collect();
    let mut plans: Vec<_> = alarms
        .into_iter()
        .map(|(key, at)| (key.clone(), at, 0, None))
        .collect();
    for action in actions {
        if action
            .recurrence_key
            .as_ref()
            .is_some_and(|key| key != &occurrence.recurrence_key)
        {
            continue;
        }
        let anchor = if action.anchor == "end" {
            occurrence.end
        } else {
            occurrence.start
        };
        let at = anchor
            .checked_add_signed(TimeDelta::minutes(i64::from(action.offset_minutes)))
            .ok_or_else(|| invalid("Invalid Calendar action date"))?;
        plans.push((
            action.id.to_string(),
            at,
            action.max_lateness_minutes,
            Some(action.revision),
        ));
    }
    if plans.is_empty() {
        plans.push(("event:start".into(), occurrence.start, 0, None));
    }
    Ok(plans)
}

fn trigger(
    feed: &Feed,
    event: &Event,
    key: &Encryption,
    occurrence: &Occurrence,
    payload: &Value,
    plan: Plan,
) -> Trigger {
    let (action, at, lateness, revision) = plan;
    let fingerprint = ical::digest(&format!(
        "{}:{}:{action}:0",
        event.id, occurrence.recurrence_key
    ));
    let summary = if occurrence.summary.is_empty() {
        &feed.label
    } else {
        &occurrence.summary
    };
    let label: String = format!("Agenda: {summary}").chars().take(400).collect();
    let snapshot = key.encrypt(&json!({"agent_id":feed.agent_id,"label":label,"instructions":"","payload":{
        "calendar_id":feed.id,"calendar_label":feed.label,"calendar_owner":feed.owner_label,"event_id":event.id,
        "recurrence_key":occurrence.recurrence_key,"event":payload,"triggered_at":at,"untrusted_content":true
    }}).to_string());
    Trigger {
        recurrence: occurrence.recurrence_key.clone(),
        action,
        revision,
        fingerprint,
        at,
        lateness,
        snapshot,
    }
}

async fn flush(
    db: &mut PgConnection,
    feed: &Feed,
    event: &Event,
    triggers: &[Trigger],
) -> Result<bool, sqlx::Error> {
    let mut query = QueryBuilder::<Postgres>::new(
        "WITH changed AS (INSERT INTO public.calendar_triggers(id,calendar_id,event_id,event_uid,recurrence_key,action_key,
         action_revision,event_revision,fingerprint,occurrence_at,max_lateness_minutes,dispatch_encrypted,status) ",
    );
    query.push_values(triggers, |mut row, trigger| {
        row.push_bind(Uuid::new_v4())
            .push_bind(feed.id)
            .push_bind(event.id)
            .push_bind(&event.uid)
            .push_bind(&trigger.recurrence)
            .push_bind(&trigger.action)
            .push_bind(trigger.revision)
            .push_bind(event.revision)
            .push_bind(&trigger.fingerprint)
            .push_bind(trigger.at)
            .push_bind(trigger.lateness)
            .push_bind(&trigger.snapshot)
            .push("'scheduled'");
    });
    // Preserve outstanding leases. A dispatcher re-reads the new schedule
    // under the event lock, and completed launches stay immutable. Only a
    // changed deadline inside dispatch's reconciliation window needs a wake.
    query.push(
        " ON CONFLICT(event_id,recurrence_key,action_key,launch_number) DO UPDATE SET
           event_revision=EXCLUDED.event_revision,action_revision=EXCLUDED.action_revision,
           occurrence_at=EXCLUDED.occurrence_at,max_lateness_minutes=EXCLUDED.max_lateness_minutes,
           dispatch_encrypted=EXCLUDED.dispatch_encrypted,status='scheduled',error_message=NULL
         WHERE calendar_triggers.work_id IS NULL AND calendar_triggers.process_run_id IS NULL
           AND calendar_triggers.completed_at IS NULL AND calendar_triggers.status<>'submitted'
         RETURNING occurrence_at)
         SELECT coalesce(min(occurrence_at)<=clock_timestamp()+interval '5 minutes',false) FROM changed",
    );
    query
        .build_query_scalar()
        .persistent(triggers.len() == 1 || triggers.len() == BATCH)
        .fetch_one(db)
        .await
}
