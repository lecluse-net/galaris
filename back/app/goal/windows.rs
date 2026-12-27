use chrono::{DateTime, Datelike, Days, NaiveDateTime, NaiveTime, Offset, TimeZone, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};

use super::commands::LockedGoal;
use crate::core::params;

const SETTINGS: &str = "goal.runtime.settings";

#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Window {
    weekdays: Vec<u8>,
    start_time: String,
    end_time: String,
}

fn clock(value: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(value.trim(), "%H:%M").ok()
}

impl Window {
    fn valid(&self) -> bool {
        let Some((start, end)) = clock(&self.start_time).zip(clock(&self.end_time)) else {
            return false;
        };
        !self.weekdays.is_empty()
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
    (!enabled || !windows.is_empty()) && windows.iter().all(Window::valid)
}

fn open(enabled: bool, windows: &[Window], now: DateTime<Utc>, zone: Tz) -> bool {
    valid(enabled, windows) && (!enabled || windows.iter().any(|window| window.contains(now, zone)))
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Runtime {
    globally_paused: bool,
    goals_paused: Option<bool>,
    self_learning_paused: Option<bool>,
    schedule_enabled: bool,
    schedule: Vec<Window>,
}

async fn runtime(tx: &mut sqlx::PgConnection) -> Result<Option<Runtime>, sqlx::Error> {
    let value = params::lock_stored_value(tx, SETTINGS).await?;
    Ok(value.and_then(|raw| serde_json::from_str(&raw).ok()))
}

pub(super) async fn paused(tx: &mut Transaction<'_, Postgres>) -> Result<bool, sqlx::Error> {
    group_paused(tx, false).await
}

pub(super) async fn group_paused(
    tx: &mut Transaction<'_, Postgres>,
    review: bool,
) -> Result<bool, sqlx::Error> {
    Ok(runtime(tx).await?.is_none_or(|runtime| {
        let paused = if review {
            runtime.self_learning_paused
        } else {
            runtime.goals_paused
        };
        paused.unwrap_or(runtime.globally_paused)
    }))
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
    let paused = if goal.is_weekly_retrospective {
        runtime.self_learning_paused
    } else {
        runtime.goals_paused
    };
    Ok(!paused.unwrap_or(runtime.globally_paused)
        && open(runtime.schedule_enabled, &runtime.schedule, now, zone)
        && open(goal.schedule_enabled, &goal.schedule.0, now, zone))
}

// Reading a legacy or missing configuration mirrors Python's display defaults.
// Admission still requires a persisted, decodable configuration.
pub(super) async fn settings(tx: &mut sqlx::PgConnection) -> Result<Runtime, sqlx::Error> {
    Ok(display(runtime(tx).await?))
}

fn display(stored: Option<Runtime>) -> Runtime {
    let mut config = stored
        .filter(|value| valid(value.schedule_enabled, &value.schedule))
        .unwrap_or_default();
    for window in &mut config.schedule {
        window.weekdays.sort_unstable();
        window.weekdays.dedup();
    }
    config
}

type Interval = (DateTime<Utc>, DateTime<Utc>);

fn intervals(
    enabled: bool,
    windows: &[Window],
    reference: DateTime<Utc>,
    zone: Tz,
    days: u64,
) -> Vec<Interval> {
    let today = reference.with_timezone(&zone).date_naive();
    if !enabled {
        return today
            .checked_add_days(Days::new(days))
            .and_then(|date| at_wall(zone, date.and_time(NaiveTime::MIN)))
            .map(|end| vec![(reference, end)])
            .unwrap_or_default();
    }
    let mut result = Vec::new();
    for date in today
        .checked_sub_days(Days::new(1))
        .into_iter()
        .chain((0..days).filter_map(|offset| today.checked_add_days(Days::new(offset))))
    {
        for window in windows {
            if !window
                .weekdays
                .contains(&(date.weekday().num_days_from_monday() as u8))
            {
                continue;
            }
            let Some((start, end)) = clock(&window.start_time).zip(clock(&window.end_time)) else {
                continue;
            };
            let Some(stop) = date.checked_add_days(Days::new(u64::from(end < start))) else {
                continue;
            };
            if let Some(pair) =
                at_wall(zone, date.and_time(start)).zip(at_wall(zone, stop.and_time(end)))
            {
                result.push(pair);
            }
        }
    }
    result.sort_unstable();
    result
}

impl Runtime {
    pub(super) fn status(
        &self,
        include_schedule: bool,
        now: DateTime<Utc>,
        zone: Tz,
    ) -> serde_json::Value {
        let goals = self.goals_paused.unwrap_or(self.globally_paused);
        let learning = self.self_learning_paused.unwrap_or(self.globally_paused);
        let paused = goals && learning;
        let active = !paused && open(self.schedule_enabled, &self.schedule, now, zone);
        let (reason, next) = if paused {
            (Some("GLOBAL_PAUSE"), None)
        } else if active {
            (None, None)
        } else {
            let next = intervals(true, &self.schedule, now, zone, 8)
                .into_iter()
                .map(|(start, _)| start)
                .find(|start| *start > now);
            (Some("OUTSIDE_SCHEDULE"), next)
        };
        let mut result = serde_json::json!({
            "globally_paused":paused, "goals_paused":goals, "self_learning_paused":learning,
            "schedule_enabled":self.schedule_enabled, "timezone":zone.name(), "is_active":active,
            "inactive_reason":reason, "next_active_at":next
        });
        if include_schedule {
            result["schedule"] = serde_json::json!(self.schedule);
        }
        result
    }

    pub(super) fn projection(
        &self,
        row: &Projection,
        now: DateTime<Utc>,
        zone: Tz,
    ) -> Option<DateTime<Utc>> {
        let paused = if row.is_weekly_retrospective {
            self.self_learning_paused
        } else {
            self.goals_paused
        };
        if paused.unwrap_or(self.globally_paused) {
            return None;
        }
        if row.manual_run_requested_at.is_some() {
            return row.manual_run_requested_at;
        }
        let eligible = row.next_cycle_at?;
        if !self.schedule_enabled && !row.schedule_enabled {
            return Some(eligible);
        }
        let windows: Vec<Window> = serde_json::from_value(row.schedule.clone()).ok()?;
        if !valid(row.schedule_enabled, &windows) {
            return None;
        }
        // Two weeks cover a local opening skipped during spring daylight saving.
        let reference = eligible.max(now);
        let common = intervals(self.schedule_enabled, &self.schedule, reference, zone, 15);
        let own = intervals(row.schedule_enabled, &windows, reference, zone, 15);
        let (mut i, mut j) = (0, 0);
        while let (Some(&(a, b)), Some(&(c, d))) = (common.get(i), own.get(j)) {
            let start = reference.max(a).max(c);
            if start < b.min(d) {
                return Some(start);
            }
            if b <= d {
                i += 1;
            } else {
                j += 1;
            }
        }
        None
    }
}

#[derive(sqlx::FromRow)]
pub(super) struct Projection {
    pub(super) node: serde_json::Value,
    schedule: serde_json::Value,
    schedule_enabled: bool,
    next_cycle_at: Option<DateTime<Utc>>,
    pub(super) manual_run_requested_at: Option<DateTime<Utc>>,
    is_weekly_retrospective: bool,
}

pub(super) async fn update(
    db: &mut sqlx::PgConnection,
    input: serde_json::Value,
) -> Result<Runtime, crate::core::http::ApiError> {
    use crate::core::http::ApiError;
    use axum::http::StatusCode;
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid Goal settings");
    let patch = input.as_object().ok_or_else(invalid)?;
    if patch.is_empty()
        || patch.iter().any(|(key, value)| match key.as_str() {
            "globally_paused" | "goals_paused" | "self_learning_paused" | "schedule_enabled" => {
                !value.is_boolean()
            }
            "schedule" => !value.is_array(),
            _ => true,
        })
    {
        return Err(invalid());
    }
    // Serialize partial updates before reading any state, including legacy global pauses.
    let (stored, _) = params::lock_for_update(db, SETTINGS)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Goal runtime settings are not initialized",
            )
        })?;
    let mut current = display(stored.as_deref().and_then(|raw| serde_json::from_str(raw).ok()));
    let both = input["globally_paused"].as_bool();
    let goals = input["goals_paused"]
        .as_bool()
        .or(both)
        .or(current.goals_paused)
        .unwrap_or(current.globally_paused);
    let learning = input["self_learning_paused"]
        .as_bool()
        .or(both)
        .or(current.self_learning_paused)
        .unwrap_or(current.globally_paused);
    current.goals_paused = Some(goals);
    current.self_learning_paused = Some(learning);
    current.globally_paused = goals && learning;
    if let Some(enabled) = input["schedule_enabled"].as_bool() {
        current.schedule_enabled = enabled;
    }
    if let Some(raw) = patch.get("schedule") {
        current.schedule = serde_json::from_value(raw.clone()).map_err(|_| invalid())?;
    }
    if !valid(current.schedule_enabled, &current.schedule) {
        return Err(invalid());
    }
    for window in &mut current.schedule {
        window.weekdays.sort_unstable();
        window.weekdays.dedup();
    }
    let data = serde_json::json!({
        "globally_paused":current.globally_paused, "goals_paused":goals,
        "self_learning_paused":learning,"schedule_enabled":current.schedule_enabled,
        "schedule":current.schedule
    });
    if stored.as_deref().and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok()).as_ref() == Some(&data) {
        return Ok(current);
    }
    params::save_locked(db, SETTINGS, Some(&data.to_string()), None).await?;
    crate::core::websocket::notify(db, "goal_settings.update", None, serde_json::json!({})).await?;
    Ok(current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn many_windows_and_duplicate_days_keep_the_last_opening() {
        assert_eq!(clock("9:30"), clock("09:30"));
        assert!(clock("24:61").is_none());
        let mut schedules = vec![
            Window {
                weekdays: vec![0; 8],
                start_time: "01:00".to_owned(),
                end_time: "02:00".to_owned()
            };
            50
        ];
        schedules.push(Window {
            weekdays: vec![1],
            start_time: "13:00".to_owned(),
            end_time: "14:00".to_owned(),
        });
        let at = "2026-03-03T13:30:00Z".parse().unwrap();
        assert!(open(true, &schedules, at, chrono_tz::UTC));
    }

    #[test]
    fn tree_intersects_overnight_windows_and_honours_independent_pauses() {
        let config: Runtime = serde_json::from_value(json!({
            "globally_paused":true, "goals_paused":false, "schedule_enabled":true,
            "schedule":[{"weekdays":[0],"start_time":"22:00","end_time":"03:00"}]
        }))
        .unwrap();
        let now = "2026-01-05T20:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let zone = chrono_tz::Europe::Paris;
        let status = config.status(false, now, zone);
        assert_eq!(status["inactive_reason"], "OUTSIDE_SCHEDULE");
        assert_eq!(status["next_active_at"], "2026-01-05T21:00:00Z");
        let mut row = Projection {
            node: json!({}),
            schedule: json!([{"weekdays":[1],"start_time":"01:00","end_time":"04:00"}]),
            schedule_enabled: true,
            next_cycle_at: Some(now),
            manual_run_requested_at: None,
            is_weekly_retrospective: false,
        };
        let next = config.projection(&row, now, zone).unwrap();
        assert_eq!(json!(next), "2026-01-06T00:00:00Z");
        assert_eq!(config.status(true, next, zone)["is_active"], true);
        row.manual_run_requested_at = Some(now);
        assert_eq!(config.projection(&row, now, zone), Some(now));
        row.is_weekly_retrospective = true;
        assert_eq!(config.projection(&row, now, zone), None);
    }
}
