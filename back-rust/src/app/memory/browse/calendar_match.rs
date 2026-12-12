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
mod tests {
    use super::*;
    use serde_json::json;

    fn instant(value: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(value).unwrap().to_utc()
    }

    #[test]
    fn active_minute_preserves_the_exact_start() {
        let start = instant("2026-09-27T09:42:53.123456789Z");
        assert_eq!(next_match(&json!({"hour":9}), start, start, chrono_tz::UTC), Some(start));
        assert_eq!(next_match(&json!({"hour":8}), start, start, chrono_tz::UTC), None);
    }

    #[test]
    fn local_minutes_include_the_end_and_honor_historical_second_offsets() {
        for (zone, anchor, from, until) in [
            (chrono_tz::UTC, json!({"month":2,"day":29}),
                "2028-02-28T23:59:39Z", "2028-02-29T00:00:00Z"),
            (chrono_tz::Europe::Paris, json!({"hour":9,"minute":0}),
                "1900-01-01T08:50:38Z", "1900-01-01T08:50:39Z"),
        ] {
            let start = instant(from);
            let end = instant(until);
            assert_eq!(next_match(&anchor, start, end, zone), Some(end));
            assert_eq!(next_match(&anchor, start, end - TimeDelta::nanoseconds(1), zone), None);
        }
    }

    #[test]
    fn gaps_skip_nonexistent_minutes_and_folds_compare_utc_instants() {
        for (zone, anchor, from, until, expected) in [
            (chrono_tz::Europe::Paris, json!({"hour":2,"minute":30}),
                "2026-03-29T00:00:00Z", "2026-03-29T22:00:00Z", None),
            (chrono_tz::Europe::Paris, json!({"hour":2,"minute":30}),
                "2026-10-25T00:45:00Z", "2026-10-25T02:00:00Z", Some("2026-10-25T01:30:00Z")),
            (chrono_tz::Australia::Lord_Howe, json!({"hour":1,"minute":40}),
                "2026-04-04T14:50:00Z", "2026-04-04T15:15:00Z", Some("2026-04-04T15:10:00Z")),
            (chrono_tz::Antarctica::Casey, json!({"minute":30}),
                "2020-03-07T14:45:00Z", "2020-03-07T17:00:00Z", Some("2020-03-07T15:30:00Z")),
        ] {
            assert_eq!(next_match(&anchor, instant(from), instant(until), zone), expected.map(instant));
        }
    }

    #[test]
    fn validates_partial_fields_without_inventing_a_match() {
        let from = instant("2027-02-28T00:00:00Z");
        let until = instant("2027-03-01T00:00:00Z");
        for invalid in [json!({}), json!({"day":null}), json!({"day":false}), json!({"day":1.0}),
            json!({"hour":24}), json!({"weekday":0}), json!({"month":2,"day":29}),
            json!({"hour":9,"timezone":"UTC"}), json!({"month":2,"day":31})] {
            assert_eq!(next_match(&invalid, from, until, chrono_tz::UTC), None, "{invalid}");
        }
        assert_eq!(next_match(&json!({"weekday":1,"hour":0,"minute":0}), from, until,
            chrono_tz::UTC), Some(until));
        assert_eq!(next_match(&json!({"hour":0}), until, from, chrono_tz::UTC), None);
        assert_eq!(next_match(&json!({"hour":0}), DateTime::<Utc>::MAX_UTC,
            DateTime::<Utc>::MAX_UTC, chrono_tz::Europe::Paris), None);
    }
}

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
