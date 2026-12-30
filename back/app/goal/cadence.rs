use chrono::{
    DateTime, Datelike, Days, FixedOffset, LocalResult, NaiveDate, Offset, SecondsFormat, TimeZone,
    Utc,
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
    interval: u64,
    #[serde(default = "sixty")]
    pub(super) max_lateness_minutes: u64,
}

fn one() -> u64 {
    1
}
fn sixty() -> u64 {
    60
}

impl Cadence {
    pub(super) fn valid(&self) -> bool {
        self.timezone.len() <= 100
            && self.timezone.parse::<Tz>().is_ok()
            && self.interval > 0
    }

    /// One calendar period in the plan's local time, including manual reviews.
    pub(super) fn period_start(&self, end: DateTime<Utc>) -> Option<DateTime<Utc>> {
        if !self.valid() {
            return None;
        }
        let zone: Tz = self.timezone.parse().ok()?;
        let local = end.with_timezone(&zone);
        let wall = local.naive_utc().checked_add_offset(local.offset().fix())?;
        let n = self.interval;
        let mut start = match self.frequency {
            Frequency::Daily => wall.checked_sub_days(Days::new(n)),
            Frequency::Weekly => wall.checked_sub_days(Days::new(n.checked_mul(7)?)),
            Frequency::Monthly => {
                wall.checked_sub_months(chrono::Months::new(u32::try_from(n).ok()?))
            }
            Frequency::Yearly => wall
                .checked_sub_months(chrono::Months::new(u32::try_from(n.checked_mul(12)?).ok()?)),
        }?;
        // A zone can skip an entire date. Advance through the actual gap.
        loop {
            if let Some(time) = zone.from_local_datetime(&start).earliest() {
                return Some(time.to_utc());
            }
            start = start.checked_add_signed(chrono::TimeDelta::minutes(1))?;
        }
    }

    pub(super) fn next(&self, lower: DateTime<Utc>, inclusive: bool) -> Option<DateTime<Utc>> {
        if !self.valid() {
            return None;
        }
        let zone: Tz = self.timezone.parse().ok()?;
        let local = lower.with_timezone(&zone);
        let anchor = self.start_at.with_timezone(&zone);
        let wall = anchor
            .naive_utc()
            .checked_add_offset(anchor.offset().fix())?;
        let local_date = local
            .naive_utc()
            .checked_add_offset(local.offset().fix())?
            .date();
        let first = zone.from_local_datetime(&wall).earliest()?;
        let second_fold = first != anchor;
        let interval = i128::from(self.interval);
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
        let ordinal = |date: NaiveDate| i128::from(date.year()) * 12 + i128::from(date.month0());
        let by_day = matches!(self.frequency, Frequency::Daily | Frequency::Weekly);
        let index = if by_day {
            i128::from((local_date - wall.date()).num_days()) / days
        } else {
            (ordinal(local_date) - ordinal(wall.date())) / months
        }
        .max(0);
        for step in index.. {
            let date = if by_day {
                wall.date()
                    .checked_add_days(Days::new(u64::try_from(step * days).ok()?))?
            } else {
                let month = ordinal(wall.date()) + step * months;
                let year = i32::try_from(month.div_euclid(12)).ok()?;
                if year > NaiveDate::MAX.year() {
                    return None;
                }
                let Some(date) = NaiveDate::from_ymd_opt(
                    year,
                    u32::try_from(month.rem_euclid(12) + 1).ok()?,
                    wall.day(),
                ) else {
                    continue;
                };
                date
            };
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
#[path = "tests/cadence/mod.rs"]
mod tests;
