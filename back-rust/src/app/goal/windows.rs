use chrono::{DateTime, Datelike, Days, NaiveDateTime, NaiveTime, Offset, TimeZone, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};

use super::commands::LockedGoal;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Window {
    weekdays: Vec<u8>,
    start_time: String,
    end_time: String,
}

fn clock(value: &str) -> Option<NaiveTime> {
    if value.len() != 5 {
        return None;
    }
    NaiveTime::parse_from_str(value, "%H:%M").ok()
}

impl Window {
    fn valid(&self) -> bool {
        let Some((start, end)) = clock(&self.start_time).zip(clock(&self.end_time)) else {
            return false;
        };
        (1..=7).contains(&self.weekdays.len())
            && self.weekdays.iter().all(|day| *day < 7)
            && start != end
    }

    fn contains(&self, now: DateTime<Utc>, zone: Tz) -> bool {
        let Some((start, end)) = clock(&self.start_time).zip(clock(&self.end_time)) else {
            return false;
        };
        let today = now.with_timezone(&zone).date_naive();
        [today.checked_sub_days(Days::new(1)), Some(today)]
            .into_iter()
            .flatten()
            .any(|date| {
                if !self
                    .weekdays
                    .contains(&(date.weekday().num_days_from_monday() as u8))
                {
                    return false;
                }
                let Some(end_date) = date.checked_add_days(Days::new(u64::from(end < start)))
                else {
                    return false;
                };
                at_wall(zone, date.and_time(start))
                    .zip(at_wall(zone, end_date.and_time(end)))
                    .is_some_and(|(start, end)| start <= now && now < end)
            })
    }
}

// Match ZoneInfo's default first fold and pre-transition offset at a gap.
fn at_wall(zone: Tz, wall: NaiveDateTime) -> Option<DateTime<Utc>> {
    if let Some(first) = zone.from_local_datetime(&wall).earliest() {
        return Some(first.to_utc());
    }
    zone.from_local_datetime(&wall.checked_sub_days(Days::new(2))?)
        .earliest()?
        .offset()
        .fix()
        .from_local_datetime(&wall)
        .single()
        .map(|value| value.to_utc())
}

pub(super) fn valid(enabled: bool, windows: &[Window]) -> bool {
    windows.len() <= 50 && (!enabled || !windows.is_empty()) && windows.iter().all(Window::valid)
}

fn open(enabled: bool, windows: &[Window], now: DateTime<Utc>, zone: Tz) -> bool {
    valid(enabled, windows) && (!enabled || windows.iter().any(|window| window.contains(now, zone)))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Runtime {
    globally_paused: bool,
    goals_paused: Option<bool>,
    schedule_enabled: bool,
    schedule: Vec<Window>,
}

async fn runtime(tx: &mut Transaction<'_, Postgres>) -> Result<Option<Runtime>, sqlx::Error> {
    let value = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name='goal.runtime.settings' FOR SHARE",
    )
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    Ok(value.and_then(|raw| serde_json::from_str(&raw).ok()))
}

pub(super) async fn paused(tx: &mut Transaction<'_, Postgres>) -> Result<bool, sqlx::Error> {
    Ok(runtime(tx)
        .await?
        .is_none_or(|runtime| runtime.goals_paused.unwrap_or(runtime.globally_paused)))
}

pub(super) async fn allowed(
    tx: &mut Transaction<'_, Postgres>,
    goal: &LockedGoal,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let Some(runtime) = runtime(tx).await? else {
        return Ok(false);
    };
    let zone = super::retrospective::timezone();
    Ok(!runtime.goals_paused.unwrap_or(runtime.globally_paused)
        && open(runtime.schedule_enabled, &runtime.schedule, now, zone)
        && open(goal.schedule_enabled, &goal.schedule.0, now, zone))
}
