//! A single transaction owns event versions, searchable instances, and the outbox.

use chrono::{DateTime, TimeDelta, Utc};
use chrono_tz::Tz;
use serde::Serialize;
use serde_json::json;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use super::{
    ical::{self, Component, Occurrence, Temporal},
    journal::decrypt,
    router::{invalid, missing},
};
use crate::{
    app::work::scheduled_admission::calendar_receipts,
    core::{http::ApiError, params::crypto::Encryption},
};

#[derive(FromRow)]
pub(super) struct Feed {
    pub(super) id: i32,
    pub(super) agent_id: Option<i32>,
    pub(super) label: String,
    pub(super) owner_label: Option<String>,
    pub(super) source_kind: String,
    pub(super) timezone: String,
    pub(super) active: bool,
    pub(super) connection_active: bool,
    pub(super) writable: bool,
    pub(super) actions_enabled: bool,
    pub(super) initialized: bool,
    pub(super) last_synced_at: Option<DateTime<Utc>>,
    pub(super) last_error: Option<String>,
    pub(super) sync_interval_hours: i32,
}

impl Feed {
    pub(super) fn remote(&self) -> bool {
        !matches!(self.source_kind.as_str(), "internal" | "ical")
    }
    pub(super) fn zone(&self) -> Result<Tz, ApiError> {
        self.timezone
            .parse()
            .map_err(|_| invalid("Unknown IANA timezone"))
    }

    pub(super) fn stale(&self, now: DateTime<Utc>) -> bool {
        self.source_kind != "internal"
            && (!self.initialized
                || self.last_error.as_ref().is_some_and(|s| !s.is_empty())
                || self.last_synced_at.is_none_or(|last| {
                    last < now
                        - TimeDelta::hours(i64::from(self.sync_interval_hours))
                        - TimeDelta::minutes(5)
                }))
    }
}

const FEED: &str = "SELECT f.id,c.agent_id,f.label,f.owner_label,f.source_kind,f.timezone,f.active,
                           c.active AS connection_active,f.writable,(c.agent_id IS NOT NULL AND f.actions_enabled) AS actions_enabled,f.initialized,
                           f.last_synced_at,f.last_error,f.sync_interval_hours
                    FROM public.calendar_feeds f JOIN public.connections c ON c.id=f.connection_id
                    LEFT JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL";

pub(super) async fn feed(
    db: &mut PgConnection,
    calendar: i32,
    user: i32,
    global: bool,
    lock: bool,
) -> Result<Feed, ApiError> {
    if lock {
        // Connection writers may invalidate every feed, so acquire the
        // connection and agent before the feed row.
        let held:Option<i32>=sqlx::query_scalar(
            "SELECT c.id FROM public.calendar_feeds f JOIN public.connections c ON c.id=f.connection_id
             WHERE f.id=$1 AND f.deleted_at IS NULL AND (c.user_id=$2 OR EXISTS (
             SELECT 1 FROM agents a WHERE a.id=c.agent_id AND a.deleted_at IS NULL AND (a.user_id=$2 OR $3) FOR SHARE)) FOR SHARE OF c",
        ).bind(calendar).bind(user).bind(global).fetch_optional(&mut *db).await?;
        if held.is_none() {
            return Err(missing("Calendar not found"));
        }
    }
    let tail = if lock { " FOR UPDATE OF f" } else { "" };
    sqlx::query_as(&format!(
        "{FEED} WHERE f.id=$1 AND f.deleted_at IS NULL AND (c.user_id=$2 OR (a.id IS NOT NULL AND (a.user_id=$2 OR $3))){tail}"
    ))
    .bind(calendar)
    .bind(user)
    .bind(global)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| missing("Calendar not found"))
}

pub(super) async fn feeds(
    db: &mut PgConnection,
    agent: i32,
    calendar_ids: Option<&[i32]>,
) -> Result<Vec<Feed>, ApiError> {
    Ok(sqlx::query_as(&format!(
        "{FEED} WHERE a.id IS NOT NULL AND c.agent_id=$1 AND c.active AND f.active AND f.deleted_at IS NULL
            AND ($2::integer[] IS NULL OR f.id=ANY($2)) ORDER BY f.id"
    ))
    .bind(agent)
    .bind(calendar_ids)
    .fetch_all(db)
    .await?)
}

pub(super) async fn delegated_feeds(
    db: &mut PgConnection,
    connections: &[i32],
    calendar_ids: Option<&[i32]>,
) -> Result<Vec<Feed>, sqlx::Error> {
    sqlx::query_as(&format!(
        "{FEED} WHERE a.id IS NOT NULL AND c.id=ANY($1) AND c.active AND f.active AND f.deleted_at IS NULL
            AND ($2::integer[] IS NULL OR f.id=ANY($2)) ORDER BY f.id"
    ))
    .bind(connections)
    .bind(calendar_ids)
    .fetch_all(db)
    .await
}

pub(super) async fn delegated_feed(
    db: &mut PgConnection,
    connections: &[i32],
    id: i32,
    lock: bool,
) -> Result<Option<Feed>, sqlx::Error> {
    let tail = if lock {
        "FOR UPDATE OF f"
    } else {
        "FOR SHARE OF f"
    };
    sqlx::query_as(&format!(
        "{FEED} WHERE a.id IS NOT NULL AND c.id=ANY($1) AND c.active AND f.deleted_at IS NULL AND f.id=$2
         {tail}"
    ))
    .bind(connections)
    .bind(id)
    .fetch_optional(db)
    .await
}

#[derive(FromRow)]
pub(super) struct Event {
    pub(super) id: Uuid,
    pub(super) uid: String,
    pub(super) contact_id: Option<Uuid>,
    pub(super) process_definition_id: Option<i32>,
    pub(super) process_scheduled_by_agent: bool,
    pub(super) content_encrypted: String,
    pub(super) content_hash: String,
    pub(super) recurring: bool,
    pub(super) revision: i32,
    pub(super) synced_revision: i32,
    pub(super) conflict: bool,
    pub(super) deleted: bool,
    pub(super) parent_event_id: Option<Uuid>,
    pub(super) remote_content_encrypted: Option<String>,
}

pub(super) const EVENT_FIELDS: &str =
    "id,uid,contact_id,process_definition_id,process_scheduled_by_agent,content_encrypted,content_hash,recurring,
                            revision,synced_revision,conflict,deleted_at IS NOT NULL AS deleted,
                            parent_event_id,remote_content_encrypted";

pub(super) async fn by_id(
    db: &mut PgConnection,
    calendar: i32,
    id: Uuid,
    lock: bool,
) -> Result<Event, ApiError> {
    let tail = if lock { " FOR UPDATE" } else { "" };
    sqlx::query_as(&format!(
        "SELECT {EVENT_FIELDS} FROM public.calendar_events WHERE calendar_id=$1 AND id=$2{tail}"
    ))
    .bind(calendar)
    .bind(id)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| missing("Calendar event not found"))
}

pub(super) async fn by_uid(
    db: &mut PgConnection,
    calendar: i32,
    uid: &str,
) -> Result<Option<Event>, ApiError> {
    Ok(sqlx::query_as(&format!("SELECT {EVENT_FIELDS} FROM public.calendar_events WHERE calendar_id=$1 AND uid=$2 FOR UPDATE"))
        .bind(calendar).bind(uid).fetch_optional(db).await?)
}

pub(super) async fn document(
    db: &mut PgConnection,
    event: &Event,
    key: &Encryption,
) -> Result<Component, ApiError> {
    let content = decrypt(event.content_encrypted.clone(), Some(key))?;
    let mut root = ical::parse(&content).map_err(invalid)?;
    if event.recurring {
        let exceptions: Vec<String> = sqlx::query_scalar(
            "SELECT content_encrypted FROM public.calendar_event_exceptions
            WHERE event_id=$1 ORDER BY recurrence_key",
        )
        .bind(event.id)
        .fetch_all(db)
        .await?;
        for value in exceptions {
            let value = decrypt(value, Some(key))?;
            let exception = ical::parse(&value).map_err(invalid)?;
            root.children.extend(
                exception
                    .children
                    .into_iter()
                    .filter(|part| part.name == "VEVENT"),
            );
        }
    }
    Ok(root)
}

pub(super) fn sync_state(feed: &Feed, event: &Event) -> &'static str {
    if feed.source_kind == "internal" {
        "local"
    } else if event.conflict {
        "conflict"
    } else if event.revision == event.synced_revision {
        "synced"
    } else {
        "pending"
    }
}

#[derive(Serialize)]
pub(super) struct Receipt {
    calendar_id: i32,
    uid: String,
    pub(super) event_id: Uuid,
    pub(super) revision: i32,
    state: &'static str,
    sync_state: &'static str,
    contact_id: Option<Uuid>,
    pub(super) process_definition_id: Option<i32>,
}

pub(super) fn receipt(feed: &Feed, event: &Event, state: &'static str) -> Receipt {
    Receipt {
        calendar_id: feed.id,
        uid: event.uid.clone(),
        event_id: event.id,
        revision: event.revision,
        state,
        sync_state: sync_state(feed, event),
        contact_id: event.contact_id,
        process_definition_id: event.process_definition_id,
    }
}

pub(super) struct Save<'a> {
    pub(super) document: &'a Component,
    pub(super) existing: Option<&'a Event>,
    pub(super) contact: Option<Uuid>,
    pub(super) process: Option<i32>,
    pub(super) parent: Option<Uuid>,
    pub(super) actor: Option<i32>,
    pub(super) local: bool,
    pub(super) scheduled_by_agent: bool,
}

pub(super) async fn save(
    db: &mut PgConnection,
    feed: &Feed,
    key: &Encryption,
    command: Save<'_>,
) -> Result<Event, ApiError> {
    let root = command.document;
    let main = ical::master(root).map_err(invalid)?;
    let zone = feed.zone()?;
    let event = ical::occurrence(&root.children[main], zone).map_err(invalid)?;
    let recurring = ical::recurring(root, main);
    let content = root.encode();
    if content.len() > ical::MAX_BYTES {
        return Err(invalid(
            "An individual calendar event resource exceeds 5 MiB",
        ));
    }
    let hash = ical::content_hash(root);
    let mut primary = root.clone();
    primary
        .children
        .retain(|component| component.name != "VEVENT" || component.get("RECURRENCE-ID").is_none());
    let encoded = key.encrypt(&primary.encode());
    let saved: Event = if let Some(existing) = command.existing {
        if existing.uid != event.uid {
            return Err(invalid("Calendar event identity changed"));
        }
        sqlx::query_as(&format!(
            "UPDATE public.calendar_events SET content_encrypted=$2,content_hash=$3,start_at=$4,end_at=$5,
              recurring=$6,contact_id=$7,process_definition_id=$8, revision=revision+1,
              synced_revision=CASE WHEN $9 THEN synced_revision ELSE revision+1 END, has_actions=true,
              actions_planned_until=NULL,deleted_at=NULL,deleted_by=NULL,updated_at=clock_timestamp(),updated_by=$10,
              conflict=false,process_scheduled_by_agent=$11
             WHERE id=$1 RETURNING {EVENT_FIELDS}",
        )).bind(existing.id).bind(&encoded).bind(&hash).bind(event.start).bind(event.end).bind(recurring)
        .bind(command.contact).bind(command.process).bind(command.local).bind(command.actor)
        .bind(command.scheduled_by_agent).fetch_one(&mut *db).await?
    } else {
        sqlx::query_as(&format!(
            "INSERT INTO public.calendar_events (id,calendar_id,uid,content_encrypted,content_hash,start_at,end_at,
                recurring,contact_id,process_definition_id,parent_event_id,synced_revision,created_by,has_actions,process_scheduled_by_agent)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,CASE WHEN $12 THEN 0 ELSE 1 END,$13,true,$14)
             RETURNING {EVENT_FIELDS}",
        )).bind(Uuid::new_v4()).bind(feed.id).bind(&event.uid).bind(&encoded).bind(&hash).bind(event.start)
        .bind(event.end).bind(recurring).bind(command.contact).bind(command.process).bind(command.parent)
        .bind(command.local).bind(command.actor).bind(command.scheduled_by_agent).fetch_one(&mut *db).await?
    };
    sqlx::query("DELETE FROM public.calendar_projection_windows WHERE event_id=$1")
        .bind(saved.id)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM public.calendar_event_exceptions WHERE event_id=$1")
        .bind(saved.id)
        .execute(&mut *db)
        .await?;
    let mut identities = std::collections::BTreeSet::new();
    for part in root.children.iter().filter(|c| c.name == "VEVENT") {
        let Some(prop) = part.get("RECURRENCE-ID") else {
            continue;
        };
        let recurrence = Temporal::from_property(prop, zone).map_err(invalid)?.key();
        if event.uid != part.text("UID", 255) || !identities.insert(recurrence.clone()) {
            return Err(invalid("Conflicting Calendar recurrence exception"));
        }
        let mut exception = primary.clone();
        exception.children.retain(|c| c.name != "VEVENT");
        exception.children.push(part.clone());
        sqlx::query("INSERT INTO public.calendar_event_exceptions(id,event_id,recurrence_key,content_encrypted)
               VALUES($1,$2,$3,$4)").bind(Uuid::new_v4()).bind(saved.id).bind(recurrence)
            .bind(key.encrypt(&exception.encode())).execute(&mut *db).await?;
    }
    version(
        db,
        feed,
        &saved,
        key.encrypt(&content),
        false,
        command.local,
    )
    .await?;
    project_revision(db, feed, &saved, root, key).await?;
    Ok(saved)
}

async fn version(
    db: &mut PgConnection,
    feed: &Feed,
    event: &Event,
    content: String,
    deleting: bool,
    local: bool,
) -> Result<(), ApiError> {
    sqlx::query("INSERT INTO public.calendar_event_revisions(id,event_id,contact_id,process_definition_id,revision,content_encrypted,deleting)
        VALUES($1,$2,$3,$4,$5,$6,$7)")
        .bind(Uuid::new_v4()).bind(event.id).bind(event.contact_id).bind(event.process_definition_id)
        .bind(event.revision).bind(&content).bind(deleting).execute(&mut *db).await?;
    if local && feed.remote() {
        sqlx::query("INSERT INTO public.calendar_sync_operations(id,calendar_id,event_id,revision,deleting,content_encrypted,content_hash)
            VALUES($1,$2,$3,$4,$5,$6,$7)")
            .bind(Uuid::new_v4()).bind(feed.id).bind(event.id).bind(event.revision).bind(deleting).bind(content)
            .bind(&event.content_hash).execute(&mut *db).await?;
        sqlx::query("UPDATE public.calendar_feeds SET sync_requested=true WHERE id=$1")
            .bind(feed.id)
            .execute(db)
            .await?;
    }
    Ok(())
}

pub(super) async fn delete(
    db: &mut PgConnection,
    feed: &Feed,
    event: &Event,
    key: &Encryption,
    actor: Option<i32>,
    local: bool,
) -> Result<Event, ApiError> {
    let content = document(db, event, key).await?.encode();
    let deleted: Event=sqlx::query_as(&format!("UPDATE public.calendar_events SET revision=revision+1,
         synced_revision=CASE WHEN $3 THEN synced_revision ELSE revision+1 END,
         deleted_at=clock_timestamp(),deleted_by=$2,actions_planned_until=NULL,conflict=false WHERE id=$1
         RETURNING {EVENT_FIELDS}"))
        .bind(event.id).bind(actor).bind(local).fetch_one(&mut *db).await?;
    version(db, feed, &deleted, key.encrypt(&content), true, local).await?;
    sqlx::query("DELETE FROM public.calendar_occurrences WHERE event_id=$1")
        .bind(event.id)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM public.calendar_projection_windows WHERE event_id=$1")
        .bind(event.id)
        .execute(&mut *db)
        .await?;
    if let Some(agent) = feed.agent_id {
        cancel_pending(db, agent, event.id).await?;
    } else {
        crate::app::connection::resources::forget_calendar(db, feed.id, Some(event.id)).await?;
    }
    Ok(deleted)
}

// A Python scheduler may have committed the Work before it could record the
// trigger receipt. Reconcile under the event lock before cancelling or reusing
// any deadline, including an expired lease.
async fn cancel_pending(db: &mut PgConnection, agent: i32, event: Uuid) -> Result<(), ApiError> {
    let pending: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM public.calendar_triggers
         WHERE event_id=$1 AND work_id IS NULL AND process_run_id IS NULL
           AND completed_at IS NULL AND (status IN ('pending','error') OR lease_token IS NOT NULL)
         ORDER BY id FOR UPDATE",
    )
    .bind(event)
    .fetch_all(&mut *db)
    .await?;
    let receipts = calendar_receipts(db, agent, &pending).await?;
    if !receipts.is_empty() {
        let (triggers, works): (Vec<_>, Vec<_>) = receipts.into_iter().unzip();
        sqlx::query(
            "UPDATE public.calendar_triggers t SET work_id=r.work_id,status='submitted',
                 error_message=NULL,lease_token=NULL,lease_expires_at=NULL
             FROM unnest($1::uuid[],$2::uuid[]) AS r(trigger_id,work_id)
             WHERE t.id=r.trigger_id AND t.event_id=$3 AND t.work_id IS NULL
               AND t.process_run_id IS NULL AND t.completed_at IS NULL",
        )
        .bind(triggers)
        .bind(works)
        .bind(event)
        .execute(&mut *db)
        .await?;
    }
    sqlx::query("UPDATE public.calendar_triggers SET status='cancelled'
        WHERE event_id=$1 AND status IN ('scheduled','pending','error') AND work_id IS NULL AND process_run_id IS NULL
          AND completed_at IS NULL AND lease_token IS NULL")
        .bind(event).execute(db).await?;
    Ok(())
}

#[derive(FromRow)]
struct Action {
    id: Uuid,
    recurrence_key: Option<String>,
    anchor: String,
    offset_minutes: i32,
    max_lateness_minutes: i32,
    revision: i32,
}

pub(super) async fn project_revision(
    db: &mut PgConnection,
    feed: &Feed,
    event: &Event,
    root: &Component,
    key: &Encryption,
) -> Result<(), ApiError> {
    let now = Utc::now();
    sqlx::query("DELETE FROM public.calendar_occurrences WHERE event_id=$1 AND event_revision<>$2")
        .bind(event.id)
        .bind(event.revision)
        .execute(&mut *db)
        .await?;
    if let Some(agent) = feed.agent_id {
        cancel_pending(db, agent, event.id).await?;
    }
    project(
        db,
        feed,
        event,
        root,
        key,
        (now - TimeDelta::days(7), now + TimeDelta::days(366)),
        true,
    )
    .await
}

pub(super) async fn project(
    db: &mut PgConnection,
    feed: &Feed,
    event: &Event,
    root: &Component,
    key: &Encryption,
    window: (DateTime<Utc>, DateTime<Utc>),
    schedule: bool,
) -> Result<(), ApiError> {
    let (from, to) = window;
    let zone = feed.zone()?;
    let occurrences = if event.recurring {
        static EXPANSION: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let permit = EXPANSION
            .acquire()
            .await
            .map_err(|_| ApiError::internal())?;
        // A series can live far outside the planning horizon. Check its
        // initial expansion as well, so invalid rules cannot persist silently.
        let root = root.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            ical::expand(&root, zone, from, to)
        })
        .await
        .map_err(|_| ApiError::internal())?
        .map_err(invalid)?
    } else {
        let main = ical::master(root).map_err(invalid)?;
        vec![(
            root.children[main].clone(),
            ical::occurrence(&root.children[main], zone).map_err(invalid)?,
        )]
    };
    let actions: Vec<Action> = if schedule && feed.actions_enabled {
        sqlx::query_as("SELECT id,recurrence_key,anchor,offset_minutes,max_lateness_minutes,revision
          FROM public.calendar_actions WHERE event_id=$1 AND active AND deleted_at IS NULL ORDER BY id")
        .bind(event.id).fetch_all(&mut *db).await?
    } else {
        Vec::new()
    };
    for (_, occurrence) in occurrences {
        let cancelled = occurrence.status.eq_ignore_ascii_case("CANCELLED");
        let mut payload = serde_json::to_value(&occurrence).map_err(|_| ApiError::internal())?;
        payload["description"] = json!("");
        payload["alarms"] = json!([]);
        sqlx::query("INSERT INTO public.calendar_occurrences(id,calendar_id,event_id,recurrence_key,event_revision,
            start_at,end_at,transparent,cancelled,payload_encrypted) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)
            ON CONFLICT(event_id,recurrence_key) DO UPDATE SET event_revision=EXCLUDED.event_revision,start_at=EXCLUDED.start_at,
                end_at=EXCLUDED.end_at,transparent=EXCLUDED.transparent,cancelled=EXCLUDED.cancelled,payload_encrypted=EXCLUDED.payload_encrypted")
            .bind(Uuid::new_v5(&event.id,occurrence.recurrence_key.as_bytes())).bind(feed.id).bind(event.id)
            .bind(&occurrence.recurrence_key).bind(event.revision).bind(occurrence.start).bind(occurrence.end)
            .bind(occurrence.transparent).bind(cancelled).bind(key.encrypt(&payload.to_string())).execute(&mut *db).await?;
        if schedule && feed.actions_enabled && !cancelled {
            let mut plans: Vec<_> = occurrence
                .alarms
                .iter()
                .map(|alarm| (alarm.key.clone(), alarm.at, 60, None))
                .collect();
            for action in &actions {
                if action
                    .recurrence_key
                    .as_ref()
                    .is_none_or(|ref_key| ref_key == &occurrence.recurrence_key)
                {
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
            }
            if plans.is_empty() {
                plans.push(("event:start".into(), occurrence.start, 60, None));
            }
            for plan in plans {
                plan_trigger(db, feed, event, key, &occurrence, &payload, plan).await?;
            }
        }
    }
    if event.recurring {
        sqlx::query("INSERT INTO public.calendar_projection_windows(id,event_id,event_revision,start_at,end_at) VALUES($1,$2,$3,$4,$5)
              ON CONFLICT(event_id,event_revision,start_at,end_at) DO UPDATE SET built_at=clock_timestamp()")
            .bind(Uuid::new_v4()).bind(event.id).bind(event.revision).bind(from).bind(to).execute(&mut *db).await?;
    }
    if schedule {
        sqlx::query("UPDATE public.calendar_events SET has_actions=true,actions_planned_until=$2 WHERE id=$1")
            .bind(event.id).bind(to).execute(db).await?;
    }
    Ok(())
}

async fn plan_trigger(
    db: &mut PgConnection,
    feed: &Feed,
    event: &Event,
    key: &Encryption,
    occurrence: &Occurrence,
    payload: &serde_json::Value,
    plan: (String, DateTime<Utc>, i32, Option<i32>),
) -> Result<(), ApiError> {
    let (action, at, lateness, action_revision) = plan;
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
    let snapshot=key.encrypt(&json!({"agent_id":feed.agent_id,"label":label,"instructions":"","payload":{
        "calendar_id":feed.id,"calendar_label":feed.label,"calendar_owner":feed.owner_label,"event_id":event.id,
        "recurrence_key":occurrence.recurrence_key,"event":payload,"triggered_at":at,"untrusted_content":true
    }}).to_string());
    // Keep an outstanding Python lease. Its dispatcher re-reads this row under
    // the event lock and must see the new schedule, otherwise it cancels the
    // only launch for this occurrence as stale.
    sqlx::query("INSERT INTO public.calendar_triggers(id,calendar_id,event_id,event_uid,recurrence_key,action_key,
         action_revision,event_revision,fingerprint,occurrence_at,max_lateness_minutes,dispatch_encrypted,status)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,'scheduled')
         ON CONFLICT(event_id,recurrence_key,action_key,launch_number) DO UPDATE SET
           event_revision=EXCLUDED.event_revision,action_revision=EXCLUDED.action_revision,
           occurrence_at=EXCLUDED.occurrence_at,max_lateness_minutes=EXCLUDED.max_lateness_minutes,
           dispatch_encrypted=EXCLUDED.dispatch_encrypted,status='scheduled',error_message=NULL
         WHERE calendar_triggers.work_id IS NULL AND calendar_triggers.process_run_id IS NULL
           AND calendar_triggers.completed_at IS NULL AND calendar_triggers.status<>'submitted'")
        .bind(Uuid::new_v4()).bind(feed.id).bind(event.id).bind(&event.uid).bind(&occurrence.recurrence_key)
        .bind(action).bind(action_revision).bind(event.revision).bind(fingerprint).bind(at).bind(lateness)
        .bind(snapshot).execute(db).await?;
    Ok(())
}

pub(super) async fn ensure_coverage(
    db: &mut PgConnection,
    feeds: &[Feed],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    key: &Encryption,
) -> Result<(), ApiError> {
    let ids: Vec<_> = feeds.iter().map(|feed| feed.id).collect();
    let needs="e.calendar_id=ANY($1) AND e.deleted_at IS NULL AND e.recurring AND NOT EXISTS(
        SELECT FROM public.calendar_projection_windows w WHERE w.event_id=e.id AND w.event_revision=e.revision
          AND w.start_at<=$2 AND w.end_at>=$3 AND w.built_at>now()-interval '30 days')";
    let pending: Vec<(Uuid, i32)> = sqlx::query_as(&format!(
        "SELECT e.id,e.calendar_id FROM public.calendar_events e
        WHERE {needs} ORDER BY e.id"
    ))
    .bind(ids)
    .bind(from)
    .bind(to)
    .fetch_all(&mut *db)
    .await?;
    if pending.is_empty() {
        return Ok(());
    }
    let lower = from
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .ok_or_else(|| invalid("Invalid Calendar range"))?
        .and_utc();
    let upper = to
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .ok_or_else(|| invalid("Invalid Calendar range"))?
        .and_utc()
        .checked_add_signed(TimeDelta::days(8))
        .ok_or_else(|| invalid("Invalid Calendar range"))?;
    for (event, calendar) in pending {
        let Some(feed) = feeds.iter().find(|feed| feed.id == calendar) else {
            continue;
        };
        let event = by_id(db, calendar, event, true).await?;
        if event.deleted || !event.recurring {
            continue;
        }
        let exists: bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.calendar_projection_windows
          WHERE event_id=$1 AND event_revision=$2 AND start_at<=$3 AND end_at>=$4 AND built_at>now()-interval '30 days')")
            .bind(event.id).bind(event.revision).bind(from).bind(to).fetch_one(&mut *db).await?;
        if !exists {
            let root = document(db, &event, key).await?;
            project(db, feed, &event, &root, key, (lower, upper), false).await?;
        }
    }
    Ok(())
}

/// Event-only grants never authorize feed settings, history or sibling events.
pub(super) async fn event_feed(
    db: &mut PgConnection,
    calendar: i32,
    user: i32,
    global: bool,
    event: Option<Uuid>,
    write: bool,
    lock: bool,
) -> Result<Feed, ApiError> {
    use crate::app::connection::resources::{Reader, require};
    let connection: Option<i32> = sqlx::query_scalar(
        "SELECT c.id FROM calendar_feeds f JOIN connections c ON c.id=f.connection_id
         WHERE f.id=$1 AND c.user_id IS NOT NULL AND f.deleted_at IS NULL",
    )
    .bind(calendar)
    .fetch_optional(&mut *db)
    .await?;
    let Some(connection) = connection else {
        return feed(db, calendar, user, global, lock).await;
    };
    let mut keys = vec![("calendar", calendar.to_string())];
    if let Some(event) = event {
        keys.push(("calendar_event", event.to_string()));
    }
    require(db, Reader::User(user), connection, &keys, write).await?;
    let tail = if lock { " FOR UPDATE OF f" } else { "" };
    sqlx::query_as(&format!(
        "{FEED} WHERE f.id=$1 AND c.id=$2 AND f.active AND f.deleted_at IS NULL{tail}"
    ))
    .bind(calendar)
    .bind(connection)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| missing("Calendar not found"))
}

/// Shared calendars add only the exact authorized feeds, not their siblings
/// on the same connection. Individual grants require a matching event UID.
pub(super) async fn shared_feeds(
    db: &mut PgConnection,
    agent: i32,
    ids: Option<&[i32]>,
    uid: Option<&str>,
    write: bool,
) -> Result<Vec<Feed>, sqlx::Error> {
    let tail = if write { " FOR UPDATE OF f" } else { "" };
    sqlx::query_as(&format!("{FEED}
        JOIN users u ON u.id=c.user_id AND u.is_active
        WHERE c.active AND f.active AND f.deleted_at IS NULL
          AND ($2::integer[] IS NULL OR f.id=ANY($2))
          AND EXISTS (
            SELECT FROM connection_resource_shares r JOIN share_effective_access e USING(share_id)
            WHERE r.connection_id=c.id AND e.agent_id=$1 AND (NOT $4 OR e.can_write) AND
             ((r.resource_kind='calendar' AND r.locator=f.id::text) OR
              ($3::text IS NOT NULL AND r.resource_kind='calendar_event' AND EXISTS (
                SELECT FROM calendar_events ev WHERE ev.calendar_id=f.id AND ev.uid=$3 AND ev.id::text=r.locator)))
            FOR SHARE OF r,e)
          ORDER BY f.id FOR SHARE OF c,u{tail}"))
        .bind(agent).bind(ids).bind(uid).bind(write).fetch_all(db).await
}
