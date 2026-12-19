use super::*;
use chrono::{Datelike, NaiveTime, TimeZone};
use chrono_tz::Tz;

pub(super) async fn find(
    tx: &mut Tx<'_>,
    config: &CalendarConnection,
    query: &Query,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    events: &[Value],
) -> Result<Value, InferenceError> {
    let duration = query
        .duration_minutes
        .filter(|n| (5..=1440).contains(n))
        .ok_or(INVALID)?;
    if end <= start || end - start > TimeDelta::days(31) {
        return Err(INVALID);
    }
    let params = if config.is_native() {
        Some(
            crate::app::connection::runtime::values_for_active_account(
                tx,
                config.id,
                config.agent_id.ok_or(InferenceError::Forbidden)?,
                &config.service_code,
                true,
                None,
            )
            .await
            .map_err(storage)?
            .ok_or(InferenceError::Forbidden)?,
        )
    } else {
        None
    };
    let setting =
        |name: &str, requested: Option<&str>, default: &str| -> Result<String, InferenceError> {
            if let Some(value) = requested {
                return Ok(value.to_string());
            }
            let value = match &params {
                Some(values) => values.effective_value(name, None).map_err(|_| INVALID)?,
                None => config.setting(name).map(str::to_string),
            };
            Ok(value
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| default.into()))
        };
    let zone: Tz = setting("timezone", query.timezone_name.as_deref(), "Europe/Paris")?
        .parse()
        .map_err(|_| INVALID)?;
    let from = NaiveTime::parse_from_str(
        &setting("workday_start", query.workday_start.as_deref(), "09:00")?,
        "%H:%M",
    )
    .map_err(|_| INVALID)?;
    let to = NaiveTime::parse_from_str(
        &setting("workday_end", query.workday_end.as_deref(), "18:00")?,
        "%H:%M",
    )
    .map_err(|_| INVALID)?;
    let step = match query.step_minutes {
        Some(step) => step,
        None => setting("slot_step_minutes", None, "15")?
            .parse()
            .map_err(|_| INVALID)?,
    };
    if from >= to || !(1..=1440).contains(&step) {
        return Err(INVALID);
    }
    let mut intervals = vec![];
    for e in events {
        let parse = |name: &str| {
            e[name]
                .as_str()
                .ok_or(INVALID)?
                .parse::<DateTime<Utc>>()
                .map_err(|_| INVALID)
        };
        let pair = (parse("start")?, parse("end")?);
        if pair.0 >= pair.1 {
            return Err(INVALID);
        }
        intervals.push(pair);
    }
    intervals.sort_unstable();
    let mut merged: Vec<(DateTime<Utc>, DateTime<Utc>)> = vec![];
    for pair in intervals {
        if let Some(last) = merged.last_mut()
            && pair.0 <= last.1
        {
            last.1 = last.1.max(pair.1);
        } else {
            merged.push(pair);
        }
    }
    let limit = query.limit.unwrap_or(10).clamp(1, 50) as usize;
    let mut slots = vec![];
    let mut day = start.with_timezone(&zone).date_naive();
    while day <= end.with_timezone(&zone).date_naive() && slots.len() < limit {
        if query.include_weekends || day.weekday().num_days_from_monday() < 5 {
            let mut cursor = day.and_time(from);
            while cursor + TimeDelta::minutes(duration) <= day.and_time(to) && slots.len() < limit {
                let finish = cursor + TimeDelta::minutes(duration);
                if let Some(lower) = zone.from_local_datetime(&cursor).earliest()
                    && let Some(upper) = zone.from_local_datetime(&finish).earliest()
                    && lower >= start
                    && upper <= end
                    && upper > lower
                {
                    let i = merged.partition_point(|(s, _)| *s < upper);
                    if i == 0 || merged[i - 1].1 <= lower {
                        slots.push(json!({"start":lower.to_rfc3339(),"end":upper.to_rfc3339(),"timezone":zone.name()}));
                    }
                }
                cursor += TimeDelta::minutes(step);
            }
        }
        day = day.succ_opt().ok_or(INVALID)?;
    }
    Ok(Value::Array(slots))
}
