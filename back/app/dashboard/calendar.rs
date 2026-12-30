use chrono::{DateTime, Datelike, Days, Months, NaiveDate, Offset, TimeZone, Utc};
use chrono_tz::Tz;
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

pub(super) struct Month {
    pub selected: String,
    pub current: String,
    pub timezone: Tz,
    pub previous_start: DateTime<Utc>,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
}

#[derive(Debug)]
pub(super) enum InvalidMonth {
    Format,
    Year(i32),
    Overflow,
}

pub(super) fn configured_timezone() -> Tz {
    std::env::var("TZ")
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(chrono_tz::UTC)
}

fn midnight(day: NaiveDate, zone: Tz) -> Option<DateTime<Utc>> {
    let local = day.and_hms_opt(0, 0, 0)?;
    if let Some(instant) = zone.from_local_datetime(&local).earliest() {
        return Some(instant.to_utc());
    }
    // Like ZoneInfo's fold=0, use the offset preceding a gap at midnight.
    let preceding = day.checked_sub_days(Days::new(1))?.and_hms_opt(0, 0, 0)?;
    let preceding_offset = zone.offset_from_local_datetime(&preceding).latest()?.fix();
    local
        .and_utc()
        .checked_sub_signed(chrono::TimeDelta::seconds(i64::from(
            preceding_offset.local_minus_utc(),
        )))
}

fn decimal_digit(character: char) -> Option<i32> {
    if let Some(value) = character.to_digit(10) {
        return Some(value as i32);
    }
    if character.general_category() != GeneralCategory::DecimalNumber {
        return None;
    }
    // Unicode Nd sets are ordered runs of ten, including adjacent math styles.
    let mut first = character as u32;
    while char::from_u32(first - 1)
        .is_some_and(|previous| previous.general_category() == GeneralCategory::DecimalNumber)
    {
        first -= 1;
    }
    Some(((character as u32 - first) % 10) as i32)
}

fn reporting_midnight(day: NaiveDate, zone: Tz) -> Result<DateTime<Utc>, InvalidMonth> {
    let instant = midnight(day, zone).ok_or(InvalidMonth::Overflow)?;
    if !(1..=9999).contains(&instant.year()) {
        return Err(InvalidMonth::Overflow);
    }
    Ok(instant)
}

impl Month {
    pub fn parse(
        selected: Option<&str>,
        timezone: Tz,
        now: DateTime<Utc>,
    ) -> Result<Self, InvalidMonth> {
        let current = now.with_timezone(&timezone).format("%Y-%m").to_string();
        let selected = selected.unwrap_or(&current);
        let (year, month) = selected.split_once('-').ok_or(InvalidMonth::Format)?;
        let mut digits = year.chars();
        let mut year = 0;
        for _ in 0..4 {
            year = year * 10
                + digits
                    .next()
                    .and_then(decimal_digit)
                    .ok_or(InvalidMonth::Format)?;
        }
        let bytes = month.as_bytes();
        if digits.next().is_some() || !matches!(bytes, [b'0', b'1'..=b'9'] | [b'1', b'0'..=b'2']) {
            return Err(InvalidMonth::Format);
        }
        if year < 1 {
            return Err(InvalidMonth::Year(0));
        }
        let month = u32::from(bytes[0] - b'0') * 10 + u32::from(bytes[1] - b'0');
        let day = NaiveDate::from_ymd_opt(year, month, 1).ok_or(InvalidMonth::Format)?;
        let next = day
            .checked_add_months(Months::new(1))
            .ok_or(InvalidMonth::Overflow)?;
        if next.year() > 9999 {
            return Err(InvalidMonth::Year(next.year()));
        }
        let start = reporting_midnight(day, timezone)?;
        let end = reporting_midnight(next, timezone)?;
        let previous = day
            .checked_sub_months(Months::new(1))
            .ok_or(InvalidMonth::Overflow)?;
        if previous.year() < 1 {
            return Err(InvalidMonth::Year(0));
        }
        Ok(Self {
            selected: selected.to_owned(),
            current,
            timezone,
            previous_start: reporting_midnight(previous, timezone)?,
            start,
            end,
        })
    }
}

#[cfg(test)]
#[path = "tests/calendar/mod.rs"]
mod tests;
