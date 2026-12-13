//! Timing evidence is read from the admission record and the physical call journal.
use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

type Instant = DateTime<Utc>;
type Totals = BTreeMap<String, f64>;

#[derive(Default, Deserialize, Serialize)]
struct Admission {
    preparation_started_at: Option<Instant>,
    preparation_finished_at: Option<Instant>,
    enqueued_at: Option<Instant>,
}

#[derive(Deserialize)]
struct Lifecycle {
    since: Instant,
    observed_since: Instant,
    enqueued_at: Option<Instant>,
    state: LifecycleState,
    phase: String,
    until: Option<Instant>,
    #[serde(default)]
    seconds: Totals,
    #[serde(default)]
    phases: BTreeMap<String, Totals>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum LifecycleState {
    Finished,
    Processing,
    UserPause,
    ExternalWait,
    Backoff,
    Queue,
}

impl Lifecycle {
    fn advance(&mut self, now: Instant) {
        let current = self.phases.entry(self.phase.clone()).or_default();
        let mut add = |state: &str, seconds| {
            if seconds > 0.0 {
                *self.seconds.entry(state.into()).or_default() += seconds;
                *current.entry(state.into()).or_default() += seconds;
            }
        };
        let elapsed = elapsed(self.since, now).unwrap_or_default();
        match self.state {
            LifecycleState::Finished => (),
            LifecycleState::Processing => add("processing", elapsed),
            LifecycleState::UserPause => add("user_pause", elapsed),
            LifecycleState::ExternalWait => add("external_wait", elapsed),
            LifecycleState::Queue => add("queue", elapsed),
            LifecycleState::Backoff => {
                let backoff = self.until.map_or(elapsed, |until| {
                    elapsed.min(elapsed_between(self.since, until))
                });
                add("backoff", backoff);
                add("queue", elapsed - backoff);
            }
        }
    }
}

fn elapsed(start: Instant, end: Instant) -> Option<f64> {
    (end >= start).then(|| (end - start).as_seconds_f64())
}

fn elapsed_between(start: Instant, end: Instant) -> f64 {
    elapsed(start, end).unwrap_or_default()
}

fn duration(start: Option<Instant>, end: Option<Instant>) -> Option<f64> {
    elapsed(start?, end?)
}

#[derive(sqlx::FromRow, Serialize)]
struct Interval {
    #[serde(skip)]
    work_id: Uuid,
    call_id: Uuid,
    purpose: Option<String>,
    started_at: Instant,
    completed_at: Option<Instant>,
    seconds: f64,
    first_output_at: Option<Instant>,
    #[serde(skip)]
    mail_fallback: bool,
}

impl Interval {
    fn preparation(&self) -> bool {
        self.purpose.as_deref() == Some("conversation.work_objective")
    }
}

#[derive(Default, Serialize)]
struct OutputTiming {
    first_call_at: Option<Instant>,
    first_output_at: Option<Instant>,
    first_output_seconds: Option<f64>,
    call_seconds_before_output: Option<f64>,
    between_calls_seconds: Option<f64>,
}

fn output_timing(calls: &[Interval]) -> OutputTiming {
    let active = || calls.iter().filter(|call| !call.preparation());
    let mut result = OutputTiming {
        first_call_at: active().map(|call| call.started_at).min(),
        first_output_at: active().filter_map(|call| call.first_output_at).min(),
        ..Default::default()
    };
    result.first_output_seconds = duration(result.first_call_at, result.first_output_at);
    if let (Some(mut cursor), Some(output), Some(total)) = (
        result.first_call_at,
        result.first_output_at,
        result.first_output_seconds,
    ) {
        let mut covered = 0.0;
        // SQL orders the calls by start time. Overlapping spans are counted once.
        for call in active().take_while(|call| call.started_at <= output) {
            let Some(end) = call
                .completed_at
                .or(call.first_output_at)
                .filter(|end| *end >= call.started_at)
            else {
                return result;
            };
            let end = end.min(output);
            covered += elapsed_between(cursor.max(call.started_at), end);
            cursor = cursor.max(end);
        }
        result.call_seconds_before_output = Some(covered);
        result.between_calls_seconds = Some((total - covered).max(0.0));
    }
    result
}

/// Input IDs come only from the scoped Work snapshot. Calls without a Work
/// reference can be attributed only to an unambiguous linked round.
async fn journal(
    db: &mut PgConnection,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<Interval>>, sqlx::Error> {
    let rows: Vec<Interval> = sqlx::query_as(
        concat!(r#"WITH linked AS (
            SELECT l.round_id,l.work_id FROM public.conversation_work_links l WHERE l.work_id=ANY($1)
              AND NOT EXISTS (SELECT FROM public.conversation_work_links other
                              WHERE other.round_id=l.round_id AND other.work_id<>l.work_id)
        ), calls AS (
            SELECT c.work_id,c.id,c.purpose,c.started_at,c.completed_at,c.duration,c.first_output_at,c.fallback_reason
            FROM public.llm_calls c WHERE c.work_id=ANY($1)
            UNION ALL
            SELECT l.work_id,c.id,c.purpose,c.started_at,c.completed_at,c.duration,c.first_output_at,c.fallback_reason
            FROM linked l JOIN public.llm_calls c ON c.conversation_round_id=l.round_id
            WHERE c.work_id IS NULL AND c.purpose='conversation.work_objective'
        )
        SELECT c.work_id,c.id AS call_id,c.purpose,c.started_at,c.completed_at,greatest(0,c.duration) AS seconds,
"#,include_str!("../llm/first_output.sql"),r#" AS first_output_at,
               coalesce(starts_with(c.fallback_reason,'MailSubscriptionAccessError:'),false) AS mail_fallback
        FROM calls c ORDER BY c.work_id,c.started_at,c.id"#),
    ).bind(ids).fetch_all(db).await?;
    let mut result: HashMap<_, Vec<_>> = HashMap::new();
    for row in rows {
        result.entry(row.work_id).or_default().push(row);
    }
    Ok(result)
}

pub(crate) async fn round_timings(
    db: &mut PgConnection,
    round: Uuid,
    agent: i32,
    calls: &[Uuid],
) -> Result<(Value, Vec<Value>), sqlx::Error> {
    let intervals:Vec<Interval>=sqlx::query_as(concat!("SELECT c.conversation_round_id AS work_id,c.id AS call_id,c.purpose,c.started_at,c.completed_at,greatest(0,c.duration) AS seconds,",
        include_str!("../llm/first_output.sql")," AS first_output_at,false AS mail_fallback FROM public.llm_calls c
         WHERE c.conversation_round_id=$1 AND c.agent_id=$2 AND c.work_id IS NULL AND c.id=ANY($3) ORDER BY c.started_at,c.id"))
         .bind(round).bind(agent).bind(calls).fetch_all(&mut *db).await?;
    let mut activity:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('work_id',w.id,'_timing',jsonb_build_object(
        'label',w.label,'admission',w.data->'_startup_timing','lifecycle',w.lifecycle_timing,'claimed',initial.data->'claimed_at'))
        FROM public.work w LEFT JOIN public.work_attempts initial ON initial.work_id=w.id AND initial.attempt_number=1
        WHERE w.agent_id=$2 AND w.deleted_at IS NULL AND w.id IN (SELECT work_id FROM public.conversation_work_links WHERE round_id=$1) ORDER BY w.id")
        .bind(round).bind(agent).fetch_all(&mut *db).await?;
    attach(db, &mut activity).await?;
    Ok((
        json!(output_timing(&intervals)),
        activity
            .into_iter()
            .map(|mut row| row["startup_timing"].take())
            .collect(),
    ))
}

pub(super) async fn attach(
    db: &mut PgConnection,
    activity: &mut [Value],
) -> Result<(), sqlx::Error> {
    let ids: Vec<Uuid> = activity
        .iter()
        .map(|row| {
            serde_json::from_value(row["work_id"].clone())
                .expect("scoped Work projection always has a UUID")
        })
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let mut calls = journal(db, &ids).await?;
    let now = Utc::now();
    for (row, id) in activity.iter_mut().zip(ids) {
        let private = row
            .as_object_mut()
            .expect("activity is an object")
            .remove("_timing")
            .unwrap_or(Value::Null);
        let intervals = calls.remove(&id).unwrap_or_default();
        let mut admission: Admission =
            serde_json::from_value(private["admission"].clone()).unwrap_or_default();
        let mut lifecycle: Option<Lifecycle> =
            serde_json::from_value(private["lifecycle"].clone()).ok();
        let claimed: Option<Instant> = serde_json::from_value(private["claimed"].clone()).ok();
        let output = output_timing(&intervals);
        if admission.enqueued_at.is_none() {
            admission.enqueued_at = lifecycle.as_ref().and_then(|l| l.enqueued_at);
        }
        let observed_admission = duration(admission.preparation_finished_at, admission.enqueued_at);
        let mut source = "observed";
        let mut preparation_to_call = None;
        if admission.preparation_started_at.is_none() {
            let mut preparation = intervals.iter().filter(|c| c.preparation()).peekable();
            if let Some(first) = preparation.peek() {
                admission.preparation_started_at = Some(first.started_at);
                source = "llm_calls";
                if preparation.clone().all(|c| c.completed_at.is_some()) {
                    admission.preparation_finished_at =
                        preparation.filter_map(|c| c.completed_at).max();
                    preparation_to_call =
                        duration(admission.preparation_finished_at, output.first_call_at);
                }
            }
        }
        if let Some(lifecycle) = &mut lifecycle {
            lifecycle.advance(now);
        }
        row["startup_timing"] = json!({
            "work_id": id, "label": private["label"],
            "preparation_started_at": admission.preparation_started_at,
            "preparation_finished_at": admission.preparation_finished_at,
            "enqueued_at": admission.enqueued_at, "first_claimed_at": claimed,
            "preparation_seconds": duration(admission.preparation_started_at, admission.preparation_finished_at),
            "preparation_source": source, "preparation_to_first_call_seconds": preparation_to_call,
            "admission_seconds": observed_admission,
            "queue_wait_upper_bound_seconds": duration(admission.enqueued_at, claimed),
            "claimed_to_output_seconds": duration(claimed, output.first_output_at),
            "enqueued_to_output_seconds": duration(admission.enqueued_at, output.first_output_at),
            "execution_timing": output, "processing_intervals": intervals,
            "lifecycle_observed_since": lifecycle.as_ref().map(|l| l.observed_since),
            "lifecycle_seconds": lifecycle.as_ref().map_or_else(||json!({}), |l|json!(l.seconds)),
            "phase_seconds": lifecycle.as_ref().map_or_else(||json!({}), |l|json!(l.phases)),
        });
        if private["mail_blocked"] == true {
            row["mail_subscription_routing"] = "blocked".into();
        } else if intervals.iter().any(|c| c.mail_fallback) {
            row["mail_subscription_routing"] = "fallback".into();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_output_timing_counts_overlapping_calls_once_and_leaves_unknown_gaps_unmeasured() {
        let at = |second| Instant::from_timestamp(second, 0).unwrap();
        let call = |start, end: Option<i64>, output: Option<i64>| Interval {
            work_id: Uuid::nil(),
            call_id: Uuid::nil(),
            purpose: Some("agent.exec".into()),
            started_at: at(start),
            completed_at: end.map(at),
            seconds: 0.0,
            first_output_at: output.map(at),
            mail_fallback: false,
        };
        let mut calls = vec![
            call(1, Some(4), None),
            call(3, Some(5), None),
            call(7, Some(10), Some(9)),
        ];
        let measured = output_timing(&calls);
        assert_eq!(measured.first_output_seconds, Some(8.0));
        assert_eq!(measured.call_seconds_before_output, Some(6.0));
        assert_eq!(measured.between_calls_seconds, Some(2.0));
        calls[0].completed_at = None;
        let partial = output_timing(&calls);
        assert_eq!(partial.first_output_seconds, Some(8.0));
        assert_eq!(partial.call_seconds_before_output, None);
        assert_eq!(partial.between_calls_seconds, None);
    }
}
