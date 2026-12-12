//! The Calendar domain's iCalendar representation. Keep unknown properties and
//! components when editing an existing resource.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{
    DateTime, LocalResult, NaiveDate, NaiveDateTime, SecondsFormat, TimeDelta, TimeZone, Utc,
};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(super) const MAX_BYTES: usize = 5 * 1024 * 1024;
const MAX_COMPONENTS: usize = 4096;
const MAX_INSTANCES: usize = 1000;

pub(super) type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Debug)]
pub(super) struct Property {
    name: String,
    params: BTreeMap<String, String>,
    pub(super) value: String,
}

fn fields(line: &str, delimiter: char) -> impl Iterator<Item = &str> {
    let mut quoted = false;
    line.split(move |ch| {
        if ch == '"' {
            quoted = !quoted;
        }
        !quoted && ch == delimiter
    })
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
}

impl Property {
    pub(super) fn raw(name: &str, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            params: BTreeMap::new(),
            value: value.into(),
        }
    }

    fn parse(line: &str) -> Result<Self> {
        let head = fields(line, ':')
            .next()
            .ok_or("Invalid iCalendar property")?;
        let value = line
            .get(head.len() + 1..)
            .ok_or("Missing iCalendar value")?;
        let mut parts = fields(head, ';');
        let name = parts
            .next()
            .filter(|name| valid_name(name))
            .ok_or("Invalid iCalendar name")?;
        let mut property = Self::raw(&name.to_ascii_uppercase(), value);
        for param in parts {
            let (key, value) = param.split_once('=').ok_or("Invalid iCalendar parameter")?;
            if !valid_name(key) {
                return Err("Invalid iCalendar parameter name");
            }
            property
                .params
                .insert(key.to_ascii_uppercase(), value.to_owned());
        }
        Ok(property)
    }

    pub(super) fn param(&self, name: &str) -> Option<&str> {
        self.params.get(name).map(|value| value.trim_matches('"'))
    }

    pub(super) fn with_param(mut self, name: &str, value: &str) -> Self {
        self.params.insert(name.to_owned(), value.to_owned());
        self
    }

    pub(super) fn text(name: &str, value: &str) -> Self {
        Self::raw(
            name,
            value
                .replace('\\', "\\\\")
                .replace("\r\n", "\\n")
                .replace(['\r', '\n'], "\\n")
                .replace(',', "\\,")
                .replace(';', "\\;")
                .replace('\0', ""),
        )
    }

    fn as_text(&self, limit: usize) -> String {
        let mut result = String::new();
        let mut input = self.value.chars();
        for _ in 0..limit {
            let Some(ch) = input.next() else { break };
            if ch == '\0' {
                continue;
            }
            if ch != '\\' {
                result.push(ch);
            } else {
                match input.next() {
                    Some('n' | 'N') => result.push('\n'),
                    Some(ch @ ('\\' | ',' | ';')) => result.push(ch),
                    Some(ch) => {
                        result.push('\\');
                        result.push(ch);
                    }
                    None => result.push('\\'),
                }
            }
        }
        result
    }

    fn wire(&self) -> String {
        use std::fmt::Write;
        let mut result = self.name.clone();
        for (key, value) in &self.params {
            let _ = write!(result, ";{key}={value}");
        }
        result.push(':');
        result.push_str(&self.value);
        result
    }
}

#[derive(Clone, Debug)]
pub(super) struct Component {
    pub(super) name: String,
    pub(super) properties: Vec<Property>,
    pub(super) children: Vec<Component>,
}

impl Component {
    pub(super) fn new(name: &str) -> Self {
        Self {
            name: name.into(),
            properties: Vec::new(),
            children: Vec::new(),
        }
    }

    pub(super) fn get(&self, name: &str) -> Option<&Property> {
        self.properties.iter().find(|prop| prop.name == name)
    }

    pub(super) fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Property> {
        self.properties.iter().filter(move |prop| prop.name == name)
    }

    pub(super) fn text(&self, name: &str, limit: usize) -> String {
        self.get(name)
            .map_or_else(String::new, |prop| prop.as_text(limit))
    }

    pub(super) fn remove(&mut self, names: &[&str]) {
        self.properties
            .retain(|prop| !names.contains(&prop.name.as_str()));
    }

    pub(super) fn set(&mut self, prop: Property) {
        self.remove(&[&prop.name]);
        self.properties.push(prop);
    }

    pub(super) fn encode(&self) -> String {
        fn line(output: &mut String, input: &str) {
            // Python's icalendar includes folding in the digest checked by
            // the outbox. Reserve a byte for continuation whitespace, and
            // keep an escape prefix with the character that follows it.
            let mut used = 0;
            for ch in input.chars() {
                if used + ch.len_utf8() >= 75 {
                    let escape = if output.ends_with(['\\', '^']) {
                        output.pop()
                    } else {
                        None
                    };
                    output.push_str("\r\n ");
                    output.extend(escape);
                    used = usize::from(escape.is_some());
                }
                output.push(ch);
                used += ch.len_utf8();
            }
            output.push_str("\r\n");
        }
        fn component(output: &mut String, value: &Component) {
            line(output, &format!("BEGIN:{}", value.name));
            let mut properties = value.properties.iter().collect::<Vec<_>>();
            properties
                .sort_by_key(|prop| (property_order(&value.name, &prop.name), prop.name.as_str()));
            for prop in properties {
                line(output, &prop.wire());
            }
            for child in &value.children {
                component(output, child);
            }
            line(output, &format!("END:{}", value.name));
        }
        let mut output = String::new();
        component(&mut output, self);
        output
    }
}

fn property_order(component: &str, property: &str) -> usize {
    let names = match component {
        "VCALENDAR" => &["VERSION", "PRODID", "CALSCALE", "METHOD"][..],
        "VEVENT" => &[
            "SUMMARY",
            "DTSTART",
            "DTEND",
            "DURATION",
            "DTSTAMP",
            "UID",
            "RECURRENCE-ID",
            "SEQUENCE",
            "RRULE",
            "RDATE",
            "EXDATE",
        ][..],
        _ => &[],
    };
    names
        .iter()
        .position(|name| *name == property)
        .unwrap_or(names.len())
}

pub(super) fn parse(text: &str) -> Result<Component> {
    parse_with_limits(text, MAX_BYTES, MAX_COMPONENTS)
}

fn parse_with_limits(text: &str, max_bytes: usize, max_components: usize) -> Result<Component> {
    if text.len() > max_bytes || text.contains('\0') {
        return Err("Invalid or oversized iCalendar resource");
    }
    let mut logical: Vec<String> = Vec::new();
    for physical in text.lines() {
        if let Some(tail) = physical.strip_prefix([' ', '\t']) {
            logical
                .last_mut()
                .ok_or("Invalid first iCalendar line")?
                .push_str(tail);
        } else if !physical.is_empty() {
            logical.push(physical.to_owned());
        }
    }
    let mut stack: Vec<Component> = Vec::new();
    let mut root = None;
    let mut count = 0;
    for line in logical {
        let property = Property::parse(&line)?;
        match property.name.as_str() {
            "BEGIN" => {
                count += 1;
                if root.is_some()
                    || !valid_name(&property.value)
                    || stack.len() >= 12
                    || count > max_components
                {
                    return Err("Invalid iCalendar component");
                }
                stack.push(Component::new(&property.value.to_ascii_uppercase()));
            }
            "END" => {
                let part = stack.pop().ok_or("Unbalanced iCalendar document")?;
                if !part.name.eq_ignore_ascii_case(&property.value) {
                    return Err("Unbalanced iCalendar component");
                }
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(part);
                } else {
                    root = Some(part);
                }
            }
            _ => stack
                .last_mut()
                .ok_or("iCalendar property is outside a component")?
                .properties
                .push(property),
        }
    }
    root.filter(|root| root.name == "VCALENDAR" && stack.is_empty())
        .ok_or("Expected VCALENDAR")
}

pub(super) fn resources(text: &str, zone: Tz) -> Result<BTreeMap<String, Component>> {
    let root = parse_with_limits(text, 64 * 1024 * 1024, 325_000)?;
    let mut groups = BTreeMap::<String, Vec<Component>>::new();
    let mut timezones = Vec::new();
    for child in root.children {
        if child.name == "VEVENT" {
            let uid = child.text("UID", 255);
            if uid.is_empty() {
                return Err("Calendar event requires a UID");
            }
            groups.entry(uid).or_default().push(child);
            if groups.len() > 100_000 {
                return Err("Calendar exceeds 100000 resources");
            }
        } else if child.name == "VTIMEZONE" {
            timezones.push(child);
        }
    }
    let mut result = BTreeMap::new();
    for (uid, events) in groups {
        let referenced: BTreeSet<_> = events
            .iter()
            .flat_map(|event| {
                event
                    .properties
                    .iter()
                    .filter_map(|property| property.param("TZID"))
            })
            .collect();
        let mut document = calendar();
        document.children.extend(
            timezones
                .iter()
                .filter(|zone| {
                    zone.get("TZID")
                        .is_some_and(|id| referenced.contains(id.value.as_str()))
                })
                .cloned(),
        );
        document.children.extend(events);
        let idx = master(&document)?;
        occurrence(&document.children[idx], zone)?;
        let mut keys = BTreeSet::new();
        for event in document
            .children
            .iter()
            .filter(|part| part.name == "VEVENT" && part.get("RECURRENCE-ID").is_some())
        {
            let item = occurrence(event, zone)?;
            if !keys.insert(item.recurrence_key) {
                return Err("Duplicate recurrence exceptions");
            }
        }
        if document.encode().len() > MAX_BYTES {
            return Err("An individual calendar event resource exceeds 5 MiB");
        }
        result.insert(uid, document);
    }
    Ok(result)
}

pub(super) fn calendar() -> Component {
    let mut root = Component::new("VCALENDAR");
    root.set(Property::raw("VERSION", "2.0"));
    root.set(Property::raw("PRODID", "-//Galaris Agenda//EN"));
    root
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(untagged)]
pub(super) enum Temporal {
    Timed(DateTime<chrono::FixedOffset>),
    Day(NaiveDate),
}

impl Temporal {
    pub(super) fn from_property(prop: &Property, default_zone: Tz) -> Result<Self> {
        if prop.param("VALUE") == Some("DATE")
            || (prop.value.len() == 8 && !prop.value.contains('T'))
        {
            return NaiveDate::parse_from_str(&prop.value, "%Y%m%d")
                .map(Self::Day)
                .map_err(|_| "Invalid iCalendar date");
        }
        let utc = prop.value.ends_with('Z');
        let value = prop.value.trim_end_matches('Z');
        let naive = NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%S")
            .map_err(|_| "Invalid iCalendar datetime")?;
        let zone = if utc {
            chrono_tz::UTC
        } else {
            match prop.param("TZID") {
                Some(zone) => zone.parse().map_err(|_| "Unknown iCalendar timezone")?,
                None => default_zone,
            }
        };
        Ok(Self::Timed(local(zone, naive)?.fixed_offset()))
    }

    pub(super) fn property(self, name: &str, zone: Tz) -> Property {
        match self {
            Self::Day(date) => {
                Property::raw(name, date.format("%Y%m%d").to_string()).with_param("VALUE", "DATE")
            }
            Self::Timed(date) if zone == chrono_tz::UTC => Property::raw(
                name,
                date.with_timezone(&Utc)
                    .format("%Y%m%dT%H%M%SZ")
                    .to_string(),
            ),
            Self::Timed(date) => Property::raw(
                name,
                date.with_timezone(&zone)
                    .format("%Y%m%dT%H%M%S")
                    .to_string(),
            )
            .with_param("TZID", zone.name()),
        }
    }

    pub(super) fn utc(self, zone: Tz) -> Result<DateTime<Utc>> {
        match self {
            Self::Timed(value) => Ok(value.with_timezone(&Utc)),
            Self::Day(date) => Ok(local(
                zone,
                date.and_hms_opt(0, 0, 0).ok_or("Invalid Calendar date")?,
            )?
            .with_timezone(&Utc)),
        }
    }

    pub(super) fn day(self) -> Option<NaiveDate> {
        if let Self::Day(date) = self {
            Some(date)
        } else {
            None
        }
    }

    pub(super) fn key(self) -> String {
        match self {
            Self::Day(date) => format!("D:{date}"),
            Self::Timed(date) => format!(
                "T:{}",
                date.with_timezone(&Utc)
                    .to_rfc3339_opts(SecondsFormat::AutoSi, false)
            ),
        }
    }

    pub(super) fn from_key(key: &str) -> Result<Self> {
        if let Some(value) = key.strip_prefix("D:") {
            return value
                .parse()
                .map(Self::Day)
                .map_err(|_| "Invalid Calendar date key");
        }
        if let Some(value) = key.strip_prefix("T:") {
            return DateTime::parse_from_rfc3339(value)
                .map(Self::Timed)
                .map_err(|_| "Invalid Calendar datetime key");
        }
        Err("Invalid Calendar occurrence key")
    }
}

pub(super) fn local(zone: Tz, date: NaiveDateTime) -> Result<DateTime<Tz>> {
    match zone.from_local_datetime(&date) {
        LocalResult::Single(value) | LocalResult::Ambiguous(value, _) => Ok(value),
        LocalResult::None => {
            // RFC 5545 interprets a skipped local clock time using the offset
            // that applied before the transition.
            let mut previous = date;
            for _ in 0..3 {
                previous = previous
                    .checked_sub_signed(TimeDelta::days(1))
                    .ok_or("Invalid Calendar datetime")?;
                if let Some(before) = zone.from_local_datetime(&previous).earliest() {
                    return before
                        .checked_add_signed(date - previous)
                        .ok_or("Invalid Calendar datetime");
                }
            }
            Err("Invalid Calendar datetime")
        }
    }
}

pub(super) fn duration(raw: &str) -> Result<TimeDelta> {
    let (sign, raw) = if let Some(value) = raw.strip_prefix('-') {
        (-1, value)
    } else {
        (1, raw.trim_start_matches('+'))
    };
    let raw = raw.strip_prefix('P').ok_or("Invalid iCalendar duration")?;
    let mut seconds = 0i64;
    let mut number = None::<i64>;
    let mut time = false;
    let mut units = BTreeSet::new();
    for ch in raw.chars() {
        if let Some(digit) = ch.to_digit(10) {
            number = Some(
                number
                    .unwrap_or_default()
                    .checked_mul(10)
                    .and_then(|n| n.checked_add(i64::from(digit)))
                    .ok_or("Invalid iCalendar duration")?,
            );
        } else if ch == 'T' && !time && number.is_none() {
            time = true;
        } else {
            if !units.insert(ch) {
                return Err("Invalid iCalendar duration");
            }
            let multiplier = match (time, ch) {
                (false, 'W') => 604800,
                (false, 'D') => 86400,
                (true, 'H') => 3600,
                (true, 'M') => 60,
                (true, 'S') => 1,
                _ => return Err("Invalid iCalendar duration"),
            };
            let n = number.take().ok_or("Invalid iCalendar duration")?;
            seconds = n
                .checked_mul(multiplier)
                .and_then(|n| n.checked_add(seconds))
                .ok_or("Invalid iCalendar duration")?;
        }
    }
    if number.is_some() || units.is_empty() {
        return Err("Invalid iCalendar duration");
    }
    TimeDelta::try_seconds(sign * seconds).ok_or("Invalid iCalendar duration")
}

pub(super) fn digest(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

pub(super) fn content_hash(root: &Component) -> String {
    let mut events = root
        .children
        .iter()
        .filter(|c| c.name == "VEVENT")
        .map(|event| {
            let mut event = event.clone();
            event.remove(&["DTSTAMP", "LAST-MODIFIED", "CREATED"]);
            event.encode()
        })
        .collect::<Vec<_>>();
    events.sort_unstable();
    digest(&events.join("\0"))
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct Alarm {
    pub(super) key: String,
    pub(super) at: DateTime<Utc>,
    anchor: &'static str,
    offset_seconds: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct Occurrence {
    pub(super) uid: String,
    pub(super) summary: String,
    pub(super) description: String,
    pub(super) location: String,
    pub(super) start: DateTime<Utc>,
    pub(super) end: DateTime<Utc>,
    pub(super) all_day: bool,
    pub(super) status: String,
    pub(super) transparent: bool,
    pub(super) recurrence_key: String,
    pub(super) alarms: Vec<Alarm>,
    pub(super) start_date: Option<NaiveDate>,
    pub(super) end_date: Option<NaiveDate>,
    pub(super) timezone_name: String,
}

fn python_duration(delta: TimeDelta) -> String {
    let seconds = delta.num_seconds();
    let days = seconds.div_euclid(86400);
    let time = seconds.rem_euclid(86400);
    let clock = format!("{}:{:02}:{:02}", time / 3600, time / 60 % 60, time % 60);
    match days {
        0 => clock,
        1 | -1 => format!("{days} day, {clock}"),
        _ => format!("{days} days, {clock}"),
    }
}

fn times(event: &Component, zone: Tz) -> Result<(Temporal, Temporal, Tz)> {
    let prop = event
        .get("DTSTART")
        .ok_or("Calendar event has no DTSTART")?;
    let start = Temporal::from_property(prop, zone)?;
    let display = match prop.param("TZID") {
        Some(value) => value.parse().map_err(|_| "Unknown iCalendar timezone")?,
        None if prop.value.ends_with('Z') => chrono_tz::UTC,
        None => zone,
    };
    let length = event
        .get("DURATION")
        .map(|prop| duration(&prop.value))
        .transpose()?
        .unwrap_or(if start.day().is_some() {
            TimeDelta::days(1)
        } else {
            TimeDelta::zero()
        });
    let end = if let Some(prop) = event.get("DTEND") {
        Temporal::from_property(prop, zone)?
    } else {
        add(start, length)?
    };
    if start.day().is_some() != end.day().is_some() || end.utc(zone)? < start.utc(zone)? {
        return Err("Calendar event end precedes start or has a different type");
    }
    Ok((start, end, display))
}

fn add(value: Temporal, delta: TimeDelta) -> Result<Temporal> {
    match value {
        Temporal::Day(value) => value.checked_add_signed(delta).map(Temporal::Day),
        Temporal::Timed(value) => value.checked_add_signed(delta).map(Temporal::Timed),
    }
    .ok_or("Invalid Calendar date arithmetic")
}

fn window_part(event: &Component, zone: Tz) -> Result<(Temporal, Temporal)> {
    let (start, end, _) = times(event, zone)?;
    Ok((start, end))
}

pub(super) fn occurrence(event: &Component, zone: Tz) -> Result<Occurrence> {
    let (first, last, display) = times(event, zone)?;
    let start = first.utc(zone)?;
    let end = last.utc(zone)?;
    let key = event
        .get("RECURRENCE-ID")
        .map(|prop| Temporal::from_property(prop, zone))
        .transpose()?
        .unwrap_or(first)
        .key();
    let uid = event.text("UID", 255);
    if uid.is_empty() {
        return Err("Calendar event requires a UID");
    }
    let status = event.text("STATUS", 50);
    let mut alarms = Vec::new();
    if !status.eq_ignore_ascii_case("CANCELLED") {
        for alarm in event.children.iter().filter(|c| c.name == "VALARM") {
            let prop = alarm
                .get("TRIGGER")
                .ok_or("Invalid Calendar alarm trigger")?;
            let (at, anchor, offset, semantic) = if let Ok(delta) = duration(&prop.value) {
                let at_end = prop
                    .param("RELATED")
                    .is_some_and(|v| v.eq_ignore_ascii_case("END"));
                (
                    (if at_end { end } else { start })
                        .checked_add_signed(delta)
                        .ok_or("Invalid Calendar alarm date")?,
                    if at_end { "end" } else { "start" },
                    Some(delta.num_seconds()),
                    python_duration(delta),
                )
            } else {
                let at = Temporal::from_property(prop, zone)?.utc(zone)?;
                (
                    at,
                    "absolute",
                    None,
                    at.format("%Y-%m-%d %H:%M:%S%:z").to_string(),
                )
            };
            let repeat = alarm
                .get("REPEAT")
                .map_or(Ok(0), |p| p.value.parse::<i32>())
                .map_err(|_| "Invalid Calendar alarm repetition")?;
            let interval = alarm
                .get("DURATION")
                .map(|p| duration(&p.value))
                .transpose()?;
            if !(0..=1000).contains(&repeat)
                || repeat > 0 && !interval.is_some_and(|d| d > TimeDelta::zero())
            {
                return Err("Invalid Calendar alarm repetition");
            }
            let mut identity = alarm.text("UID", 1000);
            if identity.is_empty() {
                let action = alarm.get("ACTION").map_or("None", |p| p.value.as_str());
                let interval = interval.map_or_else(|| "None".into(), python_duration);
                identity = format!("{action}:{semantic}:{anchor}:{repeat}:{interval}");
            }
            let identity = digest(&identity);
            for index in 0..=repeat {
                let delta = interval
                    .unwrap_or_default()
                    .checked_mul(index)
                    .ok_or("Invalid Calendar alarm date")?;
                alarms.push(Alarm {
                    key: format!("ical:{}:{index}", &identity[..48]),
                    at: at
                        .checked_add_signed(delta)
                        .ok_or("Invalid Calendar alarm date")?,
                    anchor,
                    offset_seconds: offset.and_then(|n| n.checked_add(delta.num_seconds())),
                });
            }
        }
    }
    Ok(Occurrence {
        uid,
        summary: event.text("SUMMARY", 500),
        description: event.text("DESCRIPTION", 20000),
        location: event.text("LOCATION", 1000),
        start,
        end,
        all_day: first.day().is_some(),
        status,
        transparent: event.text("TRANSP", 20).eq_ignore_ascii_case("TRANSPARENT"),
        recurrence_key: key,
        alarms,
        start_date: first.day(),
        end_date: last.day(),
        timezone_name: display.name().to_owned(),
    })
}

pub(super) fn master(root: &Component) -> Result<usize> {
    let mut masters = root
        .children
        .iter()
        .enumerate()
        .filter(|(_, c)| c.name == "VEVENT" && c.get("RECURRENCE-ID").is_none());
    let index = masters
        .next()
        .ok_or("Expected one master Calendar event")?
        .0;
    if masters.next().is_some() {
        return Err("Expected one master Calendar event");
    }
    Ok(index)
}

pub(super) fn recurring(root: &Component, index: usize) -> bool {
    let event = &root.children[index];
    event.get("RRULE").is_some()
        || event.get("RDATE").is_some()
        || root
            .children
            .iter()
            .any(|c| c.name == "VEVENT" && c.get("RECURRENCE-ID").is_some())
}

pub(super) fn recurrence_dates(event: &Component, name: &str, zone: Tz) -> Result<Vec<Temporal>> {
    let mut dates = Vec::new();
    for p in event.all(name) {
        for value in p.value.split(',') {
            let mut p = p.clone();
            p.value = value.to_owned();
            dates.push(Temporal::from_property(&p, zone)?);
        }
    }
    Ok(dates)
}

fn wall_delta(start: Temporal, end: Temporal, display: Tz) -> TimeDelta {
    match (start, end) {
        (Temporal::Day(a), Temporal::Day(b)) => b - a,
        (Temporal::Timed(a), Temporal::Timed(b)) => {
            b.with_timezone(&display).naive_local() - a.with_timezone(&display).naive_local()
        }
        _ => TimeDelta::zero(),
    }
}

fn shift(value: Temporal, delta: TimeDelta, zone: Tz) -> Result<Temporal> {
    match value {
        Temporal::Day(_) => add(value, delta),
        Temporal::Timed(value) => {
            let next = value
                .with_timezone(&zone)
                .naive_local()
                .checked_add_signed(delta)
                .ok_or("Invalid Calendar occurrence date")?;
            Ok(Temporal::Timed(local(zone, next)?.fixed_offset()))
        }
    }
}

pub(super) fn with_dates(
    event: &Component,
    start: Temporal,
    end: Temporal,
    key: Temporal,
    zone: Tz,
) -> Component {
    let mut output = event.clone();
    output.remove(&[
        "DURATION",
        "RRULE",
        "RDATE",
        "EXDATE",
        "EXRULE",
        "RECURRENCE-ID",
    ]);
    output.set(start.property("DTSTART", zone));
    output.set(end.property("DTEND", zone));
    output.set(key.property("RECURRENCE-ID", zone));
    output
}

pub(super) fn expand(
    root: &Component,
    zone: Tz,
    lower: DateTime<Utc>,
    upper: DateTime<Utc>,
) -> Result<Vec<(Component, Occurrence)>> {
    let master = master(root)?;
    let event = &root.children[master];
    if !recurring(root, master) {
        let item = occurrence(event, zone)?;
        return Ok(if overlaps(item.start, item.end, lower, upper) {
            vec![(event.clone(), item)]
        } else {
            Vec::new()
        });
    }
    let (first, last, display) = times(event, zone)?;
    let shift_zone = if first.day().is_some() { zone } else { display };
    let delta = wall_delta(first, last, shift_zone);
    let excluded: BTreeSet<_> = recurrence_dates(event, "EXDATE", zone)?
        .into_iter()
        .map(Temporal::key)
        .collect();
    let mut dates = BTreeMap::<String, Temporal>::new();
    for value in std::iter::once(first).chain(recurrence_dates(event, "RDATE", zone)?) {
        dates.insert(value.key(), value);
    }
    let mut exceptions = BTreeMap::<String, (&Component, Temporal)>::new();
    let mut following =
        BTreeMap::<DateTime<Utc>, (&Component, Temporal, Temporal, Temporal, Tz)>::new();
    let mut padding = delta.abs().max(TimeDelta::days(2));
    for part in root.children.iter().filter(|c| c.name == "VEVENT") {
        let Some(prop) = part.get("RECURRENCE-ID") else {
            continue;
        };
        let key = Temporal::from_property(prop, zone)?;
        if part.text("UID", 255) != event.text("UID", 255)
            || exceptions.insert(key.key(), (part, key)).is_some()
        {
            return Err("Conflicting Calendar recurrence exception");
        }
        if prop.param("RANGE") == Some("THISANDFUTURE") {
            let (start, end, display) = times(part, zone)?;
            padding = padding.max(
                (start.utc(zone)? - key.utc(zone)?).abs()
                    + wall_delta(start, end, display).abs()
                    + TimeDelta::days(2),
            );
            following.insert(key.utc(zone)?, (part, key, start, end, display));
        }
    }
    if event.get("RRULE").is_some() || event.get("EXRULE").is_some() {
        let begin = first.utc(zone)?.with_timezone(&shift_zone);
        let mut rule = format!(
            "DTSTART;TZID={}:{}\n",
            shift_zone.name(),
            begin.format("%Y%m%dT%H%M%S")
        );
        for prop in event.all("RRULE").chain(event.all("EXRULE")) {
            let mut value = prop.value.to_ascii_uppercase();
            if first.day().is_some() {
                value = value
                    .split(';')
                    .map(|part| match part.strip_prefix("UNTIL=") {
                        Some(date) if date.len() == 8 => format!("UNTIL={date}T235959"),
                        _ => part.to_owned(),
                    })
                    .collect::<Vec<_>>()
                    .join(";");
            }
            if value.contains(['\n', '\r']) {
                return Err("Invalid Calendar recurrence rule");
            }
            rule.push_str(&format!("{}:{value}\n", prop.name));
        }
        let set: rrule::RRuleSet = rule
            .parse()
            .map_err(|_| "Invalid Calendar recurrence rule")?;
        let tz = rrule::Tz::from(shift_zone);
        let from = lower
            .checked_sub_signed(padding)
            .ok_or("Invalid Calendar range")?;
        let to = upper
            .checked_add_signed(padding)
            .ok_or("Invalid Calendar range")?;
        let result = set
            .after(from.with_timezone(&tz))
            .before(to.with_timezone(&tz))
            .all((MAX_INSTANCES + 1) as u16);
        if result.limited || result.dates.len() > MAX_INSTANCES {
            return Err("One series exceeds 1000 occurrences or recurrence calculation limits");
        }
        for date in result.dates {
            let value = if first.day().is_some() {
                Temporal::Day(date.date_naive())
            } else {
                Temporal::Timed(date.fixed_offset())
            };
            dates.insert(value.key(), value);
        }
    }
    let mut results = Vec::new();
    // Exceptions can move into the window from an unrelated original date.
    for (key, (part, _)) in &exceptions {
        let item = occurrence(part, zone)?;
        if overlaps(item.start, item.end, lower, upper) {
            results.push(((*part).clone(), item));
        }
        dates.remove(key);
    }
    for (key, value) in dates {
        if excluded.contains(&key) {
            continue;
        }
        let at = value.utc(zone)?;
        let generated = if let Some((_, (part, original, start, end, display))) =
            following.range(..=at).next_back()
        {
            let next = shift(value, wall_delta(*original, *start, *display), *display)?;
            let finish = shift(next, wall_delta(*start, *end, *display), *display)?;
            with_dates(part, next, finish, value, *display)
        } else {
            with_dates(
                event,
                value,
                shift(value, delta, shift_zone)?,
                value,
                shift_zone,
            )
        };
        let item = occurrence(&generated, zone)?;
        if overlaps(item.start, item.end, lower, upper) {
            results.push((generated, item));
        }
    }
    if results.len() > MAX_INSTANCES {
        return Err("One series exceeds 1000 occurrences; request a smaller range");
    }
    results.sort_by(|(_, a), (_, b)| {
        a.start
            .cmp(&b.start)
            .then_with(|| a.recurrence_key.cmp(&b.recurrence_key))
    });
    Ok(results)
}

pub(super) fn overlaps(
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    lower: DateTime<Utc>,
    upper: DateTime<Utc>,
) -> bool {
    start < upper && (end > lower || start == end && start >= lower)
}

pub(super) fn find_occurrence(root: &Component, zone: Tz, key: &str) -> Result<Option<Component>> {
    let identity = Temporal::from_key(key)?;
    for part in root.children.iter().filter(|c| c.name == "VEVENT") {
        if let Some(prop) = part.get("RECURRENCE-ID") {
            if Temporal::from_property(prop, zone)?.key() == identity.key() {
                return Ok(Some(part.clone()));
            }
        }
    }
    let at = identity.utc(zone)?;
    let from = at
        .checked_sub_signed(TimeDelta::days(1))
        .ok_or("Invalid Calendar range")?;
    let to = at
        .checked_add_signed(TimeDelta::days(1))
        .ok_or("Invalid Calendar range")?;
    Ok(expand(root, zone, from, to)?
        .into_iter()
        .find(|(_, item)| item.recurrence_key == identity.key())
        .map(|(component, _)| component))
}

pub(super) fn range(event: &Component, zone: Tz) -> Result<(Temporal, Temporal)> {
    window_part(event, zone)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_day_series_preserves_local_dates_and_honors_exclusions_across_dst() {
        let zone = chrono_tz::Europe::Paris;
        let root = parse(concat!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:all-day\r\n",
            "DTSTART;VALUE=DATE:20270327\r\nDTEND;VALUE=DATE:20270328\r\n",
            "RRULE:FREQ=DAILY;COUNT=4\r\nEXDATE;VALUE=DATE:20270329\r\n",
            "END:VEVENT\r\nEND:VCALENDAR\r\n",
        ))
        .unwrap();
        let occurrences = expand(
            &root,
            zone,
            "2027-03-26T00:00:00Z".parse().unwrap(),
            "2027-04-02T00:00:00Z".parse().unwrap(),
        )
        .unwrap();
        assert_eq!(
            occurrences
                .iter()
                .map(|(_, occurrence)| occurrence.recurrence_key.as_str())
                .collect::<Vec<_>>(),
            ["D:2027-03-27", "D:2027-03-28", "D:2027-03-30"]
        );
        let (_, transition) = &occurrences[1];
        assert_eq!(transition.start_date.unwrap().to_string(), "2027-03-28");
        assert_eq!(transition.end_date.unwrap().to_string(), "2027-03-29");
        assert_eq!(transition.end - transition.start, TimeDelta::hours(23));
    }

    #[test]
    fn preserving_unknown_fields_does_not_allow_folded_text_to_add_properties() {
        let mut root = calendar();
        let mut event = Component::new("VEVENT");
        event.set(Property::text("UID", "synthetic"));
        let text = format!("{}\nEND:VEVENT\nSUMMARY:literal", "é".repeat(90));
        event.set(Property::text("DESCRIPTION", &text));
        event.set(Property::raw("X-SYNTHETIC", "unknown"));
        root.children.push(event);
        let wire = root.encode();
        assert!(wire.lines().all(|line| line.len() <= 75));
        let reopened = parse(&wire).unwrap();
        assert_eq!(reopened.children[0].text("DESCRIPTION", 20000), text);
        assert_eq!(reopened.children[0].text("X-SYNTHETIC", 30), "unknown");
        assert!(reopened.children[0].get("SUMMARY").is_none());
    }
}
