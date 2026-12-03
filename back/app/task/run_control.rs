//! Bind a Task attempt and keep its active run's sparse timeline in PostgreSQL.

use std::time::SystemTime;

use chrono::{DateTime, Utc};
use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar, sanitize_jsonb};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::timing;

type Tx<'a> = Transaction<'a, Postgres>;

const EVENT_LIMIT: usize = 1_000;
const TEXT_LIMIT: usize = 4_000;
const TOOL_LIMIT: usize = 100;
const LEGACY_TEXT_TASK_ADMISSION: &str = "legacy-text-task/v1";
const LEGACY_LOCAL_READ_TASK_ADMISSION: &str = "legacy-local-read-task/v1";
const PLAN_RELEASE_TRACE_KEY: &str = "legacy_plan_release_attempt";
const DISPATCH_RELEASE_TRACE_KEY: &str = "legacy_dispatch_attempt";

#[derive(Deserialize)]
pub(super) struct Activation {
    lease: String,
    objective: String,
    removed: Vec<String>,
    patch: Value,
    trace: Value,
}

const LOCK_ACTIVATION: &str = "
    SELECT t.status::text AS phase, coalesce(t.objective, '') AS objective, t.lifecycle_timing
    FROM public.tasks t
    WHERE t.id = $1::text::uuid AND t.lease_token = $2::text::uuid AND t.deleted_at IS NULL
      AND NOT t.paused AND NOT t.cancel_requested AND t.status NOT IN ('SUCCESS', 'ERROR')
    FOR NO KEY UPDATE";

const LOCK_ACTIVATION_ATTEMPT: &str = "
    SELECT a.id::text AS id, a.data->'agent_run' AS active_run,
      EXISTS (SELECT 1 FROM public.task_attempts prior WHERE prior.task_id = a.task_id
              AND prior.attempt_number < a.attempt_number AND prior.phase IN ('DISPATCH', 'EXEC')) AS prior_execution,
      (SELECT prior.data->'agent_run' FROM public.task_attempts prior WHERE prior.task_id = a.task_id
       AND prior.attempt_number < a.attempt_number AND prior.phase IN ('DISPATCH', 'EXEC')
       AND jsonb_typeof(prior.data->'agent_run') = 'object'
       ORDER BY prior.attempt_number DESC LIMIT 1) AS previous_run
    FROM public.task_attempts a
    WHERE a.task_id = $1::text::uuid AND a.lease_token = $2::text::uuid
      AND a.status = 'CLAIMED' AND a.finished_at IS NULL
    FOR NO KEY UPDATE OF a";

const ACTIVATE_TASK: &str = "
    UPDATE public.tasks t SET data =
      ((CASE WHEN jsonb_typeof(t.data) = 'object' THEN t.data ELSE '{}'::jsonb END) - $3::text[])
      || $4::text::jsonb || jsonb_build_object('_agent_run_identity', $5::text::jsonb),
      revision = t.revision + 1, updated_at = now(), updated_by = coalesce($6, t.updated_by),
      lifecycle_timing = coalesce($7::text::jsonb, t.lifecycle_timing)
    WHERE t.id = $1::text::uuid AND t.lease_token = $2::text::uuid
      AND (t.lease_expires_at IS NULL OR t.lease_expires_at > clock_timestamp())
    RETURNING t.revision";

const ACTIVATE_ATTEMPT: &str = "
    UPDATE public.task_attempts a SET data =
      (CASE WHEN jsonb_typeof(a.data) = 'object' THEN a.data ELSE '{}'::jsonb END)
      || jsonb_build_object('agent_run', $2::text::jsonb, 'agent_events',
        CASE WHEN a.data->'agent_run'->>'request_run_id' = $2::text::jsonb->>'request_run_id'
             THEN coalesce(a.data->'agent_events', '[]'::jsonb) ELSE '[]'::jsonb END)
    WHERE a.id = $1::text::uuid";

// Task then attempt is the same lock order as activation and checkpoint
// writes. The shared Task lock still admits physical-call FK references.
const LOCK_CURRENT_RUN: &str = "
    SELECT t.lease_token::text AS lease, t.data->'_agent_run_identity'->>'request_run_id' AS run
    FROM public.tasks t
    WHERE t.id = $1::text::uuid AND t.deleted_at IS NULL AND t.lease_token IS NOT NULL
      AND t.status NOT IN ('SUCCESS', 'ERROR')
    FOR SHARE";

const LOCK_CURRENT_ATTEMPT: &str = "
    SELECT a.data->'agent_run'->>'request_run_id' AS run,
           CASE WHEN $4 THEN a.data->'agent_events' END AS events
    FROM public.task_attempts a
    WHERE a.id = $2::text::uuid AND a.task_id = $1::text::uuid AND a.lease_token = $3::text::uuid
      AND a.status = 'CLAIMED' AND a.finished_at IS NULL
    FOR NO KEY UPDATE";

const WRITE_ATTEMPT_PROJECTION: &str = "
    UPDATE public.task_attempts a SET data =
      (CASE WHEN jsonb_typeof(a.data) = 'object' THEN a.data ELSE '{}'::jsonb END)
      || jsonb_build_object($3::text, $4::text::jsonb)
    FROM public.tasks t
    WHERE t.id = $1::text::uuid AND a.id = $2::text::uuid AND a.task_id = t.id
      AND (t.lease_expires_at IS NULL OR t.lease_expires_at > clock_timestamp())
    RETURNING true";

fn guarded_legacy_run(value: &Value) -> bool {
    matches!(
        value["task_admission"].as_str(),
        Some(LEGACY_TEXT_TASK_ADMISSION | LEGACY_LOCAL_READ_TASK_ADMISSION)
    )
}

fn sha256_digest(value: &Value) -> bool {
    value.as_str().is_some_and(|digest| {
        digest.len() == 64 && digest.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

// An empty list requires the historical text/Skill-only PLAN. A nonempty
// list is compared under lock with both the original step and its leaf.
fn guarded_plan_leaf_surface(trace: &Value) -> Option<Value> {
    if ["legacy_fallback_sha256", "legacy_attachment_sha256"]
        .iter().any(|key| trace.get(*key).is_some())
    {
        return None;
    }
    let catalogue = trace.get("legacy_read_catalogue");
    match (trace["task_admission"].as_str(), trace.get("legacy_skill_sha256"), catalogue) {
        (Some(LEGACY_TEXT_TASK_ADMISSION), None, None) => Some(json!([])),
        (Some(LEGACY_LOCAL_READ_TASK_ADMISSION), Some(digest), None) if sha256_digest(digest) => Some(json!([])),
        (Some(LEGACY_LOCAL_READ_TASK_ADMISSION), Some(digest), Some(catalogue))
            if sha256_digest(digest) && sha256_digest(&catalogue["sha256"])
                && crate::plan_leaf_execution::qualified_read_names(&catalogue["names"])
                && catalogue.as_object().is_some_and(|catalogue| catalogue.len() == 2) =>
                    Some(catalogue["names"].clone()),
        _ => None,
    }
}

fn activation_preserves_legacy_admission(
    active: Option<Value>,
    prior: Option<Value>,
    prior_execution: bool,
    proposed: &Value,
) -> bool {
    let introduces_cutover = guarded_legacy_run(proposed);
    if let Some(active) = active.filter(Value::is_object) {
        return (!introduces_cutover && !guarded_legacy_run(&active)) || &active == proposed;
    }
    if let Some(mut prior) = prior.filter(guarded_legacy_run) {
        // A new scheduler lease owns only a new attempt; the logical run,
        // model, budget and route provenance remain unchanged.
        prior["attempt_id"] = proposed["attempt_id"].clone();
        return &prior == proposed;
    }
    !introduces_cutover || !prior_execution
}

pub(super) async fn activate(
    tx: &mut Tx<'_>,
    task: &str,
    actor: Option<i32>,
    mut activation: Activation,
) -> Result<Value, Error> {
    if !activation.patch.is_object()
        || activation.trace["request_run_id"]
            .as_str()
            .is_none_or(str::is_empty)
    {
        return Ok(json!({"state": "invalid"}));
    }
    let plan_release = if let Some(marker) = activation.trace.get(PLAN_RELEASE_TRACE_KEY) {
        let Some(id) = marker.as_str() else { return Ok(json!({"state": "invalid"})) };
        let Some(tools) = guarded_plan_leaf_surface(&activation.trace) else {
            return Ok(json!({"state": "lost"}));
        };
        if crate::plan_leaf_execution::current_release_matching(tx, task, &activation.lease, Some(id), Some(&tools))
            .await?.is_none()
        {
            return Ok(json!({"state": "lost"}));
        }
        Some((id, tools))
    } else {
        None
    };
    let task_row = query(LOCK_ACTIVATION)
        .bind(task)
        .bind(&activation.lease)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(task_row) = task_row else {
        return Ok(json!({"state": "lost"}));
    };
    if task_row.try_get::<&str, _>("objective")? != activation.objective {
        return Ok(json!({"state": "amended"}));
    }
    if let Some(marker) = activation.trace.get(DISPATCH_RELEASE_TRACE_KEY) {
        let Some(id) = marker.as_str() else { return Ok(json!({"state": "invalid"})) };
        if plan_release.is_some() || !guarded_legacy_run(&activation.trace)
            || crate::dispatch_execution::current(tx, task, &activation.lease, Some(id))
                .await?.is_none()
        {
            return Ok(json!({"state": "lost"}));
        }
    }
    // Re-read after the child is locked as well, so a change between initial
    // receipt lookup and child acquisition cannot admit another run.
    if let Some((id, tools)) = plan_release {
        if crate::plan_leaf_execution::current_release_matching(tx, task, &activation.lease, Some(id), Some(&tools))
            .await?.is_none()
        {
            return Ok(json!({"state": "lost"}));
        }
    }
    let attempt_row = query(LOCK_ACTIVATION_ATTEMPT)
        .bind(task)
        .bind(&activation.lease)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(attempt_row) = attempt_row else {
        return Ok(json!({"state": "lost"}));
    };
    let attempt: &str = attempt_row.try_get("id")?;
    sanitize_jsonb(&mut activation.patch);
    activation.trace["attempt_id"] = json!(attempt);
    sanitize_jsonb(&mut activation.trace);
    if !activation_preserves_legacy_admission(
        attempt_row.try_get("active_run")?,
        attempt_row.try_get("previous_run")?,
        attempt_row.try_get("prior_execution")?,
        &activation.trace,
    ) {
        return Ok(json!({"state": "lost"}));
    }
    for key in &mut activation.removed {
        key.retain(|character| character != '\0');
    }
    let trace = activation.trace.to_string();
    let now = DateTime::<Utc>::from(SystemTime::now());
    let timing = timing::observe(
        task_row.try_get("lifecycle_timing")?,
        task_row.try_get("phase")?,
        true,
        false,
        false,
        None,
        now,
    );
    let revision = query_scalar::<_, i32>(ACTIVATE_TASK)
        .bind(task)
        .bind(&activation.lease)
        .bind(activation.removed)
        .bind(activation.patch.to_string())
        .bind(&trace)
        .bind(actor.filter(|id| *id != 0))
        .bind(timing.map(|value| value.to_string()))
        .fetch_optional(&mut **tx)
        .await?;
    let Some(revision) = revision else {
        return Ok(json!({"state": "lost"}));
    };
    let updated = query(ACTIVATE_ATTEMPT)
        .bind(attempt)
        .bind(trace)
        .execute(&mut **tx)
        .await?;
    if updated.rows_affected() != 1 {
        return Err(Error::Protocol(
            "Task run activation wrote no attempt".into(),
        ));
    }
    Ok(json!({"state": "saved", "revision": revision, "attempt_id": attempt}))
}

pub(super) async fn activate_standalone(
    tx: &mut Tx<'_>,
    task: &str,
    actor: i32,
    lease: String,
    objective: String,
    trace: Value,
) -> Result<Value, Error> {
    let activated = activate(tx, task, Some(actor), Activation {
        lease, objective, trace, removed: Vec::new(), patch: json!({}),
    }).await?;
    crate::task_events::notify_update(tx, task).await?;
    Ok(activated)
}

async fn current_attempt(
    tx: &mut Tx<'_>,
    task: &str,
    attempt: &str,
    run: &str,
    timeline: bool,
) -> Result<Option<Option<Value>>, Error> {
    let task_row = query(LOCK_CURRENT_RUN)
        .bind(task)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(task_row) = task_row else {
        return Ok(None);
    };
    let task_run: Option<&str> = task_row.try_get("run")?;
    // Old traces without an admitted run may still record failure evidence.
    // The watchdog always requires the exact current run.
    if task_run.is_some_and(|id| id != run) || (!timeline && task_run.is_none()) {
        return Ok(None);
    }
    let attempt_row = query(LOCK_CURRENT_ATTEMPT)
        .bind(task)
        .bind(attempt)
        .bind(task_row.try_get::<&str, _>("lease")?)
        .bind(timeline)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(attempt_row) = attempt_row else {
        return Ok(None);
    };
    let attempt_run: Option<&str> = attempt_row.try_get("run")?;
    if attempt_run.is_some_and(|id| id != run) {
        return Ok(None);
    }
    Ok(Some(attempt_row.try_get("events")?))
}

async fn store_projection(
    tx: &mut Tx<'_>,
    task: &str,
    attempt: &str,
    field: &str,
    value: Value,
) -> Result<Value, Error> {
    let written = query_scalar::<_, bool>(WRITE_ATTEMPT_PROJECTION)
        .bind(task)
        .bind(attempt)
        .bind(field)
        .bind(value.to_string())
        .fetch_optional(&mut **tx)
        .await?;
    Ok(json!({"state": if written.is_some() { "saved" } else { "lost" }}))
}

pub(super) async fn activity(
    tx: &mut Tx<'_>,
    task: &str,
    attempt: &str,
    run: &str,
) -> Result<Value, Error> {
    if current_attempt(tx, task, attempt, run, false)
        .await?
        .is_none()
    {
        return Ok(json!({"state": "lost"}));
    }
    let activity = json!({"run_id": run, "at": DateTime::<Utc>::from(SystemTime::now())});
    store_projection(tx, task, attempt, "runtime_activity", activity).await
}

fn project(event: &Value) -> Value {
    let mut row = json!({
        "schema_version": event["schema_version"], "identity": event["identity"],
        "sequence": event["sequence"], "kind": event["kind"], "occurred_at": event["occurred_at"],
    });
    if !event["usage"].is_null() {
        row["usage"] = event["usage"].clone();
    }
    if let Some(fields) = event["payload"].as_object() {
        let payload: Map<_, _> = fields
            .iter()
            .filter(|(_, value)| match value {
                Value::String(text) => text.chars().take(EVENT_LIMIT + 1).count() <= EVENT_LIMIT,
                Value::Number(number) => number.to_string().len() <= EVENT_LIMIT,
                Value::Null | Value::Bool(_) => true,
                _ => false,
            })
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        if !payload.is_empty() {
            row["payload"] = Value::Object(payload);
        }
    }
    if let Some(message) = event["message"].as_object() {
        let message = |field: &str| message.get(field).unwrap_or(&Value::Null);
        row["message"] = json!({
            "type": message("type"), "tool_name": message("tool_name"), "success": message("success"),
            "content": message("content").as_str().unwrap_or("").chars().take(TEXT_LIMIT).collect::<String>(),
            "execution_time": message("execution_time"), "cost": message("cost"),
        });
    }
    if let Some(result) = event["result"].as_object() {
        let result = |field: &str| result.get(field).unwrap_or(&Value::Null);
        let tools: Vec<&Value> = result("tools_used")
            .as_array()
            .into_iter()
            .flatten()
            .take(TOOL_LIMIT)
            .collect();
        row["result"] = json!({
            "success": result("success"), "result": result("result").as_str().unwrap_or("").chars().take(TEXT_LIMIT).collect::<String>(),
            "execution_time": result("execution_time"), "cost": result("cost"),
            "tools_used": tools, "usage": result("usage"),
        });
    }
    sanitize_jsonb(&mut row);
    row
}

pub(super) async fn append(
    tx: &mut Tx<'_>,
    task: &str,
    attempt: &str,
    event: Value,
) -> Result<Value, Error> {
    let identity = &event["identity"];
    let Some(run) = identity["run_id"].as_str() else {
        return Ok(json!({"state": "invalid"}));
    };
    if identity["task_id"].as_str() != Some(task)
        || identity["attempt_id"].as_str() != Some(attempt)
        || event["sequence"].as_u64().is_none_or(|value| value == 0)
        || event["schema_version"] != "galaris.agent-event/v1"
    {
        return Ok(json!({"state": "invalid"}));
    }
    let Some(previous) = current_attempt(tx, task, attempt, run, true).await? else {
        return Ok(json!({"state": "lost"}));
    };
    let mut events = match previous {
        Some(Value::Array(events)) => events
            .into_iter()
            .filter(Value::is_object)
            .collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    let event = project(&event);
    if events.contains(&event) {
        return Ok(json!({"state": "unchanged"}));
    }
    events.push(event);
    events.drain(..events.len().saturating_sub(EVENT_LIMIT));
    store_projection(tx, task, attempt, "agent_events", Value::Array(events)).await
}
