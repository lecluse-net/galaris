//! First occurrence of a partial local calendar anchor in the browse window.

use chrono::{DateTime, Datelike, LocalResult, NaiveDate, TimeDelta, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Anchor {
    year: Option<i32>,
    month: Option<u32>,
    day: Option<u32>,
    weekday: Option<u32>,
    hour: Option<u32>,
    minute: Option<u32>,
}

impl Anchor {
    fn parse(value: &Value) -> Option<Self> {
        let anchor = Self::deserialize(value).ok()?;
        let parts = [anchor.month, anchor.day, anchor.weekday, anchor.hour, anchor.minute];
        let has_constraint = anchor.year.is_some() || parts.iter().any(Option::is_some);
        let bounded = parts.iter().zip([1..=12, 1..=31, 1..=7, 0..=23, 0..=59])
            .all(|(value, range)| value.is_none_or(|value| range.contains(&value)));
        (has_constraint && bounded && anchor.year.is_none_or(|year| (1..=9999).contains(&year)))
            .then_some(anchor)
    }

    fn matches_date(&self, date: NaiveDate) -> bool {
        self.year.is_none_or(|year| year == date.year())
            && self.month.is_none_or(|month| month == date.month())
            && self.day.is_none_or(|day| day == date.day())
            && self.weekday.is_none_or(|day| day == date.weekday().number_from_monday())
    }

    fn first_on_day(
        &self,
        date: NaiveDate,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        zone: Tz,
    ) -> Option<DateTime<Utc>> {
        let hours = self.hour.map_or(0..=23, |value| value..=value);
        let minutes = self.minute.map_or(0..=59, |value| value..=value);
        let mut earlier = None;
        let mut later = None;
        for hour in hours {
            for minute in minutes.clone() {
                let wall = date.and_hms_opt(hour, minute, 0)?;
                let (first, second) = match zone.from_local_datetime(&wall) {
                    LocalResult::None => continue,
                    LocalResult::Single(at) => (at, at),
                    LocalResult::Ambiguous(first, second) => (first.min(second), first.max(second)),
                };
                // A local minute in the later fold can come after a higher
                // wall time in the earlier fold. Keep the first of each fold.
                if earlier.is_none() {
                    earlier = occurrence_in_window(first.to_utc(), start, end);
                }
                if later.is_none() {
                    later = occurrence_in_window(second.to_utc(), start, end);
                }
                if let (Some(a), Some(b)) = (earlier, later) {
                    return Some(a.min(b));
                }
            }
        }
        earlier.or(later)
    }
}

fn occurrence_in_window(
    at: DateTime<Utc>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    // The occurrence covers [at, at + one minute). The search window includes
    // its end, even if a matching minute starts at precisely that instant.
    (at <= end && start - at < TimeDelta::minutes(1)).then_some(at.max(start))
}

/// Evaluate in the instance's local timezone, never by rounding UTC minutes.
pub(super) fn next_match(
    anchor: &Value,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    zone: Tz,
) -> Option<DateTime<Utc>> {
    if start > end || !(1..=9999).contains(&start.year()) || !(1..=9999).contains(&end.year()) {
        return None;
    }
    let anchor = Anchor::parse(anchor)?;
    let local_start = start.with_timezone(&zone);
    let mut date = local_start.date_naive();
    let last = end.with_timezone(&zone).date_naive();
    if !(1..=9999).contains(&date.year()) || !(1..=9999).contains(&last.year()) {
        return None;
    }
    if anchor.matches_date(date)
        && anchor.hour.is_none_or(|hour| hour == local_start.hour())
        && anchor.minute.is_none_or(|minute| minute == local_start.minute())
    {
        return Some(start);
    }
    while date <= last {
        if anchor.matches_date(date) {
            if let Some(at) = anchor.first_on_day(date, start, end, zone) {
                return Some(at);
            }
        }
        if date == last {
            break;
        }
        date = date.succ_opt()?;
    }
    None
}

#[cfg(test)]
#[path = "../tests/browse/calendar_match/mod.rs"]
mod tests;

/// The Gregorian calendar repeats every 400 years. With no fixed day, the
/// first seven days of a month already cover all weekdays.
pub(crate) fn canonical_anchor(input: &Value) -> Option<String> {
    let anchor = Anchor::parse(input)?;
    let years = anchor.year.map_or(2000..=2399, |y| y..=y);
    for year in years {
        for month in anchor.month.map_or(1..=12, |m| m..=m) {
            for day in anchor.day.map_or(1..=7, |d| d..=d) {
                if NaiveDate::from_ymd_opt(year,month,day).is_some_and(|date| anchor.matches_date(date)) {
                    return serde_json::to_string(&anchor).ok();
                }
            }
        }
    }
    None
}
