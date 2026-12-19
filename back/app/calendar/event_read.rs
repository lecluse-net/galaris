//! Agent-scoped event windows and revision-consistent event detail.

use axum::{
    Json,
    extract::{Path, Query, RawQuery, State},
    http::HeaderMap,
};
use chrono::{DateTime, Datelike, NaiveDate, TimeDelta, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use super::{
    event_store::{self as store, Feed},
    ical::{self, local},
    journal::decrypt,
    router::{begin, invalid, missing},
};
use crate::{
    app::process::scheduled_definition,
    core::{
        http::{ApiError, AppState},
        params::crypto::Encryption,
        user::Actor,
    },
};

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Period {
    #[default]
    Month,
    Week,
    Day,
    Next30,
}

#[derive(Deserialize)]
pub(super) struct Filter {
    agent_id: Option<i32>,
    start: Option<DateTime<Utc>>,
    end: Option<DateTime<Utc>>,
    #[serde(default)]
    period: Period,
    month: Option<String>,
    #[serde(default = "default_zone")]
    timezone_name: String,
}

fn default_zone() -> String {
    "Europe/Paris".into()
}

fn range(filter: &Filter, now: DateTime<Utc>) -> Result<(DateTime<Utc>, DateTime<Utc>), ApiError> {
    match (filter.start, filter.end) {
        (Some(start), Some(end)) => return Ok((start, end)),
        (None, None) => {}
        _ => return Err(invalid("Both start and end are required")),
    }
    let zone: Tz = filter
        .timezone_name
        .parse()
        .map_err(|_| invalid("Unknown IANA timezone"))?;
    let current = now.with_timezone(&zone);
    let invalid_date = || invalid("Invalid Calendar date window");
    if matches!(filter.period, Period::Next30) {
        let next = current
            .naive_local()
            .checked_add_signed(TimeDelta::days(30))
            .ok_or_else(invalid_date)?;
        return Ok((now, local(zone, next).map_err(invalid)?.with_timezone(&Utc)));
    }
    let (from, to) = match filter.period {
        Period::Week | Period::Day => {
            let monday = if matches!(filter.period, Period::Week) {
                i64::from(current.weekday().num_days_from_monday())
            } else {
                0
            };
            let from = current
                .date_naive()
                .checked_sub_signed(TimeDelta::days(monday))
                .ok_or_else(invalid_date)?;
            let to = from
                .checked_add_signed(TimeDelta::days(if matches!(filter.period, Period::Week) {
                    7
                } else {
                    1
                }))
                .ok_or_else(invalid_date)?;
            (from, to)
        }
        Period::Month => {
            let from = if let Some(month) = &filter.month {
                if month.len() != 7 {
                    return Err(invalid("month must use YYYY-MM"));
                }
                NaiveDate::parse_from_str(&format!("{month}-01"), "%Y-%m-%d")
                    .map_err(|_| invalid("month must use YYYY-MM"))?
            } else {
                current.date_naive().with_day(1).ok_or_else(invalid_date)?
            };
            let to = from
                .checked_add_months(chrono::Months::new(1))
                .ok_or_else(invalid_date)?;
            (from, to)
        }
        Period::Next30 => unreachable!(),
    };
    let midnight = |day: NaiveDate| {
        day.and_hms_opt(0, 0, 0)
            .ok_or_else(invalid_date)
            .and_then(|date| local(zone, date).map_err(invalid))
            .map(|d| d.with_timezone(&Utc))
    };
    Ok((midnight(from)?, midnight(to)?))
}

#[derive(FromRow)]
struct GridRow {
    calendar_id: i32,
    occurrence_id: Uuid,
    event_id: Uuid,
    uid: String,
    contact_id: Option<Uuid>,
    recurrence_key: String,
    revision: i32,
    recurring: bool,
    conflict: bool,
    synced_revision: i32,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    payload_encrypted: String,
}

#[derive(Serialize)]
pub(super) struct Window {
    pub(super) items: Vec<Value>,
    pub(super) total: usize,
    pub(super) complete: bool,
    pub(super) stale_calendar_ids: Vec<i32>,
}

fn checked_range(from: DateTime<Utc>, to: DateTime<Utc>) -> Result<(), ApiError> {
    if to <= from || to - from > TimeDelta::days(32) {
        return Err(invalid(
            "Calendar queries require a timezone-aware window of at most one month",
        ));
    }
    Ok(())
}

pub(super) async fn window(
    db: &mut PgConnection,
    key: &Encryption,
    feeds: &[Feed],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    requested: Option<&[i32]>,
) -> Result<Window, ApiError> {
    checked_range(from, to)?;
    store::ensure_coverage(db, feeds, from, to, key).await?;
    let calendars: std::collections::BTreeMap<_, _> =
        feeds.iter().map(|feed| (feed.id, feed)).collect();
    let calendar_ids: Vec<_> = calendars.keys().copied().collect();
    let rows: Vec<GridRow>=sqlx::query_as("SELECT o.calendar_id,o.id AS occurrence_id,e.id AS event_id,
                e.uid,e.contact_id,o.recurrence_key,e.revision,e.recurring,e.conflict,e.synced_revision,
                o.start_at AS start,o.end_at AS end,o.payload_encrypted
        FROM public.calendar_occurrences o JOIN LATERAL (
            SELECT e.id,e.uid,e.contact_id,e.revision,e.recurring,e.conflict,e.synced_revision
            FROM public.calendar_events e WHERE e.id=o.event_id AND e.deleted_at IS NULL AND e.revision=o.event_revision LIMIT 1
        ) e ON true
        WHERE o.calendar_id=ANY($1) AND o.start_at<$3
          AND (o.end_at>$2 OR (o.start_at=o.end_at AND o.start_at>=$2))
        ORDER BY o.start_at,o.id LIMIT 10001")
        .bind(calendar_ids).bind(from).bind(to).fetch_all(db).await?;
    if rows.len() > 10_000 {
        return Err(invalid(
            "Calendar window exceeds 10000 occurrences; request a shorter date range",
        ));
    }
    let now = Utc::now();
    let stale: Vec<_> = feeds
        .iter()
        .filter(|feed| feed.stale(now))
        .map(|feed| feed.id)
        .collect();
    let complete = stale.is_empty()
        && requested.is_none_or(|ids| ids.iter().all(|id| calendars.contains_key(id)));
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(feed) = calendars.get(&row.calendar_id) else {
            continue;
        };
        let payload = decrypt(row.payload_encrypted, Some(key))?;
        let payload: Value = serde_json::from_str(&payload)
            .map_err(|_| invalid("Invalid stored Calendar occurrence"))?;
        let sync_state = if feed.source_kind == "internal" {
            "local"
        } else if row.conflict {
            "conflict"
        } else if row.synced_revision == row.revision {
            "synced"
        } else {
            "pending"
        };
        items.push(json!({
            "contact_id":row.contact_id,"source_kind":"calendar","source_uri":null,"informational":false,"temporal":null,
            "event_id":row.event_id,"occurrence_id":row.occurrence_id,"recurrence_key":row.recurrence_key,
            "revision":row.revision,"recurring":row.recurring,"sync_state":sync_state,
            "calendar_id":feed.id,"calendar_label":feed.label,"uid":row.uid,"start":row.start,"end":row.end,
            "summary":payload["summary"].as_str().unwrap_or_default(),"description":payload["description"].as_str().unwrap_or_default(),
            "location":payload["location"].as_str().unwrap_or_default(),"all_day":payload["all_day"].as_bool().unwrap_or_default(),
            "status":payload["status"].as_str().unwrap_or_default(),"transparent":payload["transparent"].as_bool().unwrap_or_default(),
            "start_date":payload["start_date"],"end_date":payload["end_date"],"timezone_name":payload["timezone_name"].as_str().unwrap_or("UTC"),
            "untrusted_content":true
        }));
    }
    Ok(Window {
        total: items.len(),
        items,
        complete,
        stale_calendar_ids: stale,
    })
}

pub(super) async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(filter): Query<Filter>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Window>, ApiError> {
    let mut ids = Vec::new();
    if let Some(raw) = raw {
        for (name, value) in url::form_urlencoded::parse(raw.as_bytes()) {
            if name == "calendar_ids" {
                ids.push(
                    value
                        .parse::<i32>()
                        .map_err(|_| invalid("Invalid Calendar filter"))?,
                );
            }
        }
    }
    let ids = (!ids.is_empty()).then_some(ids);
    let (from, to) = range(&filter, Utc::now())?;
    checked_range(from, to)?;
    let (mut tx, global) = begin(&state, &actor, &headers, true).await?;
    let feeds = if let Some(agent_id) = filter.agent_id {
        let agent = sqlx::query_scalar::<_, i32>(
            "SELECT id FROM public.agents
        WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3) FOR SHARE",
        )
        .bind(agent_id)
        .bind(actor.user.id)
        .bind(global)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| missing("Agent not found"))?;
        store::feeds(&mut tx, agent, ids.as_deref()).await?
    } else {
        let mut feeds = Vec::new();
        let selected = ids
            .as_deref()
            .filter(|v| v.len() <= 100)
            .ok_or_else(|| invalid("Select up to 100 calendars"))?;
        for id in selected {
            feeds.push(
                store::event_feed(&mut tx, *id, actor.user.id, global, None, false, false).await?,
            );
        }
        feeds
    };
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let result = window(&mut tx, key, &feeds, from, to, ids.as_deref()).await?;
    tx.commit().await?;
    Ok(Json(result))
}

#[derive(Deserialize)]
pub(super) struct Detail {
    recurrence_key: Option<String>,
}

pub(super) async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, event)): Path<(i32, Uuid)>,
    Query(filter): Query<Detail>,
) -> Result<Json<Value>, ApiError> {
    let (mut tx, global) = begin(&state, &actor, &headers, true).await?;
    let feed = store::event_feed(
        &mut tx,
        id,
        actor.user.id,
        global,
        Some(event),
        false,
        false,
    )
    .await?;
    let row = store::by_id(&mut tx, id, event, false).await?;
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let result = detail_value(&mut tx, &feed, &row, filter.recurrence_key.as_deref(), key).await?;
    tx.commit().await?;
    Ok(Json(result))
}

pub(super) async fn detail_value(
    db: &mut PgConnection,
    feed: &Feed,
    row: &store::Event,
    recurrence_key: Option<&str>,
    key: &Encryption,
) -> Result<Value, ApiError> {
    let id = feed.id;
    let root = store::document(db, row, key).await?;
    let zone = feed.zone()?;
    let index = ical::master(&root).map_err(invalid)?;
    let master = &root.children[index];
    let selected = if let Some(key) = recurrence_key {
        ical::find_occurrence(&root, zone, key)
            .map_err(invalid)?
            .ok_or_else(|| missing("Calendar occurrence not found"))?
    } else {
        master.clone()
    };
    let item = ical::occurrence(&selected, zone).map_err(invalid)?;
    let process = if let Some(process) = row.process_definition_id {
        scheduled_definition::options(
            db,
            feed.agent_id.ok_or_else(|| missing("Agent required"))?,
            Some(process),
        )
        .await?
        .pop()
    } else {
        None
    };
    let result = json!({
        "contact_id":row.contact_id,"event_id":row.id,"calendar_id":id,"uid":row.uid,"revision":row.revision,
        "process_definition_id":row.process_definition_id,"process_label":process.as_ref().map(|p| &p.label),
        "process_code":process.and_then(|p| p.code),
        "timezone":item.timezone_name,"summary":item.summary,"description":item.description,"location":item.location,
        "start":item.start,"end":item.end,"all_day":item.all_day,"start_date":item.start_date,"end_date":item.end_date,
        "recurring":row.recurring,"deleted":row.deleted,"parent_event_id":row.parent_event_id,
        "rrule":master.get("RRULE").map(|rule| &rule.value),
        "rdates":ical::recurrence_dates(master,"RDATE",zone).map_err(invalid)?,
        "exdates":ical::recurrence_dates(master,"EXDATE",zone).map_err(invalid)?,
        "alarms":item.alarms,"ical":root.encode(),"sync_state":store::sync_state(feed,row)
    });
    Ok(result)
}
