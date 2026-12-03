//! Preserve the Task lifecycle observation made by the checkpoint writer.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

type Totals = BTreeMap<String, f64>;

#[derive(Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Finished,
    Processing,
    UserPause,
    ExternalWait,
    Backoff,
    Queue,
}

impl State {
    fn key(self) -> &'static str {
        match self {
            Self::Finished => "finished",
            Self::Processing => "processing",
            Self::UserPause => "user_pause",
            Self::ExternalWait => "external_wait",
            Self::Backoff => "backoff",
            Self::Queue => "queue",
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Timing {
    since: DateTime<Utc>,
    observed_since: DateTime<Utc>,
    enqueued_at: Option<DateTime<Utc>>,
    state: State,
    phase: String,
    until: Option<DateTime<Utc>>,
    #[serde(default)]
    seconds: Totals,
    #[serde(default)]
    phases: BTreeMap<String, Totals>,
}

fn elapsed(start: DateTime<Utc>, end: DateTime<Utc>) -> f64 {
    (end - start).as_seconds_f64().max(0.0)
}

pub(super) fn observe(
    previous: Option<Value>,
    phase: &str,
    leased: bool,
    paused: bool,
    user_pause: bool,
    next_attempt: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<Value> {
    // The existing observer does not add timings to historical tasks during
    // a trace-only update if no lifecycle field has changed.
    let raw = previous.filter(|value| !value.is_null())?;
    transition(
        Some(raw),
        phase,
        leased,
        paused,
        user_pause,
        next_attempt,
        now,
    )
}

pub(super) fn transition(
    previous: Option<Value>,
    phase: &str,
    leased: bool,
    paused: bool,
    user_pause: bool,
    next_attempt: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<Value> {
    let previous = previous
        .and_then(|raw| serde_json::from_value::<Timing>(raw).ok())
        .filter(|timing| {
            timing
                .seconds
                .values()
                .chain(timing.phases.values().flat_map(Totals::values))
                .all(|n| n.is_finite() && *n >= 0.0)
        });
    let state = match (phase, leased, paused, user_pause) {
        ("SUCCESS" | "ERROR", _, _, _) => State::Finished,
        (_, true, _, _) => State::Processing,
        (_, _, true, true) => State::UserPause,
        (_, _, true, false) => State::ExternalWait,
        _ if next_attempt.is_some_and(|time| time > now) => State::Backoff,
        _ => State::Queue,
    };
    let until = (state == State::Backoff).then_some(next_attempt).flatten();
    if previous
        .as_ref()
        .is_some_and(|prior| prior.state == state && prior.phase == phase && prior.until == until)
    {
        return None;
    }
    let mut next = Timing {
        since: now,
        observed_since: now,
        enqueued_at: None,
        state,
        phase: phase.into(),
        until,
        seconds: Totals::new(),
        phases: BTreeMap::new(),
    };
    if let Some(prior) = previous {
        next.observed_since = prior.observed_since;
        next.enqueued_at = prior.enqueued_at;
        next.seconds = prior.seconds;
        next.phases = prior.phases;
        let duration = elapsed(prior.since, now);
        let mut add = |state: State, seconds: f64| {
            *next.seconds.entry(state.key().into()).or_default() += seconds;
            if seconds > 0.0 {
                *next
                    .phases
                    .entry(prior.phase.clone())
                    .or_default()
                    .entry(state.key().into())
                    .or_default() += seconds;
            }
        };
        match (prior.state, prior.until) {
            (State::Finished, _) => {}
            (State::Backoff, Some(until)) => {
                let backoff = duration.min(elapsed(prior.since, until));
                add(State::Backoff, backoff);
                add(State::Queue, duration - backoff);
            }
            (state, _) => add(state, duration),
        }
    }
    serde_json::to_value(next).ok()
}

pub(super) fn is_user_pause(value: &Value) -> bool {
    match value {
        Value::Array(values) => values.iter().any(|reason| reason == "user"),
        Value::Object(reasons) => reasons.contains_key("user"),
        Value::String(reasons) => reasons.contains("user"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn checkpoint_observes_expired_backoff_without_resetting_timings() {
        let until = "2026-01-01T10:00:02Z".parse().ok();
        let previous = json!({
            "since": "2026-01-01T10:00:00Z", "observed_since": "2026-01-01T09:00:00Z",
            "enqueued_at": "2026-01-01T09:00:04Z", "phase": "DISPATCH",
            "until": "2026-01-01T10:00:02Z", "state": "backoff",
            "seconds": {"queue": 4.0}, "phases": {"CREATE": {"queue": 4.0}}
        });
        let now = "2026-01-01T10:00:05Z".parse().unwrap();
        let next = observe(Some(previous), "DISPATCH", false, false, false, until, now).unwrap();
        assert_eq!(next["state"], "queue");
        assert_eq!(next["seconds"], json!({ "queue": 7.0, "backoff": 2.0 }));
        assert_eq!(
            next["phases"]["DISPATCH"],
            json!({ "queue": 3.0, "backoff": 2.0 })
        );
        assert_eq!(next["enqueued_at"], "2026-01-01T09:00:04Z");
        assert!(observe(Some(next), "DISPATCH", false, false, false, until, now).is_none());
    }
}
