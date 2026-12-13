//! ISO 8601 timers accepted by the historical BPMN owner.

use super::{BPMN, Element, trim_legacy};
use chrono::{Datelike, NaiveDate, Weekday};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const DAY: u128 = 86_400_000_000;

fn duration(literal: &str) -> Option<bool> {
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
            if !(1..=6).contains(&count) {
                return None;
            }
            fraction =
                Some(remaining[1..=count].parse::<u128>().ok()? * 10_u128.pow((6 - count) as u32));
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
    (components > 0 && months <= 119_988 && micros < 1_000_000_000 * DAY)
        .then_some(months > 0 || micros > 0)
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
    Some(
        day.and_hms_micro_opt(hour, minute, second, micros)?
            .and_utc()
            .timestamp_micros()
            - offset,
    )
}

pub(super) fn data_datetime(value: &str) -> bool {
    date(value, DateProfile::Data).is_some()
}

fn deadline(value: &str) -> bool {
    if date(value, DateProfile::Deadline).is_some() {
        return true;
    }
    // Pydantic accepts Unix timestamps serialized as decimal text.
    // Its floating-point path applies the milliseconds threshold before
    // the shared integer timestamp conversion repeats that same check.
    let decimal = value.strip_prefix(['+', '-']).unwrap_or(value);
    if !decimal
        .bytes()
        .all(|byte| byte.is_ascii_digit() || byte == b'.')
    {
        return false;
    }
    value.parse::<f64>().is_ok_and(|number| {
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
        (-62_135_596_800.0..253_402_300_800.0).contains(&seconds)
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
        "timeDuration" if value.len() <= 120 => {
            duration(value)?;
            if !retain_duration
                && let Some(digits) = value.strip_prefix("PT").and_then(|s| s.strip_suffix('S'))
                && digits.len() <= 8
                && digits.bytes().all(|b| b.is_ascii_digit())
                && let Ok(seconds @ 1..=31_536_000) = digits.parse::<u32>()
            {
                return Some(("delay_seconds", json!(seconds)));
            }
            Some(("time_duration", json!(value)))
        }
        "timeDate" if deadline(value) => Some(("at", json!(value))),
        "timeDate" => Some(("date_variable", json!(variable(value)?))),
        "timeCycle" if value.chars().count() <= 256 && cycle(value)? => {
            Some(("time_cycle", json!(value)))
        }
        _ => None,
    }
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

#[cfg(test)]
mod tests {
    use super::*;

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
