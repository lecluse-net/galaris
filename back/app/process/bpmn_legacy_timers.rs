//! ISO 8601 timers accepted by the historical BPMN owner.

use super::{BPMN, Element, trim_legacy};
use chrono::{DateTime, Datelike, Months, NaiveDate, TimeDelta, Utc, Weekday};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn duration(literal: &str) -> Option<bool> {
    let (months, micros) = duration_parts(literal)?;
    Some(months > 0 || micros > 0)
}

pub(super) fn duration_parts(literal: &str) -> Option<(u32, u128)> {
    let mut remaining = literal.strip_prefix('P')?;
    let (mut months, mut micros) = (0_u128, 0_u128);
    let (mut time, mut last) = (false, 0);
    let mut components = 0;
    while !remaining.is_empty() {
        if let Some(after) = remaining.strip_prefix('T') {
            if time || after.is_empty() {
                return None;
            }
            time = true;
            remaining = after;
            continue;
        }
        let digits = remaining.bytes().take_while(u8::is_ascii_digit).count();
        let whole: u128 = remaining.get(..digits)?.parse().ok()?;
        remaining = &remaining[digits..];
        let mut fraction = None;
        if remaining.starts_with(['.', ',']) {
            let count = remaining[1..]
                .bytes()
                .take_while(u8::is_ascii_digit)
                .count();
            if count == 0 {
                return None;
            }
            // PostgreSQL persists timestamps at microsecond precision.
            let digits = count.min(6);
            fraction = Some(
                remaining[1..=digits].parse::<u128>().ok()? * 10_u128.pow((6 - digits) as u32),
            );
            remaining = &remaining[count + 1..];
        }
        let unit = *remaining.as_bytes().first()?;
        let (order, scale) = match (time, unit) {
            (false, b'Y') => (1, 0),
            (false, b'M') => (2, 0),
            (false, b'D') => (3, 86400),
            (false, b'W') if components == 0 && remaining.len() == 1 => (3, 604800),
            (true, b'H') => (4, 3600),
            (true, b'M') => (5, 60),
            (true, b'S') => (6, 1),
            _ => return None,
        };
        if order <= last || fraction.is_some() && (remaining.len() != 1 || scale == 0) {
            return None;
        }
        last = order;
        components += 1;
        remaining = &remaining[1..];
        if scale == 0 {
            months = months.checked_add(whole.checked_mul(if unit == b'Y' { 12 } else { 1 })?)?;
        } else {
            micros = micros.checked_add(
                whole
                    .checked_mul(1_000_000)?
                    .checked_add(fraction.unwrap_or(0))?
                    .checked_mul(scale)?,
            )?;
        }
    }
    (components > 0).then_some((u32::try_from(months).ok()?, micros))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DateProfile {
    // TimerSettings.at is Pydantic AwareDatetime. Cycle anchors instead
    // call datetime.fromisoformat, as do canonical Data defaults.
    Deadline,
    Anchor,
    Data,
}

fn number(value: &str) -> Option<u32> {
    (!value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| value.parse().ok())
        .flatten()
}

fn calendar(value: &str, anchor: bool) -> Option<(NaiveDate, &str)> {
    let year = number(value.get(..4)?)? as i32;
    if year == 0 {
        return None;
    }
    let rest = value.get(4..)?;
    if anchor && let Some(week) = rest.strip_prefix("-W").or_else(|| rest.strip_prefix('W')) {
        let week_number = number(week.get(..2)?)?;
        let mut tail = &week[2..];
        let day = if rest.starts_with('-') {
            tail.strip_prefix('-')
                .filter(|text| text.starts_with(|c: char| c.is_ascii_digit()))
        } else {
            Some(tail).filter(|text| text.starts_with(|c: char| c.is_ascii_digit()))
        };
        let weekday = if let Some(day) = day {
            tail = &day[1..];
            match day.as_bytes()[0] {
                b'1' => Weekday::Mon,
                b'2' => Weekday::Tue,
                b'3' => Weekday::Wed,
                b'4' => Weekday::Thu,
                b'5' => Weekday::Fri,
                b'6' => Weekday::Sat,
                b'7' => Weekday::Sun,
                _ => return None,
            }
        } else {
            Weekday::Mon
        };
        let date = NaiveDate::from_isoywd_opt(year, week_number, weekday)?;
        return (1..=9999).contains(&date.year()).then_some((date, tail));
    }
    let (month, day, tail) = if let Some(extended) = rest.strip_prefix('-') {
        (
            extended.get(..2)?,
            extended.get(2..)?.strip_prefix('-')?.get(..2)?,
            extended.get(5..)?,
        )
    } else if anchor {
        (rest.get(..2)?, rest.get(2..4)?, rest.get(4..)?)
    } else {
        return None;
    };
    Some((
        NaiveDate::from_ymd_opt(year, number(month)?, number(day)?)?,
        tail,
    ))
}

fn clock(value: &str, profile: DateProfile, offset: bool) -> Option<(u32, u32, u32, u32)> {
    let anchor = profile == DateProfile::Anchor;
    let mut parts = value.splitn(2, ['.', ',']);
    let whole = parts.next()?;
    let fraction = parts.next();
    let hour = number(whole.get(..2)?)?;
    let rest = whole.get(2..)?;
    let has_colon = rest.starts_with(':');
    let mut minute = 0;
    let mut second = 0;
    if !rest.is_empty() {
        let rest = rest.strip_prefix(':').unwrap_or(rest);
        minute = number(rest.get(..2)?)?;
        let rest = rest.get(2..)?;
        if !rest.is_empty() {
            if !anchor && offset {
                return None;
            }
            let rest = if has_colon {
                rest.strip_prefix(':')?
            } else {
                rest
            };
            if rest.len() != 2 {
                return None;
            }
            second = number(rest)?;
        } else if fraction.is_some() {
            return None;
        }
    } else if !anchor || fraction.is_some() {
        return None;
    }
    if !anchor {
        if (!offset && !has_colon)
            || (profile == DateProfile::Data && (!has_colon || !offset && whole.len() != 8))
        {
            return None;
        }
        if fraction.is_some() && profile == DateProfile::Data {
            let digits = fraction?;
            if digits.len() > 6 || value.contains(',') {
                return None;
            }
        }
    }
    let micros = match fraction {
        Some(digits) if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) => {
            let count = digits.len().min(6);
            number(&digits[..count])? * 10_u32.pow((6 - count) as u32)
        }
        None => 0,
        _ => return None,
    };
    Some((hour, minute, second, micros))
}

fn date(value: &str, profile: DateProfile) -> Option<i64> {
    date_and_offset(value, profile).map(|(instant, _)| instant)
}

fn date_and_offset(value: &str, profile: DateProfile) -> Option<(i64, i64)> {
    let anchor = profile == DateProfile::Anchor;
    let (mut day, rest) = calendar(value, anchor)?;
    let mut chars = rest.chars();
    let separator = chars.next()?;
    match profile {
        DateProfile::Data if separator != 'T' => return None,
        DateProfile::Deadline if !matches!(separator, 'T' | 't' | '_' | ' ') => return None,
        _ => (),
    }
    let clock_text = chars.as_str();
    let zero = clock_text.strip_suffix('Z').or_else(|| {
        (profile == DateProfile::Deadline)
            .then(|| clock_text.strip_suffix('z'))
            .flatten()
    });
    let (local, offset) = if let Some(local) = zero {
        (local, 0)
    } else {
        let (index, sign) = clock_text.char_indices().find(|&(_, c)| {
            matches!(c, '+' | '-') || profile == DateProfile::Deadline && c == '−'
        })?;
        let (hour, minute, second, micros) =
            clock(&clock_text[index + sign.len_utf8()..], profile, true)?;
        if !anchor && (hour > 23 || minute > 59) {
            return None;
        }
        let seconds = i64::from(hour * 3600 + minute * 60 + second);
        if seconds >= 86_400 {
            return None;
        }
        // CPython treats an all-zero offset as UTC, even if its fractional
        // component is non-zero. Preserve its ordering for cycle anchors.
        let offset = if seconds == 0 {
            0
        } else {
            seconds * 1_000_000 + i64::from(micros)
        };
        (
            &clock_text[..index],
            if sign == '+' { offset } else { -offset },
        )
    };
    let (mut hour, minute, second, micros) = clock(local, profile, false)?;
    if anchor && (hour, minute, second, micros) == (24, 0, 0, 0) {
        day = day.succ_opt().filter(|next| next.year() <= 9999)?;
        hour = 0;
    }
    let local = day
        .and_hms_micro_opt(hour, minute, second, micros)?
        .and_utc()
        .timestamp_micros();
    Some((local - offset, offset))
}

pub(super) fn data_datetime(value: &str) -> bool {
    date(value, DateProfile::Data).is_some()
}

fn deadline(value: &str) -> bool {
    timestamp(value).is_some()
}

fn timestamp(value: &str) -> Option<i64> {
    if let Some(time) = date(value, DateProfile::Deadline) {
        return Some(time);
    }
    // Pydantic accepts Unix timestamps serialized as decimal text.
    // Its floating-point path applies the milliseconds threshold before
    // the shared integer timestamp conversion repeats that same check.
    let decimal = value.strip_prefix(['+', '-']).unwrap_or(value);
    if !decimal
        .bytes()
        .all(|byte| byte.is_ascii_digit() || byte == b'.')
    {
        return None;
    }
    value.parse::<f64>().ok().and_then(|number| {
        let milliseconds = |raw: f64| {
            if raw.abs() > 20_000_000_000.0 {
                raw / 1_000.0
            } else {
                raw
            }
        };
        let converted = if decimal.contains('.') {
            milliseconds(number)
        } else {
            number
        };
        let seconds = milliseconds(converted);
        (-62_135_596_800.0..253_402_300_800.0)
            .contains(&seconds)
            .then(|| (seconds * 1_000_000.).round() as i64)
    })
}

fn cycle(value: &str) -> Option<bool> {
    let mut parts = value.strip_prefix('R')?.split('/');
    if !parts.next()?.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let first = parts.next()?;
    let positive = match parts.next() {
        None => duration(first)?,
        Some(last) if first.starts_with('P') => {
            date(last, DateProfile::Anchor)?;
            duration(first)?
        }
        Some(last) => {
            let start = date(first, DateProfile::Anchor)?;
            if last.starts_with('P') {
                duration(last)?
            } else {
                date(last, DateProfile::Anchor)? > start
            }
        }
    };
    parts.next().is_none().then_some(positive)
}

fn variable(value: &str) -> Option<&str> {
    let name = value.strip_prefix("${")?.strip_suffix('}')?;
    let mut bytes = name.bytes();
    (bytes
        .next()
        .is_some_and(|byte| byte == b'_' || byte.is_ascii_alphabetic())
        && bytes.all(|byte| byte == b'_' || byte.is_ascii_alphanumeric()))
    .then_some(name)
}

fn literal(key: &str, value: &str, retain_duration: bool) -> Option<(&'static str, Value)> {
    match key {
        "timeDuration" => {
            duration(value)?;
            if !retain_duration
                && let Some(digits) = value.strip_prefix("PT").and_then(|s| s.strip_suffix('S'))
                && digits.bytes().all(|b| b.is_ascii_digit())
                && let Ok(seconds @ 1..) = digits.parse::<i64>()
            {
                return Some(("delay_seconds", json!(seconds)));
            }
            Some(("time_duration", json!(value)))
        }
        "timeDate" if deadline(value) => Some(("at", json!(value))),
        "timeDate" => Some(("date_variable", json!(variable(value)?))),
        "timeCycle" if cycle(value)? => {
            Some(("time_cycle", json!(value)))
        }
        _ => None,
    }
}

/// Produce only the literals the reader maps back to this exact setting.
pub(in crate::app::process) fn expression(config: &Value) -> Option<(&'static str, String)> {
    let fields = config.as_object()?;
    if fields.len() != 1 {
        return None;
    }
    let (key, value) = fields.iter().next()?;
    let (tag, text) = match key.as_str() {
        "delay_seconds" => ("timeDuration", format!("PT{}S", value.as_u64()?)),
        "time_duration" => ("timeDuration", value.as_str()?.to_owned()),
        "time_cycle" => ("timeCycle", value.as_str()?.to_owned()),
        "at" => ("timeDate", value.as_str()?.to_owned()),
        "date_variable" => ("timeDate", format!("${{{}}}", value.as_str()?)),
        _ => return None,
    };
    let (parsed, normalized) = literal(tag, &text, key == "time_duration")?;
    (parsed == key && normalized == *value).then_some((tag, text))
}

pub(super) fn read(definition: &Element, config: &mut BTreeMap<String, Value>) -> Option<()> {
    if !definition.is(BPMN, "timerEventDefinition")
        || !definition.only(&["id"])
        || !definition.quiet()
        || definition.attr("id").is_some() && definition.id().is_none()
    {
        return None;
    }
    let [expression] = definition.items.as_slice() else {
        return None;
    };
    if expression.ns != BPMN
        || !expression.only(&["id", "xsi:type", "language"])
        || !expression.leaf()
        || expression.attr("id").is_some() && expression.id().is_none()
    {
        return None;
    }
    let value = trim_legacy(&expression.text);
    if expression.attr("xsi:type") == Some("tFormalExpression") {
        // Only a valid bare literal without an explicit language is treated
        // as a literal by the owner. XPath's separate evaluator is not used.
        if expression.attr("language").is_some()
            || expression.name == "timeDate" && date(value, DateProfile::Anchor).is_none()
        {
            return None;
        }
    }
    let (key, value) = literal(
        &expression.name,
        value,
        config.contains_key("time_duration"),
    )?;
    config.insert(key.to_owned(), value);
    // XML overrides a duplicate extension key. Other keys must not add
    // a second deadline or change the execution profile.
    (config.len() == 1).then_some(())
}

/// A single intermediate wait consumes only its next firing. Compute
/// calendar intervals from the original anchor, including after a short month.
#[derive(Clone, Copy)]
struct Interval {
    months: u32,
    micros: i64,
}

impl Interval {
    fn parse(value: &str) -> Option<Self> {
        let (months, micros) = duration_parts(value)?;
        Some(Self {
            months,
            micros: micros.try_into().ok()?,
        })
    }

    fn at(self, anchor: DateTime<Utc>, index: i64) -> Option<DateTime<Utc>> {
        let months =
            u32::try_from(u64::from(self.months).checked_mul(index.unsigned_abs())?).ok()?;
        let date = if index < 0 {
            anchor.checked_sub_months(Months::new(months))?
        } else {
            anchor.checked_add_months(Months::new(months))?
        };
        let result =
            date.checked_add_signed(TimeDelta::microseconds(self.micros.checked_mul(index)?))?;
        Some(result)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::app::process) enum Deadline {
    At(DateTime<Utc>),
    Exhausted,
}

fn next_cycle(raw: &str, now: DateTime<Utc>) -> Option<Deadline> {
    firing(raw, now, 0)
}

/// Locate an occurrence directly from the original anchor. Do not iterate
/// through the preceding repetitions or allocate a schedule in advance.
pub(super) fn firing(raw: &str, now: DateTime<Utc>, ordinal: i64) -> Option<Deadline> {
    (ordinal >= 0).then_some(())?;
    cycle(raw)?.then_some(())?;
    let mut parts = raw.strip_prefix('R')?.split('/');
    let count = parts.next()?;
    let repetitions = count.parse::<i64>().ok();
    if repetitions.is_some_and(|count| ordinal >= count) {
        return Some(Deadline::Exhausted);
    }
    let first = parts.next()?;
    let Some(last) = parts.next() else {
        return Interval::parse(first)?
            .at(now, ordinal.checked_add(1)?)
            .map(Deadline::At);
    };
    let backwards = first.starts_with('P');
    let (timestamp, offset) =
        date_and_offset(if backwards { last } else { first }, DateProfile::Anchor)?;
    let anchor = DateTime::from_timestamp_micros(timestamp)?;
    let period = if backwards {
        Interval::parse(first)?
    } else if last.starts_with('P') {
        Interval::parse(last)?
    } else {
        Interval {
            months: 0,
            micros: date(last, DateProfile::Anchor)?.checked_sub(timestamp)?,
        }
    };
    // Calendar arithmetic belongs to the anchor's local day. For example,
    // midnight on March 1 can still be February 28 in UTC.
    let offset = TimeDelta::microseconds(offset);
    let local = anchor.checked_add_signed(offset)?;
    let at = |i| period.at(local, i)?.checked_sub_signed(offset);
    // A long outage must not replay all past intervals. Locate the first
    // occurrence at or after admission by bracketing its index.
    let before = |i| at(i).map_or(i < 0, |time| time < now);
    let (mut low, mut high) = if backwards {
        if anchor < now {
            return Some(Deadline::Exhausted);
        }
        let mut low = -1;
        while !before(low) {
            low = low.checked_mul(2)?;
        }
        (low, 0)
    } else {
        if anchor >= now {
            return period
                .at(local, ordinal)?
                .checked_sub_signed(offset)
                .map(Deadline::At);
        }
        let mut high = 1;
        while before(high) {
            high = high.checked_mul(2)?;
        }
        (0, high)
    };
    while high - low > 1 {
        let mid = low + (high - low) / 2;
        if before(mid) { low = mid } else { high = mid }
    }
    if let Some(count) = repetitions {
        if backwards {
            high = high.max(1 - count);
        }
    }
    let index = high.checked_add(ordinal)?;
    if backwards && index > 0 || !backwards && repetitions.is_some_and(|count| index >= count) {
        return Some(Deadline::Exhausted);
    }
    at(index).map(Deadline::At)
}

pub(in crate::app::process) fn due(
    config: &BTreeMap<String, Value>,
    data: &Value,
    now: DateTime<Utc>,
) -> Option<Deadline> {
    let (key, value) = config.first_key_value()?;
    match key.as_str() {
        "delay_seconds" => now.checked_add_signed(TimeDelta::try_seconds(value.as_i64()?)?),
        "time_duration" => Interval::parse(value.as_str()?)?.at(now, 1),
        "time_cycle" => return next_cycle(value.as_str()?, now),
        "at" => DateTime::from_timestamp_micros(timestamp(value.as_str()?)?),
        "date_variable" => {
            let item = &data[value.as_str()?];
            (item["type"] == "datetime").then_some(())?;
            DateTime::from_timestamp_micros(date(item["value"].as_str()?, DateProfile::Data)?)
        }
        _ => None,
    }
    .map(Deadline::At)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monthly_cycles_keep_the_anchor_calendar_day_across_utc_midnight() {
        let instant = |text: &str| text.parse::<DateTime<Utc>>().unwrap();
        for (cycle, after, expected) in [
            (
                "R3/2026-03-01T00:15:00+02:00/P1M",
                "2026-03-10T00:00:00Z",
                "2026-03-31T22:15:00Z",
            ),
            (
                "R3/P1M/2026-03-01T00:15:00+02:00",
                "2026-01-15T00:00:00Z",
                "2026-01-31T22:15:00Z",
            ),
            (
                "R3/2026-02-28T23:15:00-03:00/P1M",
                "2026-03-10T00:00:00Z",
                "2026-03-29T02:15:00Z",
            ),
        ] {
            assert_eq!(
                next_cycle(cycle, instant(after)),
                Some(Deadline::At(instant(expected))),
                "{cycle}"
            );
        }
    }

    #[test]
    fn editor_waits_share_literal_validation_and_the_first_elapsed_deadline() {
        let instant = |text: &str| text.parse::<DateTime<Utc>>().unwrap();
        let anchor = instant("2028-01-31T12:00:00Z");
        let values = json!({"due":{"type":"datetime","value":"2028-02-01T04:30:00+02:00"}});
        for (setting, expected) in [
            (json!({"delay_seconds":1}), "2028-01-31T12:00:01Z"),
            (
                json!({"time_duration":"P1MT0.5S"}),
                "2028-02-29T12:00:00.500Z",
            ),
            (json!({"time_cycle":"R3/PT2M"}), "2028-01-31T12:02:00Z"),
            (
                json!({"time_cycle":"R3/2028-01-01T10:00:00Z/P1M"}),
                "2028-02-01T10:00:00Z",
            ),
            (
                json!({"time_cycle":"R3/P1M/2028-04-30T00:00:00Z"}),
                "2028-02-29T00:00:00Z",
            ),
            (
                json!({"time_cycle":"R/2000-01-01T00:00:00Z/PT0.001S"}),
                "2028-01-31T12:00:00Z",
            ),
            (
                json!({"at":"2028-02-01T00:30:00-02:00"}),
                "2028-02-01T02:30:00Z",
            ),
            (json!({"date_variable":"due"}), "2028-02-01T02:30:00Z"),
        ] {
            expression(&setting).unwrap();
            let config = serde_json::from_value(setting.clone()).unwrap();
            assert_eq!(
                due(&config, &values, anchor),
                Some(Deadline::At(instant(expected))),
                "{setting}"
            );
        }
        for cycle in [
            "R0/PT1S",
            "R0/PT1H",
            "R2/2028-01-01T00:00:00Z/P1D",
            "R2/2000-01-01T00:00:00Z/P1M",
            "R/PT2S/2000-01-01T00:00:00Z",
        ] {
            assert_eq!(
                next_cycle(cycle, anchor),
                Some(Deadline::Exhausted),
                "{cycle}"
            );
        }
        for invalid in [
            json!({"delay_seconds":0}),
            json!({"date_variable":"unknown.name"}),
            json!({"time_duration":"P"}),
            json!({"time_cycle":"R/PT0S"}),
            json!({"time_duration":"PT1S","delay_seconds":2}),
        ] {
            assert!(expression(&invalid).is_none());
        }
        assert!(next_cycle("R2/2028-01-01T00:00:00Z/PT0S", anchor).is_none());
        assert!(next_cycle("R-1/PT1H", anchor).is_none());
    }

    #[test]
    fn historical_date_profiles_distinguish_anchors_deadlines_and_data_defaults() {
        let utc = date("2028-05-04T10:00:00Z", DateProfile::Anchor);
        assert!(utc.is_some());
        for alias in [
            "20280504T120000+0200",
            "2028-W18-4T12:00:00+02",
            "2028-05-04X12:00:00+01:60",
            "2028-05-04T10:00:00+00:00:00.5",
        ] {
            assert_eq!(date(alias, DateProfile::Anchor), utc, "{alias}");
            assert!(!deadline(alias), "{alias}");
        }
        for literal in [
            "2028-05-04t10:00z",
            "2028-05-04T10:00:00−00:00",
            "1710000000",
            "300000000000000.125",
            "-62135596800000.01",
        ] {
            assert!(deadline(literal), "{literal}");
            assert!(!data_datetime(literal), "{literal}");
        }
        assert!(data_datetime("2028-02-29T13:02:54.001002+05:45"));
        for literal in [
            "0000-01-01T10:00:00Z",
            "2027-02-29T10:00:00Z",
            "2028-05-04T10:00:00",
            "2028-05-04T10:00:60Z",
            "2028-05-04T10::00Z",
            "2028-05-04T23:59:59+24:00",
            "300000000000000",
        ] {
            assert!(date(literal, DateProfile::Anchor).is_none(), "{literal}");
            assert!(!deadline(literal), "{literal}");
        }
    }

    #[test]
    fn cycles_require_elapsed_time_and_keep_the_exact_historical_literal() {
        for value in [
            "R9/2028-02-29T12:15:00Z/P1M",
            "R/PT3H/2028-05-04T22:15:00+05:45",
            "R6/2028-05-04T13:00:00+02:00/2028-05-04T11:01:00Z",
            "R/2028-05-04T24Z/2028-05-05T00:00:00.000001Z",
        ] {
            assert_eq!(
                literal("timeCycle", value, false),
                Some(("time_cycle", json!(value)))
            );
        }
        for value in [
            "R/2028-05-04T12:00:00+01:00/2028-05-04T11:00:00Z",
            "R/2028-05-04T12:00:01+01:00/2028-05-04T11:00:00Z",
            "R/2028-05-04T12:00:00.0000010Z/2028-05-04T12:00:00.0000019Z",
            "R/P1M/2028-05-04T12:00:00",
            "R/2028-05-04T12:00:00Z/PT0S",
            "R/PT1S/",
        ] {
            assert!(literal("timeCycle", value, false).is_none(), "{value}");
        }
    }
}
