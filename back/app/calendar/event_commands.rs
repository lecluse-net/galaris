//! Calendar commands. The HTTP adapters supply the owner's authorization and
//! the store commits the revision, occurrence projection, and outbound work together.

use crate::core::events::Fact;
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use chrono::{TimeDelta, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Deserializer, Serialize};
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::{
    event_store::{self as store, Event, Feed, Receipt, Save},
    ical::{self, Component, Property, Temporal},
    journal::decrypt,
    router::{begin_edit, invalid, missing},
};
use crate::{
    app::{contact::reference, process::scheduled_definition},
    core::{
        authorize,
        http::{ApiError, AppState},
        params::crypto::Encryption,
        user::Actor,
    },
};

const PROCESS: &[&str] = &["PROCESS_LAUNCH", "PROCESS_ADMIN"];

fn forbidden(detail: &'static str) -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, detail)
}
fn conflict(detail: &'static str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, detail)
}

fn key(state: &AppState) -> Result<&Encryption, ApiError> {
    state.encryption.as_deref().ok_or_else(ApiError::internal)
}

fn zone(value: &str) -> Result<Tz, ApiError> {
    value.parse().map_err(|_| invalid("Unknown IANA timezone"))
}

fn default_zone() -> String {
    "Europe/Paris".into()
}

fn length(value: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&value.chars().count())
}

fn writable(feed: &Feed) -> Result<(), ApiError> {
    if !feed.connection_active {
        return Err(forbidden("Calendar connection is inactive"));
    }
    if !feed.active || !feed.writable || feed.source_kind == "ical" {
        return Err(forbidden("Calendar is not writable"));
    }
    Ok(())
}

fn revision(event: &Event, expected: i32) -> Result<(), ApiError> {
    if event.deleted {
        return Err(missing("Calendar event not found"));
    }
    if expected < 1 {
        return Err(invalid("Expected a positive Calendar event revision"));
    }
    if event.revision != expected || event.conflict {
        return Err(conflict("Calendar event changed; reload before editing"));
    }
    Ok(())
}

async fn validate_contact(
    db: &mut PgConnection,
    agent: Option<i32>,
    contact: Option<Uuid>,
) -> Result<(), ApiError> {
    if let Some(id) = contact
        && !reference::validate(
            db,
            agent.ok_or_else(|| invalid("Agent contact unavailable"))?,
            id,
        )
        .await?
    {
        return Err(invalid("Contact not found for this calendar agent"));
    }
    Ok(())
}

async fn process_privilege(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
) -> Result<(), ApiError> {
    if !authorize::lock_any(db, actor.user.id, actor.role_id, PROCESS).await? {
        return Err(forbidden("Process launch permission is required"));
    }
    Ok(())
}

async fn validate_process(
    db: &mut PgConnection,
    agent: Option<i32>,
    id: Option<i32>,
) -> Result<(), ApiError> {
    if let Some(id) = id {
        if id <= 0 {
            return Err(invalid("Invalid process definition"));
        }
        if scheduled_definition::options(
            db,
            agent.ok_or_else(|| forbidden("Agent required for scheduling"))?,
            Some(id),
        )
        .await?
        .is_empty()
        {
            return Err(forbidden(
                "The selected process is unavailable to the scheduled agent",
            ));
        }
    }
    Ok(())
}

fn set_alarm(event: &mut Component, minutes: Option<i64>, clear: bool) {
    if minutes.is_some() || clear {
        event
            .children
            .retain(|component| component.name != "VALARM");
    }
    if let Some(minutes) = minutes {
        let mut alarm = Component::new("VALARM");
        alarm.set(Property::raw("ACTION", "DISPLAY"));
        alarm.set(Property::text("DESCRIPTION", &event.text("SUMMARY", 500)));
        let mut trigger = if minutes == 0 {
            "P0D".to_owned()
        } else {
            "-P".to_owned()
        };
        if minutes >= 1440 {
            trigger.push_str(&format!("{}D", minutes / 1440));
        }
        if minutes % 1440 != 0 {
            trigger.push('T');
            if minutes % 1440 >= 60 {
                trigger.push_str(&format!("{}H", minutes % 1440 / 60));
            }
            if minutes % 60 != 0 {
                trigger.push_str(&format!("{}M", minutes % 60));
            }
        }
        alarm.set(Property::raw("TRIGGER", trigger));
        event.children.push(alarm);
    }
}

fn stamp(event: &mut Component) {
    event.set(Temporal::Timed(Utc::now().fixed_offset()).property("DTSTAMP", chrono_tz::UTC));
}

fn pair(start: Temporal, end: Temporal, timezone: Tz) -> Result<(), ApiError> {
    if start.day().is_some() != end.day().is_some()
        || start.utc(timezone).map_err(invalid)? >= end.utc(timezone).map_err(invalid)?
    {
        return Err(invalid(
            "start and end must use the same type, with end after start",
        ));
    }
    Ok(())
}

fn recurrence_rule(value: &str) -> Result<Property, ApiError> {
    if !length(value, 1, 2000) || value.contains(['\n', '\r', '\0']) {
        return Err(invalid("Invalid Calendar recurrence rule"));
    }
    // Keep the content digest stable across the Python and Rust writers.
    const ORDER: &[&str] = &[
        "RSCALE",
        "FREQ",
        "UNTIL",
        "COUNT",
        "INTERVAL",
        "BYSECOND",
        "BYMINUTE",
        "BYHOUR",
        "BYDAY",
        "BYWEEKDAY",
        "BYMONTHDAY",
        "BYYEARDAY",
        "BYWEEKNO",
        "BYMONTH",
        "BYSETPOS",
        "WKST",
        "SKIP",
    ];
    let rule = value.to_ascii_uppercase();
    let mut parts = rule.split(';').collect::<Vec<_>>();
    parts.sort_by_key(|part| {
        let key = part.split('=').next().unwrap_or_default();
        ORDER
            .iter()
            .position(|name| *name == key)
            .unwrap_or(ORDER.len())
    });
    Ok(Property::raw("RRULE", parts.join(";")))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Create {
    summary: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    location: String,
    start: Temporal,
    end: Temporal,
    uid: Option<String>,
    contact_id: Option<Uuid>,
    pub(super) process_definition_id: Option<i32>,
    reminder_minutes_before: Option<i64>,
    #[serde(default = "default_zone")]
    timezone: String,
    rrule: Option<String>,
    #[serde(default)]
    rdates: Vec<Temporal>,
    #[serde(default)]
    exdates: Vec<Temporal>,
}

fn create_content(data: &Create, feed_zone: Tz) -> Result<Component, ApiError> {
    let display = zone(&data.timezone)?;
    pair(data.start, data.end, feed_zone)?;
    if !length(&data.summary, 1, 500)
        || !length(&data.description, 0, 20_000)
        || !length(&data.location, 0, 1000)
        || data.rdates.len() > 1000
        || data.exdates.len() > 1000
        || data
            .reminder_minutes_before
            .is_some_and(|n| !(0..=525_600).contains(&n))
    {
        return Err(invalid("Invalid Calendar event fields"));
    }
    let uid = data
        .uid
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(str::trim)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{}@galaris.local", Uuid::new_v4()));
    if !length(&uid, 1, 255) || uid.contains(['\0', '\r', '\n']) {
        return Err(invalid("Invalid Calendar event UID"));
    }
    let mut event = Component::new("VEVENT");
    for (name, value) in [
        ("UID", &uid),
        ("SUMMARY", &data.summary),
        ("DESCRIPTION", &data.description),
        ("LOCATION", &data.location),
    ] {
        event.set(Property::text(name, value));
    }
    event.set(data.start.property("DTSTART", display));
    event.set(data.end.property("DTEND", display));
    if let Some(rule) = &data.rrule {
        event.set(recurrence_rule(rule)?);
    }
    for (name, values) in [("RDATE", &data.rdates), ("EXDATE", &data.exdates)] {
        let Some(first) = values.first() else {
            continue;
        };
        let mut property = first.property(name, chrono_tz::UTC);
        let mut dates = Vec::with_capacity(values.len());
        for value in values {
            if value.day().is_some() != data.start.day().is_some() {
                return Err(invalid("Calendar recurrence date has a different type"));
            }
            dates.push(value.property(name, chrono_tz::UTC).value);
        }
        property.value = dates.join(",");
        event.properties.push(property);
    }
    set_alarm(&mut event, data.reminder_minutes_before, false);
    stamp(&mut event);
    let mut root = ical::calendar();
    root.children.push(event);
    Ok(root)
}

pub(super) async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(data): Json<Create>,
) -> Result<(StatusCode, Json<Receipt>), ApiError> {
    let encryption = key(&state)?;
    let (mut tx, global) = begin_edit(&state, &actor, &headers).await?;
    // Contact merges lock the directory before touching Calendar references.
    let owner = store::event_feed(&mut tx, id, actor.user.id, global, None, true, false)
        .await?
        .agent_id;
    if data.process_definition_id.is_some() {
        process_privilege(&mut tx, &actor).await?;
    }
    validate_contact(&mut tx, owner, data.contact_id).await?;
    let feed = store::event_feed(&mut tx, id, actor.user.id, global, None, true, true).await?;
    if feed.agent_id != owner {
        return Err(conflict("Calendar ownership changed"));
    }
    let (result, created) = create_in(&mut tx, &feed, encryption, data, Some(actor.user.id)).await?;
    crate::core::events::Fact::CalendarEventCreated.commit_if(tx, created).await?;
    Ok((StatusCode::CREATED, Json(result)))
}

pub(super) async fn create_for_agent(
    db: &mut PgConnection,
    connections: &[i32],
    id: i32,
    encryption: &Encryption,
    data: Create,
) -> Result<Receipt, ApiError> {
    let owner: i32 = sqlx::query_scalar(
        "SELECT c.agent_id FROM public.calendar_feeds f
        JOIN public.connections c ON c.id=f.connection_id
        WHERE f.id=$1 AND c.id=ANY($2) AND c.active AND f.deleted_at IS NULL",
    )
    .bind(id)
    .bind(connections)
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(|| missing("Calendar not found"))?;
    validate_contact(db, Some(owner), data.contact_id).await?;
    let feed = store::delegated_feed(db, connections, id, true)
        .await?
        .ok_or_else(|| missing("Calendar not found"))?;
    if feed.agent_id != Some(owner) {
        return Err(conflict("Calendar ownership changed"));
    }
    create_in(db, &feed, encryption, data, None).await.map(|(receipt, _)| receipt)
}

pub(super) async fn create_in(
    db: &mut PgConnection,
    feed: &Feed,
    encryption: &Encryption,
    data: Create,
    actor: Option<i32>,
) -> Result<(Receipt, bool), ApiError> {
    let id = feed.id;
    writable(feed)?;
    if feed.agent_id.is_none()
        && (data.contact_id.is_some() || data.process_definition_id.is_some())
    {
        return Err(invalid(
            "Personal appointments cannot schedule agent resources",
        ));
    }
    let document = create_content(&data, feed.zone()?)?;
    restrict_provider(feed, ical::recurring(&document, 0))?;
    let uid = document.children[0].text("UID", 255);
    if let Some(event) = store::by_uid(db, id, &uid).await? {
        let same = event.content_hash == ical::content_hash(&document)
            || ical::content_hash(&store::document(db, &event, encryption).await?)
                == ical::content_hash(&document);
        if event.deleted
            || !same
            || event.contact_id != data.contact_id
            || event.process_definition_id != data.process_definition_id
            || (actor.is_none()
                && data.process_definition_id.is_some()
                && !event.process_scheduled_by_agent)
        {
            return Err(conflict("Event UID already exists with different content"));
        }
        return Ok((store::receipt(feed, &event, "created"), false));
    }
    validate_process(db, feed.agent_id, data.process_definition_id).await?;
    let result = store::save(
        db,
        feed,
        encryption,
        Save {
            document: &document,
            existing: None,
            contact: data.contact_id,
            process: data.process_definition_id,
            parent: None,
            actor,
            local: true,
            scheduled_by_agent: actor.is_none() && data.process_definition_id.is_some(),
        },
    )
    .await?;
    Ok((store::receipt(feed, &result, "created"), true))
}

fn restrict_provider(feed: &Feed, recurring: bool) -> Result<(), ApiError> {
    if recurring && matches!(feed.source_kind.as_str(), "google" | "microsoft") {
        return Err(invalid(
            "Edit recurring Google or Microsoft series in the provider calendar",
        ));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Scope {
    #[default]
    Series,
    Occurrence,
    Following,
}

fn present_option<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    decoder: D,
) -> Result<Option<Option<T>>, D::Error> {
    Ok(Some(Option::deserialize(decoder)?))
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Update {
    summary: Option<String>,
    description: Option<String>,
    location: Option<String>,
    start: Option<Temporal>,
    end: Option<Temporal>,
    reminder_minutes_before: Option<i64>,
    #[serde(default)]
    clear_reminder: bool,
    expected_revision: i32,
    #[serde(default, deserialize_with = "present_option")]
    contact_id: Option<Option<Uuid>>,
    #[serde(default, deserialize_with = "present_option")]
    process_definition_id: Option<Option<i32>>,
    #[serde(default)]
    clear_contact: bool,
    #[serde(default)]
    scope: Scope,
    recurrence_key: Option<String>,
    rrule: Option<String>,
    #[serde(default)]
    clear_recurrence: bool,
    timezone: Option<String>,
}

impl Update {
    fn validate(&self) -> Result<(), ApiError> {
        if self.summary.as_ref().is_some_and(|s| !length(s, 1, 500))
            || self
                .description
                .as_ref()
                .is_some_and(|s| !length(s, 0, 20_000))
            || self.location.as_ref().is_some_and(|s| !length(s, 0, 1000))
            || self
                .recurrence_key
                .as_ref()
                .is_some_and(|s| !length(s, 0, 100))
            || self.scope != Scope::Series
                && self.recurrence_key.as_ref().is_none_or(|s| s.is_empty())
            || self.clear_contact && self.contact_id.flatten().is_some()
            || self
                .reminder_minutes_before
                .is_some_and(|n| !(0..=525_600).contains(&n))
        {
            return Err(invalid("Invalid Calendar event update"));
        }
        Ok(())
    }
}

fn elapsed(start: Temporal, end: Temporal, zone: Tz) -> Result<TimeDelta, ApiError> {
    match (start, end) {
        (Temporal::Day(a), Temporal::Day(b)) => Ok(b - a),
        _ => Ok(end.utc(zone).map_err(invalid)? - start.utc(zone).map_err(invalid)?),
    }
}

fn update_content(document: &mut Component, data: &Update, feed_zone: Tz) -> Result<Vec<Fact>, ApiError> {
    let mut facts = Vec::new();
    let previous_len = document.children.len();
    let target = target(
        document,
        data.scope,
        data.recurrence_key.as_deref(),
        feed_zone,
    )?;
    if document.children.len() > previous_len {
        facts.push(Fact::CalendarOccurrenceExceptionCreated);
    }
    let target = &mut document.children[target];
    let recurrence = |event: &Component| {
        ["RRULE", "RDATE", "EXDATE", "EXRULE"]
            .into_iter()
            .flat_map(|key| {
                event
                    .all(key)
                    .map(move |property| (key, property.value.clone()))
            })
            .collect::<Vec<_>>()
    };
    let before = recurrence(target);
    if let Some(location) = &data.location && target.text("LOCATION", ical::MAX_BYTES) != *location {
        facts.push(Fact::CalendarEventLocationChanged);
    }
    let (initial, finish) = ical::range(target, feed_zone).map_err(invalid)?;
    let display = data
        .timezone
        .as_deref()
        .map(zone)
        .transpose()?
        .unwrap_or_else(|| {
            target
                .get("DTSTART")
                .and_then(|property| property.param("TZID"))
                .and_then(|zone| zone.parse().ok())
                .unwrap_or(chrono_tz::UTC)
        });
    for (name, value) in [
        ("SUMMARY", &data.summary),
        ("DESCRIPTION", &data.description),
        ("LOCATION", &data.location),
    ] {
        if let Some(value) = value {
            target.set(Property::text(name, value));
        }
    }
    if data.start.is_some() || data.end.is_some() {
        let start = data.start.unwrap_or(initial);
        let end = data.end.unwrap_or(finish);
        pair(start, end, feed_zone)?;
        if start != initial {
            facts.push(if data.scope == Scope::Series {
                Fact::CalendarEventRescheduled
            } else {
                Fact::CalendarOccurrenceRescheduled
            });
        }
        if elapsed(initial, finish, feed_zone)? != elapsed(start, end, feed_zone)? {
            facts.push(Fact::CalendarEventDurationChanged);
        }
        target.remove(&["DURATION"]);
        target.set(start.property("DTSTART", display));
        target.set(end.property("DTEND", display));
    }
    if data.clear_recurrence {
        target.remove(&["RRULE", "RDATE", "EXDATE", "EXRULE"]);
    } else if let Some(rule) = &data.rrule {
        target.set(recurrence_rule(rule)?);
    }
    let sequence = target
        .get("SEQUENCE")
        .and_then(|p| p.value.parse::<u32>().ok())
        .unwrap_or_default()
        .checked_add(1)
        .ok_or_else(|| invalid("Calendar sequence exhausted"))?;
    target.set(Property::raw("SEQUENCE", sequence.to_string()));
    stamp(target);
    set_alarm(target, data.reminder_minutes_before, data.clear_reminder);
    if before != recurrence(target) {
        facts.push(Fact::CalendarEventRecurrenceChanged);
    }
    Ok(facts)
}

fn target(
    document: &mut Component,
    scope: Scope,
    key: Option<&str>,
    zone: Tz,
) -> Result<usize, ApiError> {
    if scope == Scope::Series {
        return ical::master(document).map_err(invalid);
    }
    let key = key.ok_or_else(|| invalid("An occurrence identity is required for this scope"))?;
    let identity = Temporal::from_key(key).map_err(invalid)?;
    let index = document.children.iter().position(|event| {
        event.name == "VEVENT"
            && event
                .get("RECURRENCE-ID")
                .and_then(|p| Temporal::from_property(p, zone).ok())
                .is_some_and(|v| v.key() == identity.key())
    });
    let index = match index {
        Some(index) => index,
        None => {
            let mut occurrence = ical::find_occurrence(document, zone, key)
                .map_err(invalid)?
                .ok_or_else(|| missing("Calendar occurrence not found"))?;
            occurrence.remove(&["RRULE", "RDATE", "EXDATE", "EXRULE"]);
            occurrence.set(identity.property("RECURRENCE-ID", zone));
            document.children.push(occurrence);
            document.children.len() - 1
        }
    };
    if scope == Scope::Following {
        let event = &mut document.children[index];
        let rule = event
            .get("RECURRENCE-ID")
            .cloned()
            .ok_or_else(|| invalid("Missing recurrence identity"))?;
        event.set(rule.with_param("RANGE", "THISANDFUTURE"));
    }
    Ok(index)
}

pub(super) fn following_uid(uid: &str, key: &str) -> String {
    format!(
        "{}@galaris.local",
        Uuid::new_v5(&Uuid::NAMESPACE_URL, format!("{uid}:{key}").as_bytes())
    )
}

fn split_following(
    document: &Component,
    data: &Update,
    zone: Tz,
    uid: &str,
) -> Result<Option<(Component, Component)>, ApiError> {
    let main = ical::master(document).map_err(invalid)?;
    let master = &document.children[main];
    let key = data
        .recurrence_key
        .as_deref()
        .ok_or_else(|| invalid("An occurrence identity is required"))?;
    let boundary = Temporal::from_key(key).map_err(invalid)?;
    let (first, _) = ical::range(master, zone).map_err(invalid)?;
    if first.key() == boundary.key() {
        return Ok(None);
    }
    let at = boundary.utc(zone).map_err(invalid)?;
    let mut replacement = ical::find_occurrence(document, zone, key)
        .map_err(invalid)?
        .ok_or_else(|| missing("Calendar occurrence not found"))?;
    let uid = following_uid(uid, key);
    replacement.remove(&["RECURRENCE-ID", "RRULE", "RDATE", "EXDATE", "EXRULE"]);
    replacement.set(Property::text("UID", &uid));
    let mut before = master.clone();
    if let Some(rule) = master.get("RRULE") {
        let until = match boundary {
            Temporal::Day(date) => date
                .pred_opt()
                .ok_or_else(|| invalid("Invalid Calendar boundary"))?
                .format("%Y%m%d")
                .to_string(),
            Temporal::Timed(_) => at
                .checked_sub_signed(TimeDelta::seconds(1))
                .ok_or_else(|| invalid("Invalid Calendar boundary"))?
                .format("%Y%m%dT%H%M%SZ")
                .to_string(),
        };
        let mut parts = rule
            .value
            .split(';')
            .filter(|part| {
                !part.to_ascii_uppercase().starts_with("COUNT=")
                    && !part.to_ascii_uppercase().starts_with("UNTIL=")
            })
            .map(str::to_owned)
            .collect::<Vec<_>>();
        parts.push(format!("UNTIL={until}"));
        before.set(recurrence_rule(&parts.join(";"))?);
    }
    for name in ["RDATE", "EXDATE"] {
        before.remove(&[name]);
        for value in ical::recurrence_dates(master, name, zone).map_err(invalid)? {
            let component = if value.utc(zone).map_err(invalid)? < at {
                &mut before
            } else {
                &mut replacement
            };
            component
                .properties
                .push(value.property(name, chrono_tz::UTC));
        }
    }
    let mut older = document.clone();
    older.children.retain(|c| c.name != "VEVENT");
    let mut newer = older.clone();
    older.children.push(before);
    for event in document.children.iter().filter(|c| c.name == "VEVENT") {
        let Some(property) = event.get("RECURRENCE-ID") else {
            continue;
        };
        let value = Temporal::from_property(property, zone).map_err(invalid)?;
        if value.utc(zone).map_err(invalid)? < at {
            older.children.push(event.clone());
        } else {
            let mut event = event.clone();
            event.set(Property::text("UID", &uid));
            newer.children.push(event);
            replacement
                .properties
                .push(value.property("RDATE", chrono_tz::UTC));
        }
    }
    newer.children.insert(0, replacement);
    Ok(Some((older, newer)))
}

pub(super) async fn update(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, event)): Path<(i32, Uuid)>,
    Json(data): Json<Update>,
) -> Result<Json<Receipt>, ApiError> {
    data.validate()?;
    let encryption = key(&state)?;
    let (mut tx, global) = begin_edit(&state, &actor, &headers).await?;
    let owner = store::event_feed(&mut tx, id, actor.user.id, global, Some(event), true, false)
        .await?
        .agent_id;
    if data.process_definition_id.is_some() {
        process_privilege(&mut tx, &actor).await?;
    }
    validate_contact(&mut tx, owner, data.contact_id.flatten()).await?;
    let feed =
        store::event_feed(&mut tx, id, actor.user.id, global, Some(event), true, true).await?;
    if feed.agent_id != owner {
        return Err(conflict("Calendar ownership changed"));
    }
    let (result, facts) = update_in(&mut tx, &feed, event, data, encryption, Some(actor.user.id)).await?;
    crate::core::events::commit(tx, facts).await?;
    Ok(Json(result))
}

pub(super) async fn update_in(
    tx: &mut PgConnection,
    feed: &Feed,
    event: Uuid,
    mut data: Update,
    encryption: &Encryption,
    actor: Option<i32>,
) -> Result<(Receipt, Vec<Fact>), ApiError> {
    let id = feed.id;
    data.validate()?;
    if actor.is_none() {
        validate_contact(tx, feed.agent_id, data.contact_id.flatten()).await?;
    }
    writable(feed)?;
    let event = store::by_id(&mut *tx, id, event, true).await?;
    revision(&event, data.expected_revision)?;
    restrict_provider(feed, event.recurring || data.rrule.is_some())?;
    let contact = if data.clear_contact {
        None
    } else {
        data.contact_id.unwrap_or(event.contact_id)
    };
    if data.scope != Scope::Series && contact != event.contact_id {
        return Err(invalid(
            "The linked contact belongs to the whole event; edit the series to change it",
        ));
    }
    if data.scope != Scope::Series && data.process_definition_id.is_some() {
        return Err(invalid(
            "The selected process belongs to the whole event; edit the series to change it",
        ));
    }
    let process = data
        .process_definition_id
        .unwrap_or(event.process_definition_id);
    if data.process_definition_id.is_some() {
        validate_process(&mut *tx, feed.agent_id, process).await?;
    }
    let mut document = store::document(&mut *tx, &event, encryption).await?;
    let zone = feed.zone()?;
    let mut parent = None;
    if data.scope == Scope::Following && (data.rrule.is_some() || data.clear_recurrence) {
        if let Some((before, after)) = split_following(&document, &data, zone, &event.uid)? {
            store::save(
                &mut *tx,
                feed,
                encryption,
                Save {
                    document: &before,
                    existing: Some(&event),
                    contact: event.contact_id,
                    process: event.process_definition_id,
                    parent: None,
                    actor,
                    local: true,
                    scheduled_by_agent: event.process_scheduled_by_agent,
                },
            )
            .await?;
            document = after;
            parent = Some(event.id);
        }
        data.scope = Scope::Series;
        data.recurrence_key = None;
    }
    let mut facts = update_content(&mut document, &data, zone)?;
    facts.push(Fact::CalendarEventUpdated);
    if parent.is_some() {
        facts.push(Fact::CalendarEventCreated);
        if !facts.contains(&Fact::CalendarEventRecurrenceChanged) {
            facts.push(Fact::CalendarEventRecurrenceChanged);
        }
    }
    let result = store::save(
        &mut *tx,
        feed,
        encryption,
        Save {
            document: &document,
            existing: parent.is_none().then_some(&event),
            contact,
            process,
            parent,
            actor,
            local: true,
            scheduled_by_agent: if data.process_definition_id.is_some() {
                actor.is_none() && process.is_some()
            } else {
                event.process_scheduled_by_agent
            },
        },
    )
    .await?;
    Ok((store::receipt(feed, &result, "updated"), facts))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Delete {
    expected_revision: i32,
    #[serde(default)]
    scope: Scope,
    recurrence_key: Option<String>,
}

pub(super) async fn delete(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, event)): Path<(i32, Uuid)>,
    Json(data): Json<Delete>,
) -> Result<Json<Receipt>, ApiError> {
    let encryption = key(&state)?;
    let (mut tx, global) = begin_edit(&state, &actor, &headers).await?;
    let feed =
        store::event_feed(&mut tx, id, actor.user.id, global, Some(event), true, true).await?;
    let series = data.scope == Scope::Series;
    let result = delete_in(&mut tx, &feed, event, data, encryption, Some(actor.user.id)).await?;
    let fact = if series { Fact::CalendarEventDeleted } else { Fact::CalendarOccurrenceExcluded };
    fact.commit(tx).await?;
    Ok(Json(result))
}

pub(super) async fn delete_in(
    tx: &mut PgConnection,
    feed: &Feed,
    event: Uuid,
    data: Delete,
    encryption: &Encryption,
    actor: Option<i32>,
) -> Result<Receipt, ApiError> {
    let id = feed.id;
    writable(feed)?;
    let event = store::by_id(&mut *tx, id, event, true).await?;
    revision(&event, data.expected_revision)?;
    let result = if data.scope == Scope::Series {
        store::delete(&mut *tx, feed, &event, encryption, actor, true).await?
    } else {
        restrict_provider(feed, event.recurring)?;
        let mut document = store::document(&mut *tx, &event, encryption).await?;
        let delta = Update {
            expected_revision: data.expected_revision,
            scope: data.scope,
            recurrence_key: data.recurrence_key,
            ..Update::default()
        };
        delta.validate()?;
        update_content(&mut document, &delta, feed.zone()?)?;
        let index = target(
            &mut document,
            delta.scope,
            delta.recurrence_key.as_deref(),
            feed.zone()?,
        )?;
        document.children[index].set(Property::raw("STATUS", "CANCELLED"));
        store::save(
            &mut *tx,
            feed,
            encryption,
            Save {
                document: &document,
                existing: Some(&event),
                contact: event.contact_id,
                process: event.process_definition_id,
                parent: None,
                actor,
                local: true,
                scheduled_by_agent: event.process_scheduled_by_agent,
            },
        )
        .await?
    };
    Ok(store::receipt(feed, &result, "deleted"))
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Choice {
    Local,
    Remote,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Resolution {
    expected_revision: i32,
    choice: Choice,
}

pub(super) async fn resolve(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, event)): Path<(i32, Uuid)>,
    Json(data): Json<Resolution>,
) -> Result<Json<Receipt>, ApiError> {
    let encryption = key(&state)?;
    let (mut tx, global) = begin_edit(&state, &actor, &headers).await?;
    let feed = store::feed(&mut tx, id, actor.user.id, global, true).await?;
    if !feed.connection_active {
        return Err(forbidden("Calendar connection is inactive"));
    }
    let event = store::by_id(&mut tx, id, event, true).await?;
    if data.expected_revision != event.revision || !event.conflict {
        return Err(conflict("Conflict version changed"));
    }
    let result = match data.choice {
        Choice::Local if event.deleted => {
            writable(&feed)?;
            store::delete(
                &mut tx,
                &feed,
                &event,
                encryption,
                Some(actor.user.id),
                true,
            )
            .await?
        }
        Choice::Local => {
            writable(&feed)?;
            let document = store::document(&mut tx, &event, encryption).await?;
            store::save(
                &mut tx,
                &feed,
                encryption,
                Save {
                    document: &document,
                    existing: Some(&event),
                    contact: event.contact_id,
                    process: event.process_definition_id,
                    parent: None,
                    actor: Some(actor.user.id),
                    local: true,
                    scheduled_by_agent: event.process_scheduled_by_agent,
                },
            )
            .await?
        }
        Choice::Remote => {
            let remote = event
                .remote_content_encrypted
                .clone()
                .map(|value| decrypt(value, Some(encryption)))
                .transpose()?
                .filter(|s| !s.is_empty());
            if let Some(remote) = remote {
                let document = ical::parse(&remote).map_err(invalid)?;
                store::save(
                    &mut tx,
                    &feed,
                    encryption,
                    Save {
                        document: &document,
                        existing: Some(&event),
                        // The remote calendar owns the iCalendar fields only.
                        // Keep local references and the authority of the scheduler.
                        contact: event.contact_id,
                        process: event.process_definition_id,
                        parent: None,
                        actor: Some(actor.user.id),
                        local: false,
                        scheduled_by_agent: event.process_scheduled_by_agent,
                    },
                )
                .await?
            } else if !event.deleted {
                store::delete(
                    &mut tx,
                    &feed,
                    &event,
                    encryption,
                    Some(actor.user.id),
                    false,
                )
                .await?
            } else {
                sqlx::query("UPDATE public.calendar_events SET conflict=false WHERE id=$1")
                    .bind(event.id)
                    .execute(&mut *tx)
                    .await?;
                store::by_id(&mut tx, id, event.id, false).await?
            }
        }
    };
    crate::core::events::Fact::CalendarSyncConflictResolved.commit(tx).await?;
    Ok(Json(store::receipt(&feed, &result, "updated")))
}

pub(super) async fn process_options(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Vec<scheduled_definition::OptionView>>, ApiError> {
    let (mut tx, global) = begin_edit(&state, &actor, &headers).await?;
    let feed = store::feed(&mut tx, id, actor.user.id, global, false).await?;
    process_privilege(&mut tx, &actor).await?;
    writable(&feed)?;
    let result = scheduled_definition::options(
        &mut tx,
        feed.agent_id.ok_or_else(|| forbidden("Agent required"))?,
        None,
    )
    .await?;
    tx.commit().await?;
    Ok(Json(result))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ActionWrite {
    recurrence_key: Option<String>,
    #[serde(default)]
    anchor: Anchor,
    #[serde(default)]
    offset_minutes: i32,
    instructions: String,
    #[serde(default = "enabled")]
    active: bool,
    #[serde(default = "lateness")]
    max_lateness_minutes: i32,
    expected_revision: Option<i32>,
    request_key: Option<Uuid>,
}

fn enabled() -> bool {
    true
}
fn lateness() -> i32 {
    60
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Anchor {
    #[default]
    Start,
    End,
}
impl Anchor {
    fn code(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::End => "end",
        }
    }
}

#[derive(Serialize, sqlx::FromRow)]
pub(super) struct Action {
    pub(super) id: Uuid,
    event_id: Uuid,
    recurrence_key: Option<String>,
    anchor: String,
    offset_minutes: i32,
    instructions: String,
    active: bool,
    revision: i32,
    max_lateness_minutes: i32,
}

pub(super) async fn add_action(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, event)): Path<(i32, Uuid)>,
    Json(data): Json<ActionWrite>,
) -> Result<(StatusCode, Json<Action>), ApiError> {
    Ok((
        StatusCode::CREATED,
        Json(write_action(state, actor, headers, id, event, None, data).await?),
    ))
}

pub(super) async fn update_action(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, event, action)): Path<(i32, Uuid, Uuid)>,
    Json(data): Json<ActionWrite>,
) -> Result<Json<Action>, ApiError> {
    Ok(Json(
        write_action(state, actor, headers, id, event, Some(action), data).await?,
    ))
}

async fn write_action(
    state: AppState,
    actor: Actor,
    headers: HeaderMap,
    id: i32,
    event: Uuid,
    action: Option<Uuid>,
    data: ActionWrite,
) -> Result<Action, ApiError> {
    let key = key(&state)?;
    let (mut tx, global) = begin_edit(&state, &actor, &headers).await?;
    let feed = store::feed(&mut tx, id, actor.user.id, global, true).await?;
    let (saved, changed) = write_action_in(
        &mut tx,
        &feed,
        event,
        action,
        data,
        key,
        Some(actor.user.id),
    )
    .await?;
    let fact = if action.is_none() { Fact::CalendarActionCreated } else { Fact::CalendarActionUpdated };
    fact.commit_if(tx, changed).await?;
    Ok(saved)
}

pub(super) async fn write_action_in(
    tx: &mut PgConnection,
    feed: &Feed,
    event: Uuid,
    action: Option<Uuid>,
    data: ActionWrite,
    key: &Encryption,
    actor: Option<i32>,
) -> Result<(Action, bool), ApiError> {
    let id = feed.id;
    if !length(&data.instructions, 1, 20_000)
        || !(-525600..=525600).contains(&data.offset_minutes)
        || !(0..=10080).contains(&data.max_lateness_minutes)
        || data.expected_revision.is_some_and(|r| r < 1)
        || data
            .recurrence_key
            .as_ref()
            .is_some_and(|s| !length(s, 0, 100))
    {
        return Err(invalid("Invalid Calendar action"));
    }
    if !feed.active || !feed.connection_active {
        return Err(forbidden("Calendar is unavailable"));
    }
    let event = store::by_id(&mut *tx, id, event, true).await?;
    if event.deleted {
        return Err(missing("Calendar event not found"));
    }
    let document = store::document(&mut *tx, &event, key).await?;
    if let Some(recurrence) = &data.recurrence_key {
        if ical::find_occurrence(&document, feed.zone()?, recurrence)
            .map_err(invalid)?
            .is_none()
        {
            return Err(missing("Calendar occurrence not found"));
        }
    }
    const FIELDS: &str = "id,event_id,recurrence_key,anchor,offset_minutes,
        instructions_encrypted AS instructions,active,revision,max_lateness_minutes";
    let id = action
        .or_else(|| {
            data.request_key
                .map(|key| Uuid::new_v5(&event.id, key.to_string().as_bytes()))
        })
        .unwrap_or_else(Uuid::new_v4);
    let previous: Option<Action> = sqlx::query_as(&format!(
        "SELECT {FIELDS} FROM public.calendar_actions
        WHERE id=$1 AND event_id=$2 AND deleted_at IS NULL FOR UPDATE"
    ))
    .bind(id)
    .bind(event.id)
    .fetch_optional(&mut *tx)
    .await?;
    let encrypted = key.encrypt(&data.instructions);
    let mut saved:Action=match (action,previous) {
        (Some(_),None)=>return Err(missing("Calendar action not found")),
        (Some(_),Some(previous))=>{
            if data.expected_revision!=Some(previous.revision) { return Err(conflict("Calendar action changed")); }
            sqlx::query_as(&format!("UPDATE public.calendar_actions SET recurrence_key=$2,anchor=$3,offset_minutes=$4,
                instructions_encrypted=$5,active=$6,max_lateness_minutes=$7,revision=revision+1,updated_by=$8,
                updated_at=clock_timestamp() WHERE id=$1 RETURNING {FIELDS}"))
                .bind(id).bind(&data.recurrence_key).bind(data.anchor.code()).bind(data.offset_minutes)
                .bind(encrypted).bind(data.active).bind(data.max_lateness_minutes).bind(actor).fetch_one(&mut *tx).await?
        }
        (None,Some(mut previous))=>{
            previous.instructions=decrypt(previous.instructions,Some(key))?;
            if previous.recurrence_key!=data.recurrence_key || previous.anchor!=data.anchor.code()
                || previous.offset_minutes!=data.offset_minutes || previous.instructions!=data.instructions
                || previous.active!=data.active || previous.max_lateness_minutes!=data.max_lateness_minutes {
                return Err(conflict("Calendar action request already exists with different content"));
            }
            return Ok((previous, false));
        }
        (None,None)=>{
            sqlx::query_as(&format!("INSERT INTO public.calendar_actions(id,event_id,recurrence_key,anchor,offset_minutes,
                instructions_encrypted,active,max_lateness_minutes,created_by) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)
                RETURNING {FIELDS}")).bind(id).bind(event.id).bind(&data.recurrence_key).bind(data.anchor.code())
                .bind(data.offset_minutes).bind(encrypted).bind(data.active).bind(data.max_lateness_minutes)
                .bind(actor).fetch_one(&mut *tx).await?
        }
    };
    store::project_revision(&mut *tx, feed, &event, &document, key).await?;
    saved.instructions = data.instructions;
    Ok((saved, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_launch_occurrence_changes_use_effective_local_dates() {
        let mut document = ical::parse(concat!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:sample\r\n",
            "DTSTART;VALUE=DATE:20260328\r\nDTEND;VALUE=DATE:20260329\r\n",
            "RRULE:FREQ=DAILY;COUNT=4\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        )).unwrap();
        let data = Update {
            scope: Scope::Occurrence,
            recurrence_key: Some("D:2026-03-28".to_owned()),
            start: Some(Temporal::from_key("D:2026-03-29").unwrap()),
            end: Some(Temporal::from_key("D:2026-03-30").unwrap()),
            location: Some("Room A".to_owned()),
            ..Update::default()
        };
        let zone = chrono_tz::Europe::Paris;
        let facts = update_content(&mut document, &data, zone).unwrap();
        assert!(facts.contains(&Fact::CalendarOccurrenceExceptionCreated));
        assert!(facts.contains(&Fact::CalendarOccurrenceRescheduled));
        assert!(facts.contains(&Fact::CalendarEventLocationChanged));
        assert!(!facts.contains(&Fact::CalendarEventDurationChanged));
        assert!(update_content(&mut document, &data, zone).unwrap().is_empty());
    }

    #[test]
    fn outbox_hash_matches_python_for_folded_recurring_reminders() {
        // Generated with icalendar 7.3.0 and Calendar's _digest_parts. A
        // different hash makes an acknowledged upload look like a conflict.
        let data: Create = serde_json::from_value(serde_json::json!({
            "uid":"test-meeting","summary":"Synthetic meeting","timezone":"UTC",
            "description":format!("{}{}", "A".repeat(61), ",é".repeat(5)),
            "start":"2030-01-07","end":"2030-01-08","reminder_minutes_before":90,
            "rrule":"INTERVAL=2;COUNT=4;FREQ=WEEKLY","rdates":["2030-01-07","2030-01-08"]
        }))
        .unwrap();
        let resource = create_content(&data, chrono_tz::UTC).unwrap();
        assert_eq!(
            ical::content_hash(&resource),
            "02b2e3eb0147454373bdbd556c5ea68c6afda7c6a147b985ce7fa3c78493c8c9"
        );
    }
}
