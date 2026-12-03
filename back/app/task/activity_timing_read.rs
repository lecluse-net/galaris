//! Durable timing evidence for the authorized Task activity batch.

use std::collections::BTreeMap;

use chrono::{DateTime, FixedOffset, SecondsFormat};
use galaris_database::{Error, PgConnection, PgRow, Row, query};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) type Clock = DateTime<FixedOffset>;

pub(super) fn clock(value: &Value) -> Option<Clock> {
    value.as_str()?.parse().ok()
}

pub(super) fn stamp(value: Clock, z: bool) -> String {
    value.to_rfc3339_opts(
        if value.timestamp_subsec_micros() == 0 {
            SecondsFormat::Secs
        } else {
            SecondsFormat::Micros
        },
        z,
    )
}

pub(super) fn time_json(value: Option<Clock>) -> Value {
    json!(value.map(|time| stamp(time, true)))
}

fn seconds(start: Clock, end: Clock) -> f64 {
    (end - start).as_seconds_f64()
}

fn elapsed(start: Option<Clock>, end: Option<Clock>) -> Option<f64> {
    let delta = seconds(start?, end?);
    (delta >= 0.0).then_some(delta)
}

#[derive(Serialize)]
pub(super) struct Interval {
    call_id: String,
    purpose: Option<String>,
    started_at: String,
    completed_at: Option<String>,
    seconds: f64,
    first_output_at: Option<String>,
    #[serde(skip)]
    pub(super) fallback: bool,
}

impl Interval {
    fn from_row(row: &PgRow) -> Result<Self, Error> {
        Ok(Self {
            call_id: row.try_get("id")?,
            purpose: row.try_get("purpose")?,
            started_at: row.try_get("started")?,
            completed_at: row.try_get("completed")?,
            seconds: row.try_get::<f64, _>("duration")?.max(0.0),
            first_output_at: row.try_get("first_output")?,
            fallback: row.try_get("fallback")?,
        })
    }

    fn start(&self) -> Clock {
        self.started_at.parse().expect("PostgreSQL call timestamp")
    }
    fn end(&self) -> Option<Clock> {
        self.completed_at.as_deref()?.parse().ok()
    }
    fn output(&self) -> Option<Clock> {
        self.first_output_at.as_deref()?.parse().ok()
    }
}

/// Keep the same useful-output seek as the partial journal index. Archived
/// calls remain physical observations; no prompts or payloads are selected.
pub(super) async fn intervals(
    connection: &mut PgConnection,
    ids: &[String],
) -> Result<BTreeMap<String, Vec<Interval>>, Error> {
    let mut result = BTreeMap::<String, Vec<Interval>>::new();
    let sql = format!("{CALLS}{FIRST_OUTPUT_JOIN} ORDER BY call.started_at, call.id");
    for row in query(&sql).bind(ids).fetch_all(connection).await? {
        result
            .entry(row.try_get("task")?)
            .or_default()
            .push(Interval::from_row(&row)?);
    }
    Ok(result)
}

const CALLS: &str = r#"
    WITH selected AS (
        SELECT task_id, id FROM public.llm_calls WHERE task_id = ANY($1::text[]::uuid[])
        UNION
        SELECT candidate.task_id, call.id FROM public.conversation_task_links AS candidate
        JOIN public.llm_calls AS call ON call.conversation_round_id = candidate.round_id
            AND call.task_id IS NULL AND call.purpose = 'conversation.task_objective'
        WHERE candidate.task_id = ANY($1::text[]::uuid[]) AND NOT EXISTS (
            SELECT 1 FROM public.conversation_task_links AS other
            WHERE other.round_id = candidate.round_id AND other.task_id <> candidate.task_id
        )
    )
    SELECT selected.task_id::text AS task,
        call.id::text, call.purpose, call.duration,
        replace(to_char(call.started_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z','Z') AS started,
        replace(to_char(call.completed_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z','Z') AS completed,
        replace(to_char(coalesce(call.first_output_at, observed.at) AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z','Z') AS first_output,
        coalesce(call.fallback_reason LIKE 'MailSubscriptionAccessError:%', false) AS fallback
    FROM selected JOIN public.llm_calls AS call ON call.id = selected.id
"#;

const FIRST_OUTPUT_JOIN: &str = r#"
    LEFT JOIN LATERAL (
        SELECT event.created_at AS at FROM public.llm_call_events AS event
        WHERE call.first_output_at IS NULL AND event.call_id = call.id AND event.created_at >= call.started_at
          AND call.purpose IN ('agent.exec','agent.synthesis','conversation.text','conversation.audio')
          AND payload ->> 'kind' = 'message' AND (
             (payload -> 'message' ->> 'type' = 'text'
              AND length(regexp_replace(payload -> 'message' ->> 'content', '[[:space:]]', '', 'g')) > 0)
             OR (payload -> 'message' ->> 'type' = 'tool'
                 AND length(btrim(payload -> 'message' ->> 'tool_name')) > 0))
        ORDER BY event.created_at LIMIT 1
    ) observed ON true
"#;

/// Read physical first-output evidence of this already-authorized Agent round.
/// A correlated Task or a trace attributed to another Agent is not a round interval.
pub(super) async fn round_execution(
    db: &mut PgConnection,
    round_id: &str,
    agent_id: i32,
) -> Result<Value, Error> {
    let sql = format!(
        r#"SELECT call.id::text, call.purpose, call.duration, false AS fallback,
         replace(to_char(call.started_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z','Z') AS started,
         replace(to_char(call.completed_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z','Z') AS completed,
         replace(to_char(coalesce(call.first_output_at, observed.at) AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z','Z') AS first_output
         FROM public.llm_calls call {FIRST_OUTPUT_JOIN}
         WHERE call.conversation_round_id=$1::text::uuid AND call.agent_id=$2 AND call.task_id IS NULL
         ORDER BY call.started_at, call.id"#,
    );
    let calls = query(&sql)
        .bind(round_id)
        .bind(agent_id)
        .fetch_all(db)
        .await?
        .iter()
        .map(Interval::from_row)
        .collect::<Result<Vec<_>, _>>()?;
    let intervals: Vec<_> = calls.iter().collect();
    let start = intervals.first().map(|call| call.start());
    let output = intervals.iter().filter_map(|call| call.output()).min();
    Ok(execution_projection(&intervals, start, output))
}

#[derive(Deserialize)]
struct Lifecycle {
    since: Clock,
    observed_since: Clock,
    enqueued_at: Option<Clock>,
    state: LifecycleState,
    phase: String,
    until: Option<Clock>,
    #[serde(default)]
    seconds: BTreeMap<String, f64>,
    #[serde(default)]
    phases: BTreeMap<String, BTreeMap<String, f64>>,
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

impl LifecycleState {
    fn as_str(&self) -> &'static str {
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

#[derive(Default, Deserialize)]
struct Admission {
    preparation_started_at: Option<Clock>,
    preparation_finished_at: Option<Clock>,
    enqueued_at: Option<Clock>,
}

pub(super) fn project(
    task_id: &str,
    label: &str,
    admission: &Value,
    claimed: &Value,
    lifecycle: &Value,
    calls: &[Interval],
    now: Clock,
) -> Value {
    let admission: Admission = serde_json::from_value(admission.clone()).unwrap_or_default();
    let lifecycle = serde_json::from_value::<Lifecycle>(lifecycle.clone())
        .ok()
        .filter(|item| {
            item.seconds
                .values()
                .chain(item.phases.values().flat_map(BTreeMap::values))
                .all(|value| value.is_finite() && *value >= 0.0)
        });
    let (mut start, mut finish) = (
        admission.preparation_started_at,
        admission.preparation_finished_at,
    );
    let enqueued = admission
        .enqueued_at
        .or_else(|| lifecycle.as_ref()?.enqueued_at);
    let first_claimed = clock(claimed);
    let admission_duration = elapsed(finish, enqueued);
    let execution: Vec<_> = calls
        .iter()
        .filter(|call| call.purpose.as_deref() != Some("conversation.task_objective"))
        .collect();
    let preparation: Vec<_> = calls
        .iter()
        .filter(|call| call.purpose.as_deref() == Some("conversation.task_objective"))
        .collect();
    let first_call = execution.first().map(|call| call.start());
    let first_output = execution.iter().filter_map(|call| call.output()).min();
    let (mut preparation_source, mut prepare_to_call) = ("observed", None);
    if start.is_none()
        && let Some(first) = preparation.first()
    {
        start = Some(first.start());
        preparation_source = "llm_calls";
        if preparation.iter().all(|call| call.end().is_some()) {
            finish = preparation.iter().filter_map(|call| call.end()).max();
            prepare_to_call = elapsed(finish, first_call);
        }
    }
    let (mut lifecycle_seconds, mut phase_seconds, mut observed_since) =
        (BTreeMap::new(), BTreeMap::new(), None);
    if let Some(lifecycle) = lifecycle {
        phase_seconds = lifecycle.phases;
        lifecycle_seconds = lifecycle.seconds;
        observed_since = Some(lifecycle.observed_since);
        let current = phase_seconds.entry(lifecycle.phase).or_default();
        let elapsed = seconds(lifecycle.since, now).max(0.0);
        let mut add = |state: &str, amount: f64| {
            *lifecycle_seconds.entry(state.to_owned()).or_default() += amount;
            if amount > 0.0 {
                *current.entry(state.to_owned()).or_default() += amount;
            }
        };
        match (lifecycle.state, lifecycle.until) {
            (LifecycleState::Finished, _) => (),
            (LifecycleState::Backoff, Some(until)) => {
                let backoff = seconds(lifecycle.since, until).max(0.0).min(elapsed);
                add("backoff", backoff);
                add("queue", elapsed - backoff);
            }
            (state, _) => add(state.as_str(), elapsed),
        }
    }
    json!({"task_id":task_id, "label":label, "preparation_started_at":time_json(start), "preparation_finished_at":time_json(finish),
        "enqueued_at":time_json(enqueued), "first_claimed_at":time_json(first_claimed), "preparation_seconds":elapsed(start,finish),
        "preparation_source":preparation_source, "preparation_to_first_call_seconds":prepare_to_call, "admission_seconds":admission_duration,
        "queue_wait_upper_bound_seconds":elapsed(enqueued,first_claimed), "claimed_to_output_seconds":elapsed(first_claimed,first_output),
        "enqueued_to_output_seconds":elapsed(enqueued,first_output), "processing_intervals":calls,
        "execution_timing":execution_projection(&execution, first_call, first_output),
        "lifecycle_seconds":lifecycle_seconds, "lifecycle_observed_since":time_json(observed_since), "phase_seconds":phase_seconds})
}

fn execution_projection(
    intervals: &[&Interval],
    start: Option<Clock>,
    output: Option<Clock>,
) -> Value {
    let total = elapsed(start, output);
    let coverage = match (start, output, total) {
        (Some(start), Some(output), Some(_)) => covered(intervals, start, output),
        _ => None,
    };
    let gap = coverage
        .zip(total)
        .map(|(covered, total)| (total - covered).max(0.0));
    json!({"first_call_at":time_json(start), "first_output_at":time_json(output),
        "first_output_seconds":total, "call_seconds_before_output":coverage, "between_calls_seconds":gap})
}

fn covered(calls: &[&Interval], start: Clock, output: Clock) -> Option<f64> {
    let mut cursor = start;
    let mut time = 0.0;
    for item in calls.iter().filter(|item| item.start() <= output) {
        let begin = item.start();
        let end = item.end().or_else(|| item.output())?;
        if end < begin {
            return None;
        }
        let end = end.min(output);
        time += seconds(begin.max(cursor), end).max(0.0);
        cursor = cursor.max(end);
    }
    Some(time)
}
