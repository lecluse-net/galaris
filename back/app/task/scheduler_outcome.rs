//! Close and recover Task attempts without replaying ambiguous effects.

use std::io::{BufRead, Write};

use chrono::{DateTime, TimeDelta, Utc};
use galaris_database::{
    Connection, Error, PgConnection, Postgres, Row, Transaction, query, query_scalar,
    sanitize_jsonb,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{scheduler_storage::ask, timing};

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Deserialize)]
pub(super) struct Settlement {
    task: String,
    lease: String,
    actor: Option<i32>,
    #[serde(flatten)]
    action: Action,
    policy: RetryPolicy,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Action {
    Complete {
        phase: String,
    },
    Fail {
        phase: String,
        failure: Failure,
    },
    Cancel,
    Inline {
        error: Option<String>,
        cancelled: bool,
    },
}

#[derive(Deserialize)]
pub(super) struct Recovery {
    after: Option<String>,
    actor: Option<i32>,
    policy: RetryPolicy,
    failure: Failure,
}

#[derive(Deserialize)]
pub(super) struct Workflow {
    task: String,
    actor: Option<i32>,
    #[serde(flatten)]
    action: WorkflowAction,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum WorkflowAction {
    Suspend,
    Complete {
        result: Value,
        error: Option<String>,
    },
}

#[derive(Deserialize)]
struct Failure {
    error: String,
    detail: Value,
    harness: bool,
    degeneration: bool,
}

#[derive(Deserialize)]
struct RetryPolicy {
    max_attempts: i32,
    base: f64,
    network_max_attempts: i32,
    network_base: f64,
    network_cap: f64,
}

const NETWORK: &[&str] = &[
    "temporary failure in name resolution",
    "name or service not known",
    "dns",
    "network is unreachable",
    "connection refused",
    "connection reset",
    "connection aborted",
    "client disconnected",
    "peer closed connection",
    "incomplete chunked read",
    "deconnect",
    "server disconnected",
    "connecterror",
    "connecttimeout",
    "remoteprotocolerror",
    "readerror",
    "readtimeout",
    "pooltimeout",
    "http 502",
    "http 503",
    "http 504",
    "status_code: 502",
    "status_code: 503",
    "status_code: 504",
    "status_code: 529",
    "servers are currently overloaded",
    "overloaded_error",
    "provider_overloaded",
];

impl RetryPolicy {
    fn for_error(&self, error: &str, failures: i32) -> (i32, f64, bool) {
        let error = error.to_lowercase();
        let network = NETWORK.iter().any(|marker| error.contains(marker));
        let (limit, base, cap) = if network {
            (
                self.network_max_attempts,
                self.network_base,
                self.network_cap,
            )
        } else {
            (self.max_attempts, self.base, 300.0)
        };
        (
            limit,
            (base * 2f64.powi(failures.saturating_sub(1).max(0))).min(cap),
            network,
        )
    }
}

const LOAD: &str = "
    SELECT t.id::text AS task, t.lease_token::text AS lease, t.status::text AS phase, t.paused, t.ai,
      t.cancel_requested,
      t.data->'pause_reasons' AS pauses, t.data->>'language' AS language,
      coalesce(jsonb_typeof(t.data->'_agent_run_checkpoint') <> 'null', false) AS checkpoint,
      coalesce(jsonb_typeof(t.data->'_agent_run_identity') <> 'null', false) AS admitted,
      t.data->'workflow_operation' AS workflow, t.data->'_delivery_receipt'->>'status' AS delivery,
      t.consecutive_failures, t.feedback, t.objective, t.cost, t.lifecycle_timing,
      CASE WHEN t.status <> 'SUCCESS' THEN t.execution_result END AS result
    FROM public.tasks t WHERE t.deleted_at IS NULL AND ";
const OWNED: &str = "t.id = $1::text::uuid AND t.lease_token = $2::text::uuid";
const EXPIRED_OR_ORPHAN: &str = "
    ($1::text IS NULL OR t.id > $1::text::uuid)
    AND t.lease_owner IS DISTINCT FROM 'standalone-task/v1'
    AND (
       (t.lease_token IS NULL AND t.status = 'EXEC' AND NOT t.paused)
       OR (t.lease_token IS NOT NULL AND t.lease_expires_at <= clock_timestamp())
    )
    ORDER BY t.id LIMIT 1 FOR NO KEY UPDATE OF t SKIP LOCKED";

const LOCK_ATTEMPT: &str = "
    SELECT a.id::text, a.phase, a.status, a.finished_at IS NOT NULL AS finished,
        a.data->'base_cost' AS base_cost,
        coalesce(a.data->'inline_execution' = 'true'::jsonb, false) AS inline_execution
    FROM public.task_attempts a
    WHERE a.lease_token = $1::text::uuid AND a.task_id = $2::text::uuid
    FOR NO KEY UPDATE";

const WRITE_TASK: &str = "
    UPDATE public.tasks t SET status = $3::text::public.taskstatus,
      lease_token = NULL, lease_owner = NULL, lease_expires_at = NULL, cancel_requested = false,
      paused = CASE WHEN $4::text[] IS NULL THEN t.paused ELSE cardinality($4::text[]) > 0 END,
      data = CASE WHEN $4::text[] IS NULL THEN t.data
        WHEN cardinality($4::text[]) > 0 THEN jsonb_set(
          CASE WHEN jsonb_typeof(t.data) = 'object' THEN t.data ELSE '{}'::jsonb END,
          '{pause_reasons}', to_jsonb($4::text[]))
        ELSE nullif((CASE WHEN jsonb_typeof(t.data) = 'object'
          THEN t.data - 'pause_reasons' ELSE '{}'::jsonb END), '{}'::jsonb) END,
      consecutive_failures = coalesce($5, t.consecutive_failures), next_attempt_at = $6::text::timestamptz,
      last_error = CASE WHEN $7 THEN $8::text ELSE t.last_error END,
      feedback = coalesce($9::text, t.feedback), execution_result = coalesce($10::text::jsonb, t.execution_result),
      lifecycle_timing = coalesce($11::text::jsonb, t.lifecycle_timing),
      updated_by = coalesce($12, t.updated_by), updated_at = clock_timestamp(), revision = revision + 1
    WHERE t.id = $1::text::uuid AND t.lease_token IS NOT DISTINCT FROM $2::text::uuid
    RETURNING true";

const WRITE_ATTEMPT: &str = "
    UPDATE public.task_attempts a SET status = $2, finished_at = $3::text::timestamptz,
      retryable = coalesce($4, a.retryable), cost = coalesce($5, a.cost),
      error = CASE WHEN $6 THEN $7::text ELSE a.error END,
      data = CASE WHEN $8::text::jsonb = '{}'::jsonb THEN a.data ELSE
        (CASE WHEN jsonb_typeof(a.data) = 'object' THEN a.data ELSE '{}'::jsonb END)
        || $8::text::jsonb END
    WHERE a.id = $1::text::uuid AND a.status = 'CLAIMED' AND a.finished_at IS NULL
    RETURNING true";

struct TaskRow {
    id: String,
    lease: Option<String>,
    phase: String,
    paused: bool,
    ai: bool,
    cancel_requested: bool,
    pauses: Vec<String>,
    language: Option<String>,
    checkpoint: bool,
    admitted: bool,
    workflow: bool,
    delivery: Option<String>,
    failures: i32,
    feedback: Option<String>,
    objective: Option<String>,
    cost: f64,
    timing: Option<Value>,
    result: Option<Value>,
}

impl TaskRow {
    fn read(row: &galaris_database::PgRow) -> Result<Self, Error> {
        let pauses = row
            .try_get::<Option<Value>, _>("pauses")?
            .and_then(|value| value.as_array().cloned())
            .unwrap_or_default()
            .into_iter()
            .map(|value| {
                value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_owned)
            })
            .collect();
        let workflow =
            row.try_get::<Option<Value>, _>("workflow")?
                .is_some_and(|value| match value {
                    Value::Null => false,
                    Value::Bool(value) => value,
                    Value::String(value) => !value.is_empty(),
                    Value::Number(value) => value.as_f64() != Some(0.0),
                    Value::Array(value) => !value.is_empty(),
                    Value::Object(value) => !value.is_empty(),
                });
        Ok(Self {
            id: row.try_get("task")?,
            lease: row.try_get("lease")?,
            phase: row.try_get("phase")?,
            paused: row.try_get("paused")?,
            ai: row.try_get("ai")?,
            cancel_requested: row.try_get("cancel_requested")?,
            pauses,
            language: row.try_get("language")?,
            checkpoint: row.try_get("checkpoint")?,
            admitted: row.try_get("admitted")?,
            workflow,
            delivery: row.try_get("delivery")?,
            failures: row.try_get("consecutive_failures")?,
            feedback: row.try_get("feedback")?,
            objective: row.try_get("objective")?,
            cost: row.try_get::<Option<f64>, _>("cost")?.unwrap_or_default(),
            timing: row.try_get("lifecycle_timing")?,
            result: row
                .try_get::<Option<Value>, _>("result")?
                .filter(Value::is_object),
        })
    }

    fn has_pause(&self, wanted: &str) -> bool {
        self.pauses.iter().any(|reason| reason == wanted)
    }

    fn terminal(&self) -> bool {
        matches!(self.phase.as_str(), "SUCCESS" | "ERROR")
    }

    fn workflow_pause(&self) -> Vec<String> {
        let mut pauses = self.pauses.clone();
        if !self.has_pause("workflow_operation") {
            pauses.push("workflow_operation".into());
        }
        pauses
    }
}

#[derive(Default)]
struct AttemptChange {
    status: &'static str,
    retryable: Option<bool>,
    cost: Option<f64>,
    error: Option<Option<String>>,
    data: Option<Value>,
}

#[derive(Default)]
struct Change {
    phase: String,
    pauses: Option<Vec<String>>,
    failures: Option<i32>,
    next: Option<DateTime<Utc>>,
    error: Option<Option<String>>,
    feedback: Option<String>,
    result: Option<Value>,
    attempt: Option<AttemptChange>,
    terminal: bool,
    publish: bool,
    wake: bool,
    retry_delay: Option<f64>,
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}

fn bounded(text: &str) -> String {
    text.trim()
        .chars()
        .take(4000)
        .filter(|ch| *ch != '\0')
        .collect()
}

fn nonempty(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

fn inline_change(task: &TaskRow, error: Option<String>, cancelled: bool, cost: f64) -> Change {
    let failure = error.map(|message| bounded(&message)).and_then(nonempty);
    let clear = !task.terminal() && (cancelled || failure.is_some());
    let phase = if clear { "ERROR" } else { &task.phase };
    Change {
        phase: phase.into(),
        pauses: clear.then(Vec::new),
        failures: failure.as_ref().map(|_| task.failures.saturating_add(1)),
        error: failure.clone().map(Some),
        feedback: failure.clone(),
        attempt: Some(AttemptChange {
            status: if cancelled {
                "CANCELLED"
            } else if failure.is_some() || phase == "ERROR" {
                "ERROR"
            } else {
                "SUCCESS"
            },
            retryable: Some(false),
            error: Some(failure),
            cost: Some(cost),
            data: Some(json!({"inline_execution": true})),
        }),
        ..Default::default()
    }
}

struct PolicyPort<'a, I, O> {
    input: &'a mut I,
    output: &'a mut O,
    checkpoint_cipher: Option<&'a galaris_checkpoint::policy::JournalCipher>,
    verdict: Option<bool>,
}

impl<I: BufRead, O: Write> PolicyPort<'_, I, O> {
    fn message(&mut self, task: &TaskRow, key: &str, values: Value) -> Result<String, Error> {
        ask(
            self.input,
            self.output,
            json!({"kind": "scheduler_message", "key": key,
            "language": task.language, "values": values}),
        )?["message"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| Error::Protocol("Invalid Task settlement message".into()))
    }

    async fn resumable(&mut self, tx: &mut Tx<'_>, task: &TaskRow) -> Result<bool, Error> {
        if !task.checkpoint {
            return Ok(false);
        }
        if let Some(verdict) = self.verdict {
            return Ok(verdict);
        }
        // The row is locked. Read only on the recovery path, never as part of
        // the routine settlement of a successful attempt.
        let checkpoint: Value = query_scalar(
            "SELECT data->'_agent_run_checkpoint' FROM public.tasks WHERE id = $1::text::uuid",
        )
        .bind(&task.id)
        .fetch_one(&mut **tx)
        .await?;
        let verdict = match galaris_checkpoint::policy::assess_owned(
            &checkpoint,
            self.checkpoint_cipher,
            Some(&task.id),
        ) {
            Some(assessment) => assessment.resumable(),
            None => ask(
                self.input,
                self.output,
                json!({"kind": "checkpoint_policy", "task_id": task.id}),
            )?["resumable"]
                .as_bool()
                .ok_or_else(|| Error::Protocol("Invalid Task checkpoint verdict".into()))?,
        };
        self.verdict = Some(verdict);
        Ok(verdict)
    }

    fn from_outcome(&mut self, task: &TaskRow) -> Result<Failure, Error> {
        serde_json::from_value(ask(self.input, self.output, json!({
            "kind": "failure_from_outcome", "language": task.language, "feedback": task.feedback,
            "failure": task.result.as_ref().and_then(|value| value.get("failure")),
        }))?).map_err(|_| Error::Protocol("Invalid Task outcome error".into()))
    }
}

async fn retry_safe(
    tx: &mut Tx<'_>,
    task: &TaskRow,
    phase: &str,
    driver_requires_checkpoint: bool,
    port: &mut PolicyPort<'_, impl BufRead, impl Write>,
) -> Result<bool, Error> {
    let result = task.result.as_ref().unwrap_or(&Value::Null);
    if task.workflow
        || result["failure"]["retry"] == "never"
        || (phase == "PLAN" && task.result.is_some())
    {
        return Ok(false);
    }
    if phase != "DISPATCH" {
        return if driver_requires_checkpoint {
            port.resumable(tx, task).await
        } else {
            Ok(true)
        };
    }
    if task.delivery.as_deref() == Some("started") {
        return Ok(false);
    }
    if driver_requires_checkpoint || task.checkpoint || result["failure"]["retry"] == "reconcile" {
        return port.resumable(tx, task).await;
    }
    if task.admitted {
        return Ok(false);
    }
    Ok(!result["tools_used"].as_array().is_some_and(|tools| {
        tools.iter().any(|tool| {
            !matches!(
                text(tool),
                "approval" | "budget_guard" | "final_result" | "thinking"
            )
        })
    }))
}

fn finalize(
    task: &TaskRow,
    cost: f64,
    port: &mut PolicyPort<'_, impl BufRead, impl Write>,
) -> Result<Change, Error> {
    let mut result = Change {
        phase: task.phase.clone(),
        failures: Some(0),
        terminal: task.phase == "ERROR",
        ..Default::default()
    };
    let mut attempt = AttemptChange {
        cost: Some(cost),
        ..Default::default()
    };
    if task.phase == "ERROR" {
        attempt.status = "ERROR";
        if let Some(failed) = task
            .result
            .as_ref()
            .filter(|value| value["success"] == false)
        {
            let detail = failed.get("failure").filter(|value| value.is_object());
            let error = detail.map_or_else(
                || text(&failed["result"]),
                |failure| text(&failure["message"]),
            );
            if let Some(error) = nonempty(bounded(error)) {
                attempt.error = Some(Some(error.clone()));
                result.error = Some(Some(error.clone()));
                if detail.is_some() {
                    result.feedback = Some(error);
                }
            }
            if let Some(failure) = detail {
                attempt.data = Some(json!({"harness_failure": failure}));
            }
        }
    } else {
        result.error = Some(None);
        if task.has_pause("approval") {
            attempt.status = "WAITING_APPROVAL";
            attempt.data = Some(json!({"pause_reasons": task.pauses}));
        } else if task.paused && (task.has_pause("await") || task.has_pause("child")) {
            attempt.status = "WAITING_CHILDREN";
            attempt.data = Some(json!({"pause_reasons": task.pauses}));
            if let Some(partial) = task.result.as_ref().filter(|value| {
                value["success"] == false && value["disposition"] != "waiting_for_children"
            }) {
                let error = match nonempty(bounded(text(&partial["result"]))) {
                    Some(error) => error,
                    None => {
                        bounded(&port.message(task, "interrupted_after_children", json!({}))?)
                    }
                };
                attempt.error = Some(Some(error));
                attempt.data.as_mut().unwrap()["partial_execution_failure"] = json!(true);
            }
        } else {
            attempt.status = "SUCCESS";
        }
    }
    result.attempt = Some(attempt);
    Ok(result)
}

async fn fail(
    tx: &mut Tx<'_>,
    task: &TaskRow,
    phase: &str,
    failure: &Failure,
    cost: f64,
    policy: &RetryPolicy,
    (now, inline): (DateTime<Utc>, bool),
    port: &mut PolicyPort<'_, impl BufRead, impl Write>,
) -> Result<Change, Error> {
    if task.phase == "SUCCESS" {
        return finalize(task, cost, port);
    }
    let failures = task.failures.saturating_add(1);
    let (maximum, delay, network) = policy.for_error(&failure.error, failures);
    let retry = !inline
        && !failure.degeneration
        && !task.has_pause("user")
        && failures < maximum
        && (!failure.harness || failure.detail["retry"] != "never")
        && retry_safe(
            tx,
            task,
            phase,
            failure.harness && failure.detail["retry"] == "reconcile",
            port,
        )
        .await?;
    let mut attempt_data = json!({"network_failure": network, "harness_failure": failure.detail});
    if failure.degeneration {
        attempt_data["reasoning_degeneration"] = json!(true);
    }
    let attempt = AttemptChange {
        status: if retry { "RETRY" } else { "ERROR" },
        retryable: Some(retry),
        cost: Some(cost),
        error: Some(Some(failure.error.clone())),
        data: Some(attempt_data),
    };
    let mut change = Change {
        phase: task.phase.clone(),
        failures: Some(failures),
        error: Some(Some(failure.error.clone())),
        attempt: Some(attempt),
        publish: true,
        ..Default::default()
    };
    if retry {
        if task.phase == "ERROR" {
            change.phase = match phase {
                "CREATE" => "CREATE",
                "PLAN" => "PLAN",
                _ => "DISPATCH",
            }
            .into();
        } else if task.phase == "EXEC" {
            change.phase = "DISPATCH".into();
        }
        change.next = Some(now + TimeDelta::microseconds((delay * 1_000_000.0).round() as i64));
        change.retry_delay = Some(delay);
    } else {
        let feedback = port.message(
            task,
            "failed_after_attempts",
            json!({"count": failures, "error": failure.error}),
        )?;
        let mut result = task
            .result
            .clone()
            .unwrap_or_else(|| json!({"prompt": task.objective.as_deref().unwrap_or("")}));
        result["success"] = json!(false);
        if failure.harness || result["failure"].is_object() {
            result["failure"] = failure.detail.clone();
        }
        if text(&result["result"]).trim().is_empty() {
            result["result"] = json!(feedback);
        }
        if matches!(
            text(&result["disposition"]),
            "waiting_for_authorization" | "waiting_for_children"
        ) {
            result["disposition"] = json!("completed");
            result["authorization_requests"] = json!([]);
        }
        change.phase = "ERROR".into();
        change.terminal = true;
        change.pauses = Some(Vec::new());
        change.feedback = Some(feedback);
        change.result = Some(result);
    }
    Ok(change)
}

pub(super) async fn clock(tx: &mut Tx<'_>) -> Result<DateTime<Utc>, Error> {
    let now: String = query_scalar(
        "SELECT to_char(clock_timestamp() AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')",
    )
    .fetch_one(&mut **tx)
    .await?;
    now.parse()
        .map_err(|_| Error::Protocol("Invalid Task settlement clock".into()))
}

async fn attempt(
    tx: &mut Tx<'_>,
    task: &TaskRow,
) -> Result<Option<galaris_database::PgRow>, Error> {
    if let Some(lease) = &task.lease {
        query(LOCK_ATTEMPT)
            .bind(lease)
            .bind(&task.id)
            .fetch_optional(&mut **tx)
            .await
    } else {
        Ok(None)
    }
}

fn is_inline(attempt: Option<&galaris_database::PgRow>) -> Result<bool, Error> {
    Ok(attempt
        .map(|row| row.try_get::<bool, _>("inline_execution"))
        .transpose()?
        .unwrap_or(false))
}

fn cost(task: &TaskRow, attempt: Option<&galaris_database::PgRow>) -> Result<f64, Error> {
    let base = attempt
        .map(|row| row.try_get::<Option<Value>, _>("base_cost"))
        .transpose()?
        .flatten()
        .and_then(|value| value.as_f64().or_else(|| value.as_str()?.parse().ok()))
        .unwrap_or(0.0);
    Ok((task.cost - base).max(0.0))
}

async fn store(
    tx: &mut Tx<'_>,
    task: TaskRow,
    attempt: Option<galaris_database::PgRow>,
    now: DateTime<Utc>,
    actor: Option<i32>,
    mut change: Change,
) -> Result<Value, Error> {
    let (paused, held) = change.pauses.as_ref().map_or_else(
        || (task.paused, task.has_pause("user")),
        |pauses| {
            (
                !pauses.is_empty(),
                pauses.iter().any(|pause| pause == "user"),
            )
        },
    );
    let timing = timing::transition(
        task.timing.clone(),
        &change.phase,
        false,
        paused,
        held,
        change.next,
        now,
    );
    if let Some(result) = &mut change.result {
        sanitize_jsonb(result);
    }
    let written = query_scalar::<_, bool>(WRITE_TASK)
        .bind(&task.id)
        .bind(&task.lease)
        .bind(&change.phase)
        .bind(change.pauses)
        .bind(change.failures)
        .bind(change.next.map(|next| next.to_rfc3339()))
        .bind(change.error.is_some())
        .bind(change.error.flatten().map(|error| error.replace('\0', "")))
        .bind(change.feedback.map(|text| text.replace('\0', "")))
        .bind(change.result.map(|value| value.to_string()))
        .bind(timing.map(|value| value.to_string()))
        .bind(actor.filter(|id| *id != 0))
        .fetch_optional(&mut **tx)
        .await?;
    if written.is_none() {
        return Err(Error::Protocol(
            "Task settlement lost its locked row".into(),
        ));
    }
    if let (Some(row), Some(attempt)) = (attempt, change.attempt)
        && row.try_get::<&str, _>("status")? == "CLAIMED"
        && !row.try_get::<bool, _>("finished")?
    {
        let mut data = attempt.data.unwrap_or_else(|| json!({}));
        sanitize_jsonb(&mut data);
        let written = query_scalar::<_, bool>(WRITE_ATTEMPT)
            .bind(row.try_get::<&str, _>("id")?)
            .bind(attempt.status)
            .bind(now.to_rfc3339())
            .bind(attempt.retryable)
            .bind(attempt.cost)
            .bind(attempt.error.is_some())
            .bind(
                attempt
                    .error
                    .flatten()
                    .map(|message| message.replace('\0', "")),
            )
            .bind(data.to_string())
            .fetch_optional(&mut **tx)
            .await?;
        if written.is_none() {
            return Err(Error::Protocol(
                "Task settlement lost its locked attempt".into(),
            ));
        }
    }
    let mut fields = vec!["lease_token", "next_attempt_at"];
    if change.phase != task.phase {
        fields.push("status");
    }
    if paused != task.paused {
        fields.push("paused");
    }
    Ok(
        json!({"task_id": task.id, "fields": fields, "terminal": change.terminal, "publish": change.publish,
        "retry_delay": change.retry_delay, "wake": change.wake}),
    )
}

/// Apply the trusted provider outcome and close its attempt in one transaction.
/// A preselected standalone Task has no Dispatcher or host effects to close.
pub(super) async fn finish_standalone(
    tx: &mut Tx<'_>,
    task_id: &str,
    lease: &str,
    requester: i32,
    result: Value,
    cost: f64,
) -> Result<bool, Error> {
    let sql = format!("{LOAD}{OWNED} AND t.status = 'EXEC' AND t.lease_expires_at > clock_timestamp()
                       AND t.lease_owner = $3 AND NOT t.paused AND NOT t.cancel_requested
                      FOR NO KEY UPDATE OF t");
    let row = query(&sql).bind(task_id).bind(lease).bind(crate::standalone_execution::WORKER)
        .fetch_optional(&mut **tx).await?;
    let Some(row) = row else { return Ok(false) };
    let task = TaskRow::read(&row)?;
    let attempt = attempt(tx, &task).await?;
    if attempt.as_ref().is_none_or(|attempt| {
        attempt.try_get::<&str, _>("status").ok() != Some("CLAIMED")
            || attempt.try_get::<bool, _>("finished").ok() != Some(false)
    }) {
        return Ok(false);
    }
    let at = clock(tx).await?;
    let successful = result["success"] == true;
    let error = (!successful).then(|| bounded(text(&result["result"])));
    let state = if successful { "SUCCESS" } else { "ERROR" };
    query("UPDATE public.tasks SET cost=cost+$2 WHERE id=$1::text::uuid")
        .bind(&task.id).bind(cost).execute(&mut **tx).await?;
    let change = Change {
        phase: state.to_owned(),
        failures: Some(i32::from(!successful)),
        error: Some(error.clone()),
        result: Some(result),
        attempt: Some(AttemptChange {
            status: state,
            retryable: Some(false),
            cost: Some(cost),
            error: Some(error),
            ..Default::default()
        }),
        terminal: true,
        ..Default::default()
    };
    store(tx, task, attempt, at, Some(requester), change).await?;
    crate::task_events::notify_update(tx, task_id).await?;
    Ok(true)
}

pub(super) struct LegacyTerminal<'a> {
    pub saved_result: &'a Value,
    pub recovered_result: Option<Value>,
    pub receipt: Value,
}

/// Store a caller-proven terminal held under the exact expired Task/attempt
/// locks. This is settlement only: the old lease is consumed, not renewed.
pub(super) async fn finish_legacy_terminal(
    tx: &mut Tx<'_>, task_id: &str, attempt_id: &str, lease: &str, requester: i32,
    terminal: LegacyTerminal<'_>,
) -> Result<bool, Error> {
    let sql = format!("{LOAD}{OWNED} AND t.status='EXEC' AND t.lease_expires_at<=clock_timestamp()
                       AND t.cost=0.0 AND NOT t.paused AND NOT t.cancel_requested
                       AND t.execution_result=$3::jsonb FOR NO KEY UPDATE OF t");
    let row = query(&sql).bind(task_id).bind(lease).bind(terminal.saved_result).fetch_optional(&mut **tx).await?;
    let Some(row) = row else { return Ok(false) };
    let task = TaskRow::read(&row)?;
    let attempt = attempt(tx, &task).await?;
    if attempt.as_ref().is_none_or(|attempt| {
        attempt.try_get::<&str, _>("id").ok() != Some(attempt_id)
            || attempt.try_get::<&str, _>("status").ok() != Some("CLAIMED")
            || attempt.try_get::<bool, _>("finished").ok() != Some(false)
    }) { return Ok(false) }
    let result = terminal.recovered_result.as_ref().unwrap_or(terminal.saved_result);
    let Some(cost) = result["cost"].as_f64().filter(|cost| cost.is_finite() && *cost >= 0.0) else {
        return Ok(false);
    };
    let at = clock(tx).await?;
    query("UPDATE public.tasks SET cost=$2 WHERE id=$1::text::uuid")
        .bind(&task.id).bind(cost).execute(&mut **tx).await?;
    let change = Change {
        phase: "SUCCESS".into(),
        failures: Some(0),
        error: Some(None),
        result: terminal.recovered_result,
        attempt: Some(AttemptChange {
            status: "SUCCESS",
            retryable: Some(false),
            cost: Some(cost),
            data: Some(json!({"standalone_legacy_terminal": terminal.receipt})),
            ..Default::default()
        }),
        terminal: true,
        ..Default::default()
    };
    store(tx, task, attempt, at, Some(requester), change).await?;
    crate::task_events::notify_update(tx, task_id).await?;
    Ok(true)
}

pub(super) enum StandalonePlanSettlement {
    Parked,
    Published,
    Failed { message: String, result: Value, added_cost: f64 },
}

/// Close the root lease through the same scheduler settlement as ordinary
/// Task execution. PLAN result/graph CAS runs before this wrapper, in the
/// same transaction. A parked root keeps its PLAN pause and release receipt.
pub(super) async fn finish_standalone_plan(
    tx: &mut Tx<'_>, task_id: &str, lease: &str, requester: i32, settlement: StandalonePlanSettlement,
) -> Result<bool, Error> {
    let sql = format!("{LOAD}{OWNED} AND t.lease_expires_at > clock_timestamp()
                      AND t.lease_owner = $3 AND NOT t.cancel_requested FOR NO KEY UPDATE OF t");
    let Some(row) = query(&sql).bind(task_id).bind(lease).bind(crate::standalone_execution::WORKER)
        .fetch_optional(&mut **tx).await? else { return Ok(false) };
    let task = TaskRow::read(&row)?;
    let attempt = attempt(tx, &task).await?;
    if attempt.as_ref().is_none_or(|attempt| {
        attempt.try_get::<&str, _>("status").ok() != Some("CLAIMED")
            || attempt.try_get::<bool, _>("finished").ok() != Some(false)
    }) { return Ok(false); }
    let attempt_cost = cost(&task, attempt.as_ref())?;
    let (phase, attempt_status, error, result, added_cost) = match settlement {
        StandalonePlanSettlement::Parked if task.phase == "PLAN" && task.paused && task.pauses == ["plan"] =>
            ("PLAN", "WAITING_CHILDREN", None, None, 0.0),
        StandalonePlanSettlement::Published if task.phase == "SUCCESS" && !task.paused =>
            ("SUCCESS", "SUCCESS", None, None, 0.0),
        StandalonePlanSettlement::Failed { message, result, added_cost } if task.phase == "PLAN" && !task.paused =>
            ("ERROR", "ERROR", nonempty(bounded(&message)), Some(result), added_cost),
        _ => return Ok(false),
    };
    if added_cost > 0.0 {
        query("UPDATE public.tasks SET cost=cost+$2 WHERE id=$1::text::uuid")
            .bind(task_id).bind(added_cost).execute(&mut **tx).await?;
    }
    let at = clock(tx).await?;
    let change = Change {
        phase: phase.into(), terminal: phase != "PLAN", feedback: error.clone(),
        error: Some(error.clone()), result,
        attempt: Some(AttemptChange { status: attempt_status, retryable: Some(false),
            cost: Some(attempt_cost + added_cost), error: Some(error), ..Default::default() }),
        ..Default::default()
    };
    store(tx, task, attempt, at, Some(requester), change).await?;
    crate::task_events::notify_update(tx, task_id).await?;
    Ok(true)
}

pub(super) async fn settle(
    pg: &mut PgConnection,
    request: Settlement,
    input: &mut impl BufRead,
    output: &mut impl Write,
    checkpoint_cipher: Option<&galaris_checkpoint::policy::JournalCipher>,
) -> Result<Value, Error> {
    let blocking = matches!(request.action, Action::Cancel | Action::Inline { .. });
    let sql = format!(
        "{LOAD}{OWNED} FOR NO KEY UPDATE OF t{}",
        if blocking { "" } else { " SKIP LOCKED" }
    );
    let mut tx = pg.begin().await?;
    let row = query(&sql)
        .bind(&request.task)
        .bind(&request.lease)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(row) = row else {
        tx.rollback().await?;
        return Ok(json!({"state": "closing"}));
    };
    let task = TaskRow::read(&row)?;
    let attempt = attempt(&mut tx, &task).await?;
    let cost = cost(&task, attempt.as_ref())?;
    let at = clock(&mut tx).await?;
    let inline = is_inline(attempt.as_ref())?;
    let mut port = PolicyPort {
        input,
        output,
        checkpoint_cipher,
        verdict: None,
    };
    let change = match request.action {
        Action::Complete { phase } => {
            if task.phase == "ERROR" && retry_safe(&mut tx, &task, &phase, false, &mut port).await?
            {
                let error = port.from_outcome(&task)?;
                fail(
                    &mut tx,
                    &task,
                    &phase,
                    &error,
                    cost,
                    &request.policy,
                    (at, inline),
                    &mut port,
                )
                .await?
            } else {
                finalize(&task, cost, &mut port)?
            }
        }
        Action::Fail { phase, failure } => {
            fail(
                &mut tx,
                &task,
                &phase,
                &failure,
                cost,
                &request.policy,
                (at, inline),
                &mut port,
            )
            .await?
        }
        Action::Cancel if task.phase == "SUCCESS" => finalize(&task, cost, &mut port)?,
        Action::Cancel => {
            let phase = if task.phase == "EXEC" {
                "DISPATCH"
            } else {
                &task.phase
            };
            Change {
                phase: phase.into(),
                pauses: (inline && task.workflow && phase == "DISPATCH")
                    .then(|| task.workflow_pause()),
                wake: !task.workflow
                    && !task.paused
                    && matches!(phase, "CREATE" | "DISPATCH" | "PLAN"),
                attempt: Some(AttemptChange {
                    status: "CANCELLED",
                    data: Some(json!({"local_execution_stopped": true})),
                    ..Default::default()
                }),
                ..Default::default()
            }
        }
        Action::Inline { error, cancelled } => inline_change(&task, error, cancelled, cost),
    };
    let closed = store(&mut tx, task, attempt, at, request.actor, change).await?;
    tx.commit().await?;
    Ok(json!({"state": "closing", "closed": closed}))
}

pub(super) async fn recover(
    pg: &mut PgConnection,
    request: Recovery,
    input: &mut impl BufRead,
    output: &mut impl Write,
    checkpoint_cipher: Option<&galaris_checkpoint::policy::JournalCipher>,
) -> Result<Value, Error> {
    let mut tx = pg.begin().await?;
    let row = query(&format!("{LOAD}{EXPIRED_OR_ORPHAN}"))
        .bind(request.after)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(row) = row else {
        tx.rollback().await?;
        return Ok(json!({"state": "closing"}));
    };
    let task = TaskRow::read(&row)?;
    let cursor = task.id.clone();
    let mut port = PolicyPort {
        input,
        output,
        checkpoint_cipher,
        verdict: None,
    };
    let attempt = attempt(&mut tx, &task).await?;
    let at = clock(&mut tx).await?;
    let change = if task.lease.is_some() {
        let phase = match attempt
            .as_ref()
            .map(|row| row.try_get::<&str, _>("phase"))
            .transpose()?
        {
            Some(phase @ ("CREATE" | "PAUSE" | "EXEC" | "PLAN" | "SUCCESS" | "ERROR")) => phase,
            _ => "DISPATCH",
        };
        fail(
            &mut tx,
            &task,
            phase,
            &request.failure,
            cost(&task, attempt.as_ref())?,
            &request.policy,
            (at, is_inline(attempt.as_ref())?),
            &mut port,
        )
        .await?
    } else if retry_safe(&mut tx, &task, "DISPATCH", false, &mut port).await? {
        let message = port.message(&task, "orphan_recovered", json!({}))?;
        Change {
            phase: "DISPATCH".into(),
            next: Some(at),
            error: Some(Some(message)),
            wake: true,
            ..Default::default()
        }
    } else {
        let message = port.message(&task, "orphan_unsafe", json!({}))?;
        Change {
            phase: "ERROR".into(),
            pauses: Some(Vec::new()),
            error: Some(Some(message.clone())),
            feedback: Some(message),
            terminal: true,
            ..Default::default()
        }
    };
    let closed = store(&mut tx, task, attempt, at, request.actor, change).await?;
    tx.commit().await?;
    Ok(json!({"state": "closing", "cursor": cursor, "closed": closed}))
}

/// Finalize the Task projection of an independently durable Process receipt.
/// Caller never owns the Task lock when asking for this transaction.
pub(super) async fn workflow(pg: &mut PgConnection, request: Workflow) -> Result<Value, Error> {
    let mut tx = pg.begin().await?;
    let row = query(&format!(
        "{LOAD}t.id = $1::text::uuid FOR NO KEY UPDATE OF t"
    ))
    .bind(&request.task)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await?;
        return Ok(json!({"state": "closing", "problem": "missing_workflow"}));
    };
    let task = TaskRow::read(&row)?;
    if task.ai || !task.workflow {
        tx.rollback().await?;
        return Ok(json!({"state": "closing", "problem": "invalid_workflow"}));
    }
    let already_suspended = task.phase == "DISPATCH" && task.has_pause("workflow_operation");
    let unchanged =
        task.terminal() || (matches!(request.action, WorkflowAction::Suspend) && already_suspended);
    if unchanged && task.lease.is_none() {
        tx.rollback().await?;
        return Ok(json!({"state": "closing"}));
    }
    let attempt = attempt(&mut tx, &task).await?;
    let cost = cost(&task, attempt.as_ref())?;
    let at = clock(&mut tx).await?;
    let change = match request.action {
        WorkflowAction::Suspend if unchanged => inline_change(&task, None, false, cost),
        WorkflowAction::Suspend
            if task.phase == "EXEC"
                || (task.phase == "DISPATCH"
                    && (task.has_pause("user")
                        || (task.cancel_requested && task.lease.is_some()))) =>
        {
            Change {
                phase: "DISPATCH".into(),
                pauses: Some(task.workflow_pause()),
                publish: true,
                ..inline_change(&task, None, false, cost)
            }
        }
        WorkflowAction::Complete { error, .. } if task.terminal() => {
            inline_change(&task, error.filter(|_| task.phase == "ERROR"), false, cost)
        }
        WorkflowAction::Complete { error, result }
            if matches!(task.phase.as_str(), "EXEC" | "DISPATCH") =>
        {
            let failed = error.is_some();
            let mut change = inline_change(&task, error, false, cost);
            change.phase = if failed { "ERROR" } else { "SUCCESS" }.into();
            change.pauses = Some(Vec::new());
            change.result = Some(json!({
                "prompt": "Workflow Tool operation", "result": result.to_string(), "success": !failed,
            }));
            change.publish = true;
            if failed && let Some(attempt) = &mut change.attempt {
                attempt.status = "ERROR";
            }
            change
        }
        _ => {
            tx.rollback().await?;
            return Ok(
                json!({"state": "closing", "problem": "invalid_phase", "phase": task.phase}),
            );
        }
    };
    let closed = store(&mut tx, task, attempt, at, request.actor, change).await?;
    tx.commit().await?;
    Ok(json!({"state": "closing", "closed": closed}))
}
