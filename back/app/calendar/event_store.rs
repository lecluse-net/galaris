//! A single transaction owns event versions, searchable instances, and the outbox.

mod projection;

use std::collections::BTreeMap;

use chrono::{DateTime, TimeDelta, Utc};
use chrono_tz::Tz;
use serde::Serialize;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use super::{
    ical::{self, Component, Temporal},
    journal::decrypt,
    router::{invalid, missing},
};
use crate::{
    app::calendar::execution_port::work::scheduled_admission::calendar_receipts,
    core::{http::ApiError, crypto::Encryption},
};

#[derive(FromRow)]
pub(super) struct Feed {
    pub(super) id: i32,
    pub(super) connection_id: i32,
    pub(super) is_default: bool,
    pub(super) configured_actions: bool,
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
    pub(super) fn personal_default(&self) -> bool {
        self.is_default && self.source_kind == "internal"
    }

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

const FEED: &str = "SELECT f.id,f.connection_id,f.is_default,f.actions_enabled AS configured_actions,c.agent_id,f.label,f.owner_label,f.source_kind,f.timezone,f.active,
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
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{FEED} WHERE f.id=$1 AND f.deleted_at IS NULL AND (c.user_id=$2 OR (a.id IS NOT NULL AND (a.user_id=$2 OR $3))){tail}"
    )))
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
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{FEED} WHERE a.id IS NOT NULL AND c.agent_id=$1 AND c.active AND f.active AND f.deleted_at IS NULL
            AND ($2::integer[] IS NULL OR f.id=ANY($2)) ORDER BY f.id"
    )))
    .bind(agent)
    .bind(calendar_ids)
    .fetch_all(db)
    .await?)
}

/// Resolve a mixed selection in input order. A grant on one event does not
/// grant the whole calendar. Recheck the exact (connection, feed) pairs after
/// the connection facade has locked their active owners and shares.
pub(super) async fn selected_feeds(
    db: &mut PgConnection,
    user: i32,
    global: bool,
    ids: &[i32],
) -> Result<Vec<Feed>, ApiError> {
    let personal: Vec<(i32, i32)> = sqlx::query_as(
        "SELECT c.id,f.id FROM public.calendar_feeds f
         JOIN public.connections c ON c.id=f.connection_id
         WHERE f.id=ANY($1) AND c.user_id IS NOT NULL AND f.deleted_at IS NULL
         ORDER BY c.id,f.id",
    )
    .bind(ids)
    .fetch_all(&mut *db)
    .await?;
    crate::app::connection::resources::require_calendars(db, user, &personal).await?;
    let (accounts, calendars): (Vec<_>, Vec<_>) = personal.into_iter().unzip();
    let feeds = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{FEED} JOIN unnest($1::int[]) WITH ORDINALITY wanted(id,pos) ON wanted.id=f.id
         WHERE f.deleted_at IS NULL AND (
           (c.user_id IS NULL AND a.id IS NOT NULL AND (a.user_id=$2 OR $3)) OR
           (c.user_id IS NOT NULL AND f.active AND (c.id,f.id) IN (
                SELECT * FROM unnest($4::int[],$5::int[]))))
         ORDER BY wanted.pos"
    )))
    .bind(ids).bind(user).bind(global).bind(accounts).bind(calendars)
    .fetch_all(db).await?;
    if feeds.len() != ids.len() {
        return Err(missing("Calendar not found"));
    }
    Ok(feeds)
}

pub(super) async fn delegated_feeds(
    db: &mut PgConnection,
    connections: &[i32],
    calendar_ids: Option<&[i32]>,
) -> Result<Vec<Feed>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{FEED} WHERE a.id IS NOT NULL AND c.id=ANY($1) AND c.active AND f.active AND f.deleted_at IS NULL
            AND ($2::integer[] IS NULL OR f.id=ANY($2)) ORDER BY f.id"
    )))
    .bind(connections)
    .bind(calendar_ids)
    .fetch_all(db)
    .await
}

pub(super) async fn has_unsent(db: &mut PgConnection, feeds: &[Feed]) -> Result<bool, sqlx::Error> {
    let remote: Vec<_> = feeds.iter().filter(|feed| feed.remote()).map(|feed| feed.id).collect();
    if remote.is_empty() {
        return Ok(false);
    }
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.calendar_events WHERE calendar_id=ANY($1) AND synced_revision<revision)",
    ).bind(remote).fetch_one(db).await
}

pub(super) async fn delegated_owner(
    db: &mut PgConnection,
    connections: &[i32],
    id: i32,
) -> Result<i32, ApiError> {
    sqlx::query_scalar(
        "SELECT c.agent_id FROM public.calendar_feeds f
         JOIN public.connections c ON c.id=f.connection_id
         WHERE f.id=$1 AND c.id=ANY($2) AND c.active AND f.deleted_at IS NULL",
    ).bind(id).bind(connections).fetch_optional(db).await?
        .ok_or_else(|| missing("Calendar not found"))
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
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{FEED} WHERE a.id IS NOT NULL AND c.id=ANY($1) AND c.active AND f.deleted_at IS NULL AND f.id=$2
         {tail}"
    )))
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

const EVENT_FIELDS: &str =
    "id,uid,contact_id,process_definition_id,process_scheduled_by_agent,content_encrypted,content_hash,recurring,
                            revision,synced_revision,conflict,deleted_at IS NOT NULL AS deleted,
                            parent_event_id,remote_content_encrypted";

/// Contact holds its directory lock through the merge or retirement.
/// Lock current events first, then include revisions committed while waiting.
pub(crate) async fn replace_contact_reference(
    db: &mut PgConnection,
    from: Uuid,
    to: Option<Uuid>,
) -> Result<(u64, u64), sqlx::Error> {
    let events = sqlx::query("UPDATE public.calendar_events SET contact_id=$2 WHERE contact_id=$1")
        .bind(from).bind(to).execute(&mut *db).await?;
    let revisions = sqlx::query(
        "UPDATE public.calendar_event_revisions SET contact_id=$2 WHERE contact_id=$1",
    ).bind(from).bind(to).execute(db).await?;
    Ok((events.rows_affected(), revisions.rows_affected()))
}

/// HTTP identifies events by local ID, tools by provider UID. Resolve the
/// selected event once under the same feed lock, after checking input rights.
#[derive(Clone, Copy)]
pub(super) enum EventKey<'a> {
    Id(Uuid),
    Uid(&'a str),
}

impl EventKey<'_> {
    pub(super) async fn lock(self, db: &mut PgConnection, calendar: i32) -> Result<Event, ApiError> {
        match self {
            Self::Id(id) => by_id(db, calendar, id, true).await,
            Self::Uid(uid) => by_uid(db, calendar, uid).await?
                .ok_or_else(|| missing("Calendar event not found")),
        }
    }
}

pub(super) async fn by_id(
    db: &mut PgConnection,
    calendar: i32,
    id: Uuid,
    lock: bool,
) -> Result<Event, ApiError> {
    let tail = if lock { " FOR UPDATE" } else { "" };
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {EVENT_FIELDS} FROM public.calendar_events WHERE calendar_id=$1 AND id=$2{tail}"
    )))
    .bind(calendar)
    .bind(id)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| missing("Calendar event not found"))
}

/// Relaunch locks the event before either trigger. This query deliberately
/// reads only the association until it has acquired the event row.
pub(super) async fn lock_trigger_event(
    db: &mut PgConnection,
    calendar: i32,
    trigger: Uuid,
) -> Result<Event, ApiError> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {EVENT_FIELDS} FROM public.calendar_events WHERE calendar_id=$1
           AND id=(SELECT event_id FROM public.calendar_triggers WHERE calendar_id=$1 AND id=$2)
         FOR UPDATE",
    ))).bind(calendar).bind(trigger).fetch_optional(db).await?
        .ok_or_else(|| missing("Calendar execution not found"))
}

/// Check a sealed detail or action list without reading the event payload,
/// decrypting instructions or expanding the current recurrence.
pub(super) async fn observed_event(
    db: &mut PgConnection,
    calendar: i32,
    uid: &str,
    actions: Option<&[Uuid]>,
) -> Result<Option<Uuid>, sqlx::Error> {
    let Some(event) = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.calendar_events WHERE calendar_id=$1 AND uid=$2
           AND (NOT $3 OR deleted_at IS NULL) FOR SHARE",
    ).bind(calendar).bind(uid).bind(actions.is_some())
        .fetch_optional(&mut *db).await?
    else { return Ok(None) };
    if let Some(ids) = actions {
        let visible = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM public.calendar_actions
             WHERE event_id=$1 AND id=ANY($2) AND deleted_at IS NULL ORDER BY id FOR SHARE",
        ).bind(event).bind(ids).fetch_all(db).await?;
        if visible.len() != ids.len() { return Ok(None); }
    }
    Ok(Some(event))
}

pub(super) async fn by_uid(
    db: &mut PgConnection,
    calendar: i32,
    uid: &str,
) -> Result<Option<Event>, ApiError> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {EVENT_FIELDS} FROM public.calendar_events WHERE calendar_id=$1 AND uid=$2 FOR UPDATE")))
        .bind(calendar).bind(uid).fetch_optional(db).await?)
}

/// Only synchronization needs provider metadata. Lock matching rows in
/// the same UID order as the validated provider batch.
#[derive(FromRow)]
pub(super) struct Replica {
    #[sqlx(flatten)]
    pub(super) event: Event,
    pub(super) remote_etag: Option<String>,
    pub(super) remote_href_hash: Option<String>,
    pub(super) remote_href_encrypted: Option<String>,
}

pub(super) async fn lock_replicas(
    db: &mut PgConnection,
    calendar: i32,
    uids: &[String],
) -> Result<std::collections::BTreeMap<String, Replica>, sqlx::Error> {
    let rows: Vec<Replica> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {EVENT_FIELDS},remote_etag,remote_href_hash,remote_href_encrypted
         FROM public.calendar_events WHERE calendar_id=$1 AND uid=ANY($2)
         ORDER BY uid COLLATE \"C\" FOR UPDATE",
    ))).bind(calendar).bind(uids).fetch_all(db).await?;
    Ok(rows.into_iter().map(|row| (row.event.uid.clone(), row)).collect())
}

/// The caller owns the feed lease and holds each missing row lock from
/// the snapshot comparison. Read the encrypted payloads one page at a time.
pub(super) async fn missing_replicas(
    db: &mut PgConnection,
    calendar: i32,
    ids: &[Uuid],
) -> Result<Vec<Event>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {EVENT_FIELDS} FROM public.calendar_events
         WHERE calendar_id=$1 AND id=ANY($2) AND deleted_at IS NULL ORDER BY id"
    ))).bind(calendar).bind(ids).fetch_all(db).await
}

pub(super) async fn document(
    db: &mut PgConnection,
    event: &Event,
    key: &Encryption,
) -> Result<Component, ApiError> {
    let exceptions = if event.recurring {
        sqlx::query_scalar(
            "SELECT content_encrypted FROM public.calendar_event_exceptions
             WHERE event_id=$1 ORDER BY recurrence_key",
        )
        .bind(event.id)
        .fetch_all(db)
        .await?
    } else {
        Vec::new()
    };
    assemble(event, exceptions, key)
}

fn assemble(
    event: &Event,
    exceptions: Vec<String>,
    key: &Encryption,
) -> Result<Component, ApiError> {
    let content = decrypt(event.content_encrypted.clone(), Some(key))?;
    let mut root = ical::parse(&content).map_err(invalid)?;
    for value in exceptions {
        let value = decrypt(value, Some(key))?;
        let mut exception = ical::parse(&value).map_err(invalid)?;
        root.children.extend(
            exception
                .children
                .drain(..)
                .filter(|part| part.name == "VEVENT"),
        );
    }
    Ok(root)
}

// Keep only a small page of encrypted
// documents and decode one at a time, including its ordered exceptions.
pub(super) const SERIES_PAGE: i64 = 16;
const SERIES_FIELDS: &str =
    "e.calendar_id, ARRAY(SELECT x.content_encrypted FROM public.calendar_event_exceptions x
                          WHERE e.recurring AND x.event_id=e.id ORDER BY x.recurrence_key) AS exceptions";

#[derive(FromRow)]
struct Series {
    #[sqlx(flatten)]
    event: Event,
    calendar_id: i32,
    exceptions: Vec<String>,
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
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "UPDATE public.calendar_events SET content_encrypted=$2,content_hash=$3,start_at=$4,end_at=$5,
              recurring=$6,contact_id=$7,process_definition_id=$8, revision=revision+1,
              synced_revision=CASE WHEN $9 THEN synced_revision ELSE revision+1 END, has_actions=true,
              actions_planned_until=NULL,deleted_at=NULL,deleted_by=NULL,updated_at=clock_timestamp(),updated_by=$10,
              conflict=false,process_scheduled_by_agent=$11
             WHERE id=$1 RETURNING {EVENT_FIELDS}",
        ))).bind(existing.id).bind(&encoded).bind(&hash).bind(event.start).bind(event.end).bind(recurring)
        .bind(command.contact).bind(command.process).bind(command.local).bind(command.actor)
        .bind(command.scheduled_by_agent).fetch_one(&mut *db).await?
    } else {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "INSERT INTO public.calendar_events (id,calendar_id,uid,content_encrypted,content_hash,start_at,end_at,
                recurring,contact_id,process_definition_id,parent_event_id,synced_revision,created_by,has_actions,process_scheduled_by_agent)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,CASE WHEN $12 THEN 0 ELSE 1 END,$13,true,$14)
             RETURNING {EVENT_FIELDS}",
        ))).bind(Uuid::new_v4()).bind(feed.id).bind(&event.uid).bind(&encoded).bind(&hash).bind(event.start)
        .bind(event.end).bind(recurring).bind(command.contact).bind(command.process).bind(command.parent)
        .bind(command.local).bind(command.actor).bind(command.scheduled_by_agent).fetch_one(&mut *db).await?
    };
    if command.existing.is_some() {
        sqlx::query("DELETE FROM public.calendar_projection_windows WHERE event_id=$1")
            .bind(saved.id).execute(&mut *db).await?;
        sqlx::query("DELETE FROM public.calendar_event_exceptions WHERE event_id=$1")
            .bind(saved.id).execute(&mut *db).await?;
    }
    // Preserve the calendar envelope, including VTIMEZONE, around each
    // individual exception. Validate recurrence identities across pages.
    primary.children.retain(|c| c.name != "VEVENT");
    let mut identities = std::collections::BTreeSet::new();
    for page in root.children.chunks(SERIES_PAGE as usize) {
        let mut recurrences = Vec::new();
        let mut contents = Vec::new();
        for part in page.iter().filter(|c| c.name == "VEVENT") {
            let Some(prop) = part.get("RECURRENCE-ID") else { continue; };
            let recurrence = Temporal::from_property(prop, zone).map_err(invalid)?.key();
            if event.uid != part.text("UID") || !identities.insert(recurrence.clone()) {
                return Err(invalid("Conflicting Calendar recurrence exception"));
            }
            primary.children.push(part.clone());
            recurrences.push(recurrence);
            contents.push(key.encrypt(&primary.encode()));
            primary.children.pop();
        }
        if !recurrences.is_empty() {
            sqlx::query(
                "INSERT INTO public.calendar_event_exceptions(id,event_id,recurrence_key,content_encrypted)
                 SELECT gen_random_uuid(),$1,x.recurrence,x.content
                 FROM unnest($2::text[],$3::text[]) x(recurrence,content)",
            ).bind(saved.id).bind(recurrences).bind(contents).execute(&mut *db).await?;
        }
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
    if command.existing.is_some() {
        project_revision(db, feed, &saved, root, key).await?;
    } else {
        // Fresh UUIDs cannot yet have previous projections or Work receipts.
        plan(db, feed, &saved, root, key).await?;
    }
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
        sqlx::query("UPDATE public.calendar_feeds SET sync_requested=true WHERE id=$1 AND NOT sync_requested")
            .bind(feed.id)
            .execute(db)
            .await?;
    }
    Ok(())
}

/// Resolve a locked conflict. The remote calendar owns only iCalendar
/// fields. Local references and the authority of the scheduler stay intact.
pub(super) async fn resolve_conflict(
    db: &mut PgConnection,
    feed: &Feed,
    event: &Event,
    key: &Encryption,
    actor: i32,
    local: bool,
) -> Result<Event, ApiError> {
    let source = if local {
        if event.deleted {
            return delete(db, feed, event, key, Some(actor), true).await;
        }
        Some(document(db, event, key).await?)
    } else {
        event.remote_content_encrypted.clone()
            .map(|value| decrypt(value, Some(key))).transpose()?
            .filter(|value| !value.is_empty())
            .map(|value| ical::parse(&value).map_err(invalid)).transpose()?
    };
    if let Some(document) = source {
        return save(db, feed, key, Save {
            document: &document,
            existing: Some(event),
            contact: event.contact_id,
            process: event.process_definition_id,
            parent: None,
            actor: Some(actor),
            local,
            scheduled_by_agent: event.process_scheduled_by_agent,
        }).await;
    }
    if !event.deleted {
        return delete(db, feed, event, key, Some(actor), false).await;
    }
    // Both sides have already deleted the event. Do not duplicate its tombstone.
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE public.calendar_events SET conflict=false WHERE id=$1 RETURNING {EVENT_FIELDS}"
    ))).bind(event.id).fetch_one(db).await?)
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
    let deleted: Event=sqlx::query_as(sqlx::AssertSqlSafe(format!("UPDATE public.calendar_events SET revision=revision+1,
         synced_revision=CASE WHEN $3 THEN synced_revision ELSE revision+1 END,
         deleted_at=clock_timestamp(),deleted_by=$2,actions_planned_until=NULL,conflict=false WHERE id=$1
         RETURNING {EVENT_FIELDS}")))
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

/// The caller holds the feed lock. Read and lock live events in stable,
/// bounded pages, without retaining every ID or performing a read per row.
pub(super) async fn replan_feed(
    db: &mut PgConnection,
    feed: &Feed,
    key: &Encryption,
) -> Result<(), ApiError> {
    let mut after = None::<Uuid>;
    loop {
        let events: Vec<Series> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {EVENT_FIELDS},{SERIES_FIELDS} FROM public.calendar_events e
             WHERE calendar_id=$1 AND deleted_at IS NULL AND ($2::uuid IS NULL OR id>$2)
             ORDER BY id LIMIT $3 FOR UPDATE OF e"
        ))).bind(feed.id).bind(after).bind(SERIES_PAGE).fetch_all(&mut *db).await?;
        let done = events.len() < SERIES_PAGE as usize;
        for Series { event, exceptions, .. } in events {
            after = Some(event.id);
            let root = assemble(&event, exceptions, key)?;
            project_revision(db, feed, &event, &root, key).await?;
        }
        if done {
            return Ok(());
        }
    }
}

pub(super) async fn project_revision(
    db: &mut PgConnection,
    feed: &Feed,
    event: &Event,
    root: &Component,
    key: &Encryption,
) -> Result<(), ApiError> {
    sqlx::query("DELETE FROM public.calendar_occurrences WHERE event_id=$1 AND event_revision<>$2")
        .bind(event.id)
        .bind(event.revision)
        .execute(&mut *db)
        .await?;
    if let Some(agent) = feed.agent_id {
        cancel_pending(db, agent, event.id).await?;
    }
    plan(db, feed, event, root, key).await
}

async fn plan(
    db: &mut PgConnection,
    feed: &Feed,
    event: &Event,
    root: &Component,
    key: &Encryption,
) -> Result<(), ApiError> {
    let now = Utc::now();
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
    let zone = feed.zone()?;
    let schedule_actions =
        projection::Schedule::load(db, event, schedule && feed.actions_enabled).await?;
    let windows = if event.recurring {
        schedule_actions.windows(root, zone, window)?
    } else {
        vec![window]
    };
    let mut wake = false;
    for (from, to) in windows {
        if event.recurring {
            static EXPANSION: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
            let permit = EXPANSION
                .acquire()
                .await
                .map_err(|_| ApiError::internal())?;
            let root = root.clone();
            let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
            // Keep only the next database batch in flight. A dropped transaction
            // disconnects the producer without acknowledging partial coverage.
            let producer = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                let mut batch = Vec::new();
                ical::visit(&root, zone, from, to, |_, mut occurrence| {
                    if sender.is_closed() {
                        return false;
                    }
                    // The projection reads descriptions from the encrypted event.
                    occurrence.description = String::new();
                    batch.push(occurrence);
                    batch.len() < projection::BATCH
                        || sender.blocking_send(std::mem::take(&mut batch)).is_ok()
                })?;
                if !batch.is_empty() {
                    let _ = sender.blocking_send(batch);
                }
                Ok::<_, &'static str>(())
            });
            while let Some(batch) = receiver.recv().await {
                wake |= projection::write(db, feed, event, key, &batch, &schedule_actions).await?;
            }
            producer
                .await
                .map_err(|_| ApiError::internal())?
                .map_err(invalid)?;
        } else {
            let main = ical::master(root).map_err(invalid)?;
            let occurrence = ical::occurrence(&root.children[main], zone).map_err(invalid)?;
            wake =
                projection::write(db, feed, event, key, &[occurrence], &schedule_actions).await?;
        }
        if event.recurring {
            sqlx::query("INSERT INTO public.calendar_projection_windows(id,event_id,event_revision,start_at,end_at) VALUES($1,$2,$3,$4,$5)
                  ON CONFLICT(event_id,event_revision,start_at,end_at) DO UPDATE SET built_at=clock_timestamp()")
                .bind(Uuid::new_v4()).bind(event.id).bind(event.revision).bind(from).bind(to).execute(&mut *db).await?;
        }
    }
    if wake {
        super::dispatch::wake(db).await?;
    }
    if schedule {
        sqlx::query("UPDATE public.calendar_events SET has_actions=true,actions_planned_until=$2 WHERE id=$1")
            .bind(event.id).bind(window.1).execute(db).await?;
    }
    Ok(())
}

pub(super) async fn ensure_coverage(
    db: &mut PgConnection,
    feeds: &[Feed],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    key: &Encryption,
) -> Result<(), ApiError> {
    if feeds.is_empty() {
        return Ok(());
    }
    let by_calendar: BTreeMap<_, _> = feeds.iter().map(|feed| (feed.id, feed)).collect();
    let ids: Vec<_> = by_calendar.keys().copied().collect();
    let needs = "e.calendar_id=ANY($1) AND e.deleted_at IS NULL AND e.recurring AND NOT EXISTS(
        SELECT FROM public.calendar_projection_windows w WHERE w.event_id=e.id AND w.event_revision=e.revision
          AND w.start_at<=$2 AND w.end_at>=$3 AND w.built_at>now()-interval '30 days')";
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
    let mut after = None::<Uuid>;
    loop {
        // Acquire locks in stable order. A competing projection may have
        // committed while we waited. Recheck all windows with a fresh snapshot
        // before loading the encrypted documents for the remaining misses.
        let pending: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT e.id FROM public.calendar_events e
             WHERE {needs} AND ($4::uuid IS NULL OR e.id>$4)
             ORDER BY e.id LIMIT $5 FOR UPDATE OF e"
        )))
        .bind(&ids).bind(from).bind(to).bind(after).bind(SERIES_PAGE)
        .fetch_all(&mut *db).await?;
        after = pending.last().copied();
        if pending.is_empty() {
            return Ok(());
        }
        let events: Vec<Series> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {EVENT_FIELDS},{SERIES_FIELDS} FROM public.calendar_events e
             WHERE {needs} AND e.id=ANY($4) ORDER BY e.id"
        )))
        .bind(&ids).bind(from).bind(to).bind(&pending)
        .fetch_all(&mut *db).await?;
        for Series { calendar_id, event, exceptions } in events {
            let Some(feed) = by_calendar.get(&calendar_id) else { continue; };
            let root = assemble(&event, exceptions, key)?;
            project(db, feed, &event, &root, key, (lower, upper), false).await?;
        }
        if pending.len() < SERIES_PAGE as usize {
            return Ok(());
        }
    }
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
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{FEED} WHERE f.id=$1 AND c.id=$2 AND f.active AND f.deleted_at IS NULL{tail}"
    )))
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
    sqlx::query_as(sqlx::AssertSqlSafe(format!("{FEED}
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
          ORDER BY f.id FOR SHARE OF c,u{tail}")))
        .bind(agent).bind(ids).bind(uid).bind(write).fetch_all(db).await
}
