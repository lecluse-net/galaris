//! Resolve provider-defined VTIMEZONE rules without rewriting the source
//! document. A floating time still uses the feed's configured timezone.

use super::{Component, Property, Result, Temporal, local};
use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveDateTime, TimeDelta, TimeZone, Utc};
use chrono_tz::Tz;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

#[derive(Clone, Debug)]
pub(super) enum Zone {
    Named(Tz),
    Defined(Arc<Definition>),
}

#[derive(Debug)]
pub(super) struct Definition {
    id: String,
    changes: Vec<Change>,
    timeline: Mutex<Option<(i32, Timeline)>>,
}

#[derive(Debug)]
struct Change {
    from: FixedOffset,
    to: FixedOffset,
    starts: Vec<NaiveDateTime>,
    rules: Vec<rrule::RRuleSet>,
}

#[derive(Debug, Default)]
struct Timeline {
    utc: BTreeMap<NaiveDateTime, (FixedOffset, FixedOffset)>,
    wall: BTreeMap<NaiveDateTime, (FixedOffset, FixedOffset)>,
}

fn offset(value: &str) -> Option<FixedOffset> {
    let sign = match value.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    if !matches!(value.len(), 5 | 7) || !value[1..].bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let h = value[1..3].parse::<i32>().ok()?;
    let m = value[3..5].parse::<i32>().ok()?;
    let s = if value.len() == 7 {
        value[5..].parse().ok()?
    } else {
        0
    };
    if m >= 60 || s >= 60 {
        return None;
    }
    FixedOffset::east_opt(sign * (3600 * h + 60 * m + s))
}

const INVALID: &str = "Invalid VTIMEZONE definition";

fn wall_time(value: &str) -> Result<NaiveDateTime> {
    NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%S").map_err(|_| INVALID)
}

pub(super) fn rule_time(
    value: &str,
    local_clock: impl Fn(NaiveDateTime) -> Result<NaiveDateTime>,
) -> Result<String> {
    // UNTIL is UTC. The recurrence iterator works on local clock fields.
    let mut parts = Vec::new();
    for part in value.split(';') {
        if let Some(raw) = part
            .strip_prefix("UNTIL=")
            .and_then(|v| v.strip_suffix('Z'))
        {
            let at = local_clock(wall_time(raw)?)?;
            parts.push(format!("UNTIL={}Z", at.format("%Y%m%dT%H%M%S")));
        } else {
            parts.push(part.to_owned());
        }
    }
    Ok(parts.join(";"))
}

impl Change {
    fn parse(item: &Component) -> Result<Self> {
        let from = offset(&item.text("TZOFFSETFROM")).ok_or(INVALID)?;
        let to = offset(&item.text("TZOFFSETTO")).ok_or(INVALID)?;
        let start = item.text("DTSTART");
        let mut starts = vec![wall_time(&start)?];
        for line in item.all("RDATE") {
            for at in line.value.split(',') {
                starts.push(wall_time(at)?);
            }
        }
        let mut rules = Vec::new();
        for line in item.all("RRULE") {
            let value = rule_time(&line.value.to_ascii_uppercase(), |at| {
                at.checked_add_offset(from).ok_or(INVALID)
            })?;
            let rule = format!("DTSTART:{start}Z\nRRULE:{value}");
            rules.push(rule.parse().map_err(|_| INVALID)?);
        }
        Ok(Self {
            from,
            to,
            starts,
            rules,
        })
    }

    fn extend(&self, timeline: &mut Timeline, through: DateTime<Utc>) -> Result<()> {
        let gap = (self.to.local_minus_utc() - self.from.local_minus_utc()).max(0);
        let mut add = |wall: NaiveDateTime| -> Result<()> {
            let instant = wall.checked_sub_offset(self.from).ok_or(INVALID)?;
            let offsets = (self.from, self.to);
            timeline.utc.insert(instant, offsets);
            // RFC 5545 §3.3.5 uses the earlier offset in overlaps and the
            // pre-transition offset within a gap.
            let effective = wall
                .checked_add_signed(TimeDelta::seconds(i64::from(gap)))
                .ok_or(INVALID)?;
            timeline.wall.insert(effective, offsets);
            Ok(())
        };
        for start in &self.starts {
            add(*start)?;
        }
        for rule in &self.rules {
            super::rule_dates(
                rule,
                self.starts[0].and_utc(),
                through,
                chrono_tz::UTC,
                |date| {
                    add(date.naive_utc())?;
                    Ok(true)
                },
            )?;
        }
        Ok(())
    }
}

impl Definition {
    fn offset(&self, at: NaiveDateTime, local: bool) -> Result<FixedOffset> {
        let mut cached = self.timeline.lock().map_err(|_| INVALID)?;
        if cached.as_ref().is_none_or(|(year, _)| *year < at.year()) {
            let until = NaiveDate::from_ymd_opt(at.year(), 12, 31)
                .and_then(|v| v.and_hms_opt(23, 59, 59))
                .and_then(|v| v.checked_add_signed(TimeDelta::days(1)))
                .ok_or(INVALID)?;
            let mut timeline = Timeline::default();
            for change in &self.changes {
                change.extend(&mut timeline, until.and_utc())?;
            }
            *cached = Some((at.year(), timeline));
        }
        let (_, timeline) = cached.as_ref().ok_or(INVALID)?;
        let ordered = if local { &timeline.wall } else { &timeline.utc };
        ordered
            .range(..=at)
            .next_back()
            .map(|(_, (_, to))| *to)
            .or_else(|| ordered.first_key_value().map(|(_, (from, _))| *from))
            .ok_or(INVALID)
    }
}

impl Zone {
    pub(super) fn named(name: &str) -> Option<Tz> {
        name.parse()
            .ok()
            .or_else(|| super::super::provider_codec::zone(name).ok())
    }

    pub(super) fn of(prop: &Property, default_zone: Tz) -> Result<Self> {
        if prop.value.ends_with('Z') {
            return Ok(Self::Named(chrono_tz::UTC));
        }
        let Some(id) = prop.param("TZID") else {
            return Ok(Self::Named(default_zone));
        };
        prop.zone
            .clone()
            .or_else(|| Self::named(id).map(Self::Named))
            .ok_or("Unknown iCalendar timezone without a valid VTIMEZONE definition")
    }

    pub(super) fn name(&self) -> &str {
        match self {
            Self::Named(zone) => zone.name(),
            Self::Defined(zone) => &zone.id,
        }
    }

    pub(super) fn engine(&self) -> Tz {
        match self {
            Self::Named(zone) => *zone,
            // Run calendar arithmetic on local clock fields before
            // resolving the individual instants in the source timezone.
            Self::Defined(_) => chrono_tz::UTC,
        }
    }

    pub(super) fn resolve(&self, wall: NaiveDateTime) -> Result<DateTime<FixedOffset>> {
        match self {
            Self::Named(zone) => Ok(local(*zone, wall)?.fixed_offset()),
            Self::Defined(zone) => zone
                .offset(wall, true)?
                .from_local_datetime(&wall)
                .single()
                .ok_or(INVALID),
        }
    }

    pub(super) fn wall(&self, at: DateTime<FixedOffset>) -> Result<NaiveDateTime> {
        match self {
            Self::Named(zone) => Ok(at.with_timezone(zone).naive_local()),
            Self::Defined(zone) => at
                .naive_utc()
                .checked_add_offset(zone.offset(at.naive_utc(), false)?)
                .ok_or(INVALID),
        }
    }

    pub(super) fn property(&self, name: &str, value: Temporal) -> Result<Property> {
        if let (Self::Defined(zone), Temporal::Timed(at)) = (self, value) {
            let time = self.wall(at)?.format("%Y%m%dT%H%M%S").to_string();
            let id = if zone.id.contains([';', ':', ',']) {
                format!(r#""{}""#, zone.id)
            } else {
                zone.id.clone()
            };
            let mut field = Property::raw(name, time).with_param("TZID", &id);
            field.zone = Some(self.clone());
            Ok(field)
        } else {
            Ok(value.property(name, self.engine()))
        }
    }
}

pub(super) fn attach(root: &mut Component) {
    let mut zones = BTreeMap::new();
    for definition in root.children.iter().filter(|v| v.name == "VTIMEZONE") {
        let id = definition.text("TZID");
        if id.is_empty() || id.parse::<Tz>().is_ok() {
            continue;
        }
        let changes = definition
            .children
            .iter()
            .filter(|item| matches!(item.name.as_str(), "STANDARD" | "DAYLIGHT"))
            .map(Change::parse)
            .collect::<Result<Vec<_>>>();
        if let Ok(changes) = changes
            && !changes.is_empty()
        {
            zones.insert(
                id.clone(),
                Zone::Defined(Arc::new(Definition {
                    id,
                    changes,
                    timeline: Mutex::new(None),
                })),
            );
        } else if let Some(zone) = Zone::named(&definition.text("X-LIC-LOCATION")) {
            zones.insert(id, Zone::Named(zone));
        }
    }
    if !zones.is_empty() {
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            for prop in &mut node.properties {
                prop.zone = prop.param("TZID").and_then(|id| zones.get(id)).cloned();
            }
            stack.extend(node.children.iter_mut());
        }
    }
}
