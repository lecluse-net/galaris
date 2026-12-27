//! The Calendar domain's iCalendar representation. Keep unknown properties and
//! components when editing an existing resource.

mod zones;
use zones::Zone;
use std::collections::{BTreeMap, BTreeSet};

use chrono::{
    DateTime, LocalResult, NaiveDate, NaiveDateTime, SecondsFormat, TimeDelta, TimeZone, Utc,
};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(super) type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Debug)]
pub(super) struct Property {
    name: String,
    params: BTreeMap<String, String>,
    zone: Option<Zone>,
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
            zone: None,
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

    fn as_text(&self) -> String {
        let mut result = String::new();
        let mut input = self.value.chars();
        while let Some(ch) = input.next() {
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

#[derive(Debug)]
pub(super) struct Component {
    pub(super) name: String,
    pub(super) properties: Vec<Property>,
    pub(super) children: Vec<Component>,
}

// Component extensions may nest. Parsing, copying, encoding and dropping
// must all be independent of the call stack.
impl Clone for Component {
    fn clone(&self) -> Self {
        fn shallow(node: &Component) -> Component {
            Component {
                name: node.name.clone(),
                properties: node.properties.clone(),
                children: Vec::with_capacity(node.children.len()),
            }
        }
        let mut path = vec![(self, shallow(self))];
        loop {
            let (node, copy) = path.last().expect("root component");
            if let Some(child) = node.children.get(copy.children.len()) {
                path.push((child, shallow(child)));
            } else {
                let (_, complete) = path.pop().expect("current component");
                if let Some((_, parent)) = path.last_mut() {
                    parent.children.push(complete);
                } else {
                    return complete;
                }
            }
        }
    }
}

impl Drop for Component {
    fn drop(&mut self) {
        let mut pending = std::mem::take(&mut self.children);
        while let Some(mut item) = pending.pop() {
            pending.append(&mut item.children);
        }
    }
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

    pub(super) fn text(&self, name: &str) -> String {
        self.get(name)
            .map_or_else(String::new, Property::as_text)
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
        let mut output = String::new();
        let mut stack = vec![(self, false)];
        while let Some((value, closing)) = stack.pop() {
            if closing {
                line(&mut output, &format!("END:{}", value.name));
                continue;
            }
            line(&mut output, &format!("BEGIN:{}", value.name));
            let mut properties = value.properties.iter().collect::<Vec<_>>();
            properties
                .sort_by_key(|prop| (property_order(&value.name, &prop.name), prop.name.as_str()));
            for prop in properties {
                line(&mut output, &prop.wire());
            }
            stack.push((value, true));
            stack.extend(value.children.iter().rev().map(|child| (child, false)));
        }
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
    if text.contains('\0') {
        return Err("NUL is not valid in an iCalendar content line");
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
    for line in logical {
        let property = Property::parse(&line)?;
        match property.name.as_str() {
            "BEGIN" => {
                if root.is_some() || !valid_name(&property.value) {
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
    let mut root = root
        .filter(|root| root.name == "VCALENDAR" && stack.is_empty())
        .ok_or("Expected VCALENDAR")?;
    zones::attach(&mut root);
    Ok(root)
}

pub(super) fn resources(text: &str, zone: Tz) -> Result<BTreeMap<String, Component>> {
    let mut root = parse(text)?;
    let mut groups = BTreeMap::<String, Vec<Component>>::new();
    let mut timezones = Vec::new();
    for child in root.children.drain(..) {
        if child.name == "VEVENT" {
            let uid = child.text("UID");
            if uid.is_empty() {
                return Err("Calendar event requires a UID");
            }
            groups.entry(uid).or_default().push(child);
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
        let value = prop.value.trim_end_matches('Z');
        let naive = NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%S")
            .map_err(|_| "Invalid iCalendar datetime")?;
        Ok(Self::Timed(Zone::of(prop, default_zone)?.resolve(naive)?))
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
            loop {
                previous = previous
                    .checked_sub_signed(TimeDelta::days(1))
                    .ok_or("Invalid Calendar datetime")?;
                if let Some(before) = zone.from_local_datetime(&previous).earliest() {
                    return before
                        .checked_add_signed(date - previous)
                        .ok_or("Invalid Calendar datetime");
                }
            }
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
    pub(super) offset_seconds: Option<i64>,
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

fn times(event: &Component, zone: Tz) -> Result<(Temporal, Temporal, Zone)> {
    let prop = event
        .get("DTSTART")
        .ok_or("Calendar event has no DTSTART")?;
    let start = Temporal::from_property(prop, zone)?;
    let display = Zone::of(prop, zone)?;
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
    let uid = event.text("UID");
    if uid.is_empty() || uid.chars().count() > 255 {
        return Err("Calendar event requires a UID that fits the 255-character field");
    }
    let status = event.text("STATUS");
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
            if repeat < 0
                || repeat > 0 && !interval.is_some_and(|d| d > TimeDelta::zero())
            {
                return Err("Invalid Calendar alarm repetition");
            }
            let mut identity = alarm.text("UID");
            if identity.is_empty() {
                let action = alarm.get("ACTION").map_or("None", |p| p.value.as_str());
                let interval = interval.map_or_else(|| "None".into(), python_duration);
                identity = format!("{action}:{semantic}:{anchor}:{repeat}:{interval}");
            }
            let identity = digest(&identity);
            let count = repeat as usize + 1;
            if repeat > 0 {
                let bytes = alarms
                    .len()
                    .checked_add(count)
                    .and_then(|n| n.checked_mul(std::mem::size_of::<Alarm>()))
                    .ok_or("Alarm list cannot fit in memory")?;
                if bytes > crate::core::allocation_capacity() {
                    return Err("Alarm list cannot fit in memory");
                }
                alarms
                    .try_reserve_exact(count)
                    .map_err(|_| "Cannot allocate calendar alarms")?;
            }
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
        summary: event.text("SUMMARY"),
        description: event.text("DESCRIPTION"),
        location: event.text("LOCATION"),
        start,
        end,
        all_day: first.day().is_some(),
        status,
        transparent: event.text("TRANSP").eq_ignore_ascii_case("TRANSPARENT"),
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

fn wall_delta(start: Temporal, end: Temporal, display: &Zone) -> Result<TimeDelta> {
    Ok(match (start, end) {
        (Temporal::Day(a), Temporal::Day(b)) => b - a,
        (Temporal::Timed(a), Temporal::Timed(b)) => display.wall(b)? - display.wall(a)?,
        _ => TimeDelta::zero(),
    })
}

fn shift(value: Temporal, delta: TimeDelta, zone: &Zone) -> Result<Temporal> {
    match value {
        Temporal::Day(_) => add(value, delta),
        Temporal::Timed(value) => {
            let next = zone
                .wall(value)?
                .checked_add_signed(delta)
                .ok_or("Invalid Calendar occurrence date")?;
            Ok(Temporal::Timed(zone.resolve(next)?))
        }
    }
}

fn with_dates(
    event: &Component,
    start: Temporal,
    end: Temporal,
    key: Temporal,
    zone: &Zone,
) -> Result<Component> {
    let mut output = event.clone();
    output.remove(&[
        "DURATION",
        "RRULE",
        "RDATE",
        "EXDATE",
        "EXRULE",
        "RECURRENCE-ID",
    ]);
    output.set(zone.property("DTSTART", start)?);
    output.set(zone.property("DTEND", end)?);
    output.set(zone.property("RECURRENCE-ID", key)?);
    Ok(output)
}

// RRuleSet::all exposes a u16 page size. Walk every page and preserve
// the engine's non-progress error for a rule that cannot advance.
fn rule_dates(
    set: &rrule::RRuleSet,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    zone: Tz,
    mut emit: impl FnMut(DateTime<rrule::Tz>) -> Result<bool>,
) -> Result<()> {
    let tz = rrule::Tz::from(zone);
    let mut cursor = from.with_timezone(&tz);
    while cursor <= to {
        let page = set
            .clone()
            .after(cursor)
            .before(to.with_timezone(&tz))
            .all(u16::MAX);
        let last = page.dates.last().copied();
        let full = page.dates.len() == usize::from(u16::MAX);
        for date in page.dates {
            if !emit(date)? {
                return Ok(());
            }
        }
        if !page.limited {
            break;
        }
        if !full {
            return Err("The recurrence engine could not advance the calendar rule");
        }
        cursor = last
            .and_then(|t| t.checked_add_signed(TimeDelta::nanoseconds(1)))
            .filter(|next| *next > cursor)
            .ok_or("Invalid Calendar recurrence cursor")?;
    }
    Ok(())
}

pub(super) fn visit(
    root: &Component,
    zone: Tz,
    lower: DateTime<Utc>,
    upper: DateTime<Utc>,
    mut emit: impl FnMut(&Component, Occurrence) -> bool,
) -> Result<()> {
    let master = master(root)?;
    let event = &root.children[master];
    if !recurring(root, master) {
        let item = occurrence(event, zone)?;
        if overlaps(item.start, item.end, lower, upper) {
            emit(event, item);
        }
        return Ok(());
    }
    let (first, last, display) = times(event, zone)?;
    let shift_zone = if first.day().is_some() {
        Zone::Named(zone)
    } else {
        display
    };
    let delta = wall_delta(first, last, &shift_zone)?;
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
        BTreeMap::<DateTime<Utc>, (&Component, Temporal, Temporal, Temporal, Zone)>::new();
    let mut padding = delta.abs().max(TimeDelta::days(2));
    for part in root.children.iter().filter(|c| c.name == "VEVENT") {
        let Some(prop) = part.get("RECURRENCE-ID") else {
            continue;
        };
        let key = Temporal::from_property(prop, zone)?;
        if part.text("UID") != event.text("UID")
            || exceptions.insert(key.key(), (part, key)).is_some()
        {
            return Err("Conflicting Calendar recurrence exception");
        }
        if prop.param("RANGE") == Some("THISANDFUTURE") {
            let (start, end, display) = times(part, zone)?;
            padding = padding.max(
                (start.utc(zone)? - key.utc(zone)?).abs()
                    + wall_delta(start, end, &display)?.abs()
                    + TimeDelta::days(2),
            );
            following.insert(key.utc(zone)?, (part, key, start, end, display));
        }
    }
    // Exceptions may move into the window from an unrelated original date.
    for (part, _) in exceptions.values() {
        let item = occurrence(part, zone)?;
        if overlaps(item.start, item.end, lower, upper) && !emit(part, item) {
            return Ok(());
        }
    }
    let mut regular = |key: &str, value: Temporal| -> Result<bool> {
        if excluded.contains(key) || exceptions.contains_key(key) {
            return Ok(true);
        }
        let at = value.utc(zone)?;
        let generated = if let Some((_, (part, original, start, end, display))) =
            following.range(..=at).next_back()
        {
            let next = shift(value, wall_delta(*original, *start, display)?, display)?;
            let finish = shift(next, wall_delta(*start, *end, display)?, display)?;
            with_dates(part, next, finish, value, display)?
        } else {
            with_dates(
                event,
                value,
                shift(value, delta, &shift_zone)?,
                value,
                &shift_zone,
            )?
        };
        let item = occurrence(&generated, zone)?;
        Ok(!overlaps(item.start, item.end, lower, upper) || emit(&generated, item))
    };
    for (key, &value) in &dates {
        if !regular(key, value)? {
            return Ok(());
        }
    }
    if event.get("RRULE").is_some() || event.get("EXRULE").is_some() {
        let begin = shift_zone.wall(first.utc(zone)?.fixed_offset())?;
        let mut rule = format!(
            "DTSTART;TZID={}:{}\n",
            shift_zone.engine().name(),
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
            } else if matches!(shift_zone, Zone::Defined(_)) {
                value =
                    zones::rule_time(&value, |at| shift_zone.wall(at.and_utc().fixed_offset()))?;
            }
            if value.contains(['\n', '\r']) {
                return Err("Invalid Calendar recurrence rule");
            }
            rule.push_str(&format!("{}:{value}\n", prop.name));
        }
        let set: rrule::RRuleSet = rule
            .parse()
            .map_err(|_| "Invalid Calendar recurrence rule")?;
        let from = lower
            .checked_sub_signed(padding)
            .ok_or("Invalid Calendar range")?;
        let to = upper
            .checked_add_signed(padding)
            .ok_or("Invalid Calendar range")?;
        let mut previous = None;
        rule_dates(&set, from, to, shift_zone.engine(), |date| {
            let value = if first.day().is_some() {
                Temporal::Day(date.date_naive())
            } else if matches!(shift_zone, Zone::Defined(_)) {
                Temporal::Timed(shift_zone.resolve(date.naive_utc())?)
            } else {
                Temporal::Timed(date.fixed_offset())
            };
            let key = value.key();
            if previous.as_ref() != Some(&key)
                && !dates.contains_key(&key)
                && !regular(&key, value)?
            {
                return Ok(false);
            }
            previous = Some(key);
            Ok(true)
        })?;
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn expand(
    root: &Component,
    zone: Tz,
    lower: DateTime<Utc>,
    upper: DateTime<Utc>,
) -> Result<Vec<(Component, Occurrence)>> {
    let mut results = Vec::new();
    visit(root, zone, lower, upper, |event, item| {
        results.push((event.clone(), item));
        true
    })?;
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
    let mut found = None;
    let target = identity.key();
    visit(root, zone, from, to, |component, item| {
        if item.recurrence_key == target {
            found = Some(component.clone());
            false
        } else {
            true
        }
    })?;
    Ok(found)
}

pub(super) fn range(event: &Component, zone: Tz) -> Result<(Temporal, Temporal)> {
    window_part(event, zone)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_zone_retains_local_series_across_dst_and_roundtrips() {
        let wire = concat!(
            "BEGIN:VCALENDAR\r\nBEGIN:VTIMEZONE\r\nTZID:Custom/Example\r\n",
            "BEGIN:STANDARD\r\nDTSTART:20241027T030000\r\nTZOFFSETFROM:+0230\r\nTZOFFSETTO:+0130\r\n",
            "RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\r\nEND:STANDARD\r\n",
            "BEGIN:DAYLIGHT\r\nDTSTART:20240331T020000\r\nTZOFFSETFROM:+0130\r\nTZOFFSETTO:+0230\r\n",
            "RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\n",
            "BEGIN:VEVENT\r\nUID:sample\r\nDTSTART;TZID=Custom/Example:20270327T090000\r\n",
            "DTEND;TZID=Custom/Example:20270327T093000\r\nRRULE:FREQ=DAILY;COUNT=3\r\n",
            "END:VEVENT\r\nEND:VCALENDAR\r\n"
        );
        let zone = chrono_tz::UTC;
        let entries = resources(wire, zone).unwrap();
        let root = parse(&entries["sample"].clone().encode()).unwrap();
        let dates = expand(
            &root,
            zone,
            "2027-03-26T00:00:00Z".parse().unwrap(),
            "2027-03-31T00:00:00Z".parse().unwrap(),
        )
        .unwrap();
        let through = wire.replace("COUNT=3", "UNTIL=20270329T063000Z");
        let last = expand(
            &parse(&through).unwrap(),
            zone,
            "2027-03-26T00:00:00Z".parse().unwrap(),
            "2027-04-04T00:00:00Z".parse().unwrap(),
        )
        .unwrap();
        assert_eq!(
            last.len(),
            3,
            "the UTC cutoff includes the last local occurrence"
        );
        assert_eq!(dates.len(), 3);
        for ((entry, item), expected) in dates.iter().zip(["07:30", "06:30", "06:30"]) {
            assert_eq!(item.start.format("%H:%M").to_string(), expected);
            assert_eq!(item.end - item.start, TimeDelta::minutes(30));
            assert_eq!(item.timezone_name, "Custom/Example");
            assert!(entry.get("DTSTART").unwrap().value.ends_with("T090000"));
        }
    }

    #[test]
    fn large_nested_extensions_roundtrip_on_the_normal_test_stack() {
        let wire = format!(
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:test\r\nDTSTART:20270101T010000Z\r\nDESCRIPTION:{}\r\n{}{}END:VEVENT\r\nEND:VCALENDAR\r\n",
            "x".repeat(5 * 1024 * 1024 + 1),
            "BEGIN:X-EXTRA\r\n".repeat(10_000),
            "END:X-EXTRA\r\n".repeat(10_000),
        );
        let root = parse(&wire).unwrap();
        let encoded = root.clone().encode();
        let decoded = parse(&encoded).unwrap();
        assert_eq!(
            decoded.children[0].text("DESCRIPTION").len(),
            5 * 1024 * 1024 + 1
        );
        assert_eq!(encoded.matches("BEGIN:X-EXTRA").count(), 10_000);
    }

    #[test]
    fn long_recurrences_cross_the_engines_page_boundary_without_gaps_or_duplicates() {
        let root = parse(concat!(
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:dense\r\n",
            "DTSTART:20270101T000000Z\r\nRRULE:FREQ=MINUTELY;COUNT=65538\r\n",
            "END:VEVENT\r\nEND:VCALENDAR\r\n",
        ))
        .unwrap();
        let start = "2027-01-01T00:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let mut count = 0;
        visit(
            &root,
            chrono_tz::UTC,
            start,
            start + TimeDelta::days(50),
            |_, item| {
                assert_eq!(item.start, start + TimeDelta::minutes(count));
                count += 1;
                true
            },
        )
        .unwrap();
        assert_eq!(count, 65538);
    }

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
        assert_eq!(reopened.children[0].text("DESCRIPTION"), text);
        assert_eq!(reopened.children[0].text("X-SYNTHETIC"), "unknown");
        assert!(reopened.children[0].get("SUMMARY").is_none());
    }
}
