use chrono::{
    DateTime, Datelike, Days, FixedOffset, LocalResult, NaiveDate, SecondsFormat, TimeZone, Utc,
};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "UPPERCASE")]
enum Frequency {
    #[default]
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Cadence {
    start_at: DateTime<FixedOffset>,
    pub(super) timezone: String,
    #[serde(default)]
    frequency: Frequency,
    #[serde(default = "one")]
    interval: u16,
    #[serde(default = "sixty")]
    pub(super) max_lateness_minutes: u16,
}

fn one() -> u16 {
    1
}
fn sixty() -> u16 {
    60
}

impl Cadence {
    pub(super) fn valid(&self) -> bool {
        self.timezone.len() <= 100
            && self.timezone.parse::<Tz>().is_ok()
            && (1..=365).contains(&self.interval)
            && self.max_lateness_minutes <= 10_080
            && (1..=9999).contains(&self.start_at.year())
    }

    /// One calendar period in the plan's local time, including manual reviews.
    pub(super) fn period_start(&self, end: DateTime<Utc>) -> Option<DateTime<Utc>> {
        if !self.valid() {
            return None;
        }
        let zone: Tz = self.timezone.parse().ok()?;
        let wall = end.with_timezone(&zone).naive_local();
        let n = u32::from(self.interval);
        let start = match self.frequency {
            Frequency::Daily => wall.checked_sub_days(Days::new(u64::from(n))),
            Frequency::Weekly => wall.checked_sub_days(Days::new(7 * u64::from(n))),
            Frequency::Monthly => wall.checked_sub_months(chrono::Months::new(n)),
            Frequency::Yearly => wall.checked_sub_months(chrono::Months::new(12 * n)),
        }?;
        // A spring-forward gap has no local instant. Move to the first valid minute.
        (0..=180).find_map(|minutes| {
            let at = start.checked_add_signed(chrono::TimeDelta::minutes(minutes))?;
            zone.from_local_datetime(&at)
                .earliest()
                .map(|time| time.to_utc())
        })
    }

    pub(super) fn next(&self, lower: DateTime<Utc>, inclusive: bool) -> Option<DateTime<Utc>> {
        if !self.valid() {
            return None;
        }
        let zone: Tz = self.timezone.parse().ok()?;
        let local = lower.with_timezone(&zone);
        let anchor = self.start_at.with_timezone(&zone);
        let wall = anchor.naive_local();
        let first = zone.from_local_datetime(&wall).earliest()?;
        let second_fold = first != anchor;
        let interval = i64::from(self.interval);
        let days = interval
            * if self.frequency == Frequency::Weekly {
                7
            } else {
                1
            };
        let months = interval
            * if self.frequency == Frequency::Yearly {
                12
            } else {
                1
            };
        let ordinal = |date: NaiveDate| i64::from(date.year()) * 12 + i64::from(date.month0());
        let by_day = matches!(self.frequency, Frequency::Daily | Frequency::Weekly);
        let index = if by_day {
            (local.date_naive() - anchor.date_naive()).num_days() / days
        } else {
            (ordinal(local.date_naive()) - ordinal(anchor.date_naive())) / months
        }
        .max(0);
        for step in index..index + 500 {
            let date = if by_day {
                anchor
                    .date_naive()
                    .checked_add_days(Days::new(u64::try_from(step * days).ok()?))?
            } else {
                let month = ordinal(anchor.date_naive()) + step * months;
                let year = i32::try_from(month.div_euclid(12)).ok()?;
                if year > 9999 {
                    return None;
                }
                let Some(date) = NaiveDate::from_ymd_opt(
                    year,
                    u32::try_from(month.rem_euclid(12) + 1).ok()?,
                    anchor.day(),
                ) else {
                    continue;
                };
                date
            };
            if date.year() > 9999 {
                return None;
            }
            let instant = match zone.from_local_datetime(&date.and_time(wall.time())) {
                LocalResult::Single(at) => at,
                LocalResult::Ambiguous(first, second) => {
                    if second_fold {
                        second
                    } else {
                        first
                    }
                }
                LocalResult::None => continue,
            }
            .to_utc();
            if instant > lower || inclusive && instant == lower {
                return Some(instant);
            }
        }
        None
    }
}

pub(super) fn passage_id(plan: Uuid, at: DateTime<Utc>) -> Uuid {
    // Keep Python datetime.isoformat() byte-for-byte, including +00:00 and
    // exactly six digits when a fractional part is present.
    let precision = if at.timestamp_subsec_micros() == 0 {
        SecondsFormat::Secs
    } else {
        SecondsFormat::Micros
    };
    Uuid::new_v5(&plan, at.to_rfc3339_opts(precision, false).as_bytes())
}

#[cfg(test)]
mod tests;
