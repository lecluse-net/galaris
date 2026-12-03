//! Own the scheduler's queue, durable leases, and attempt creation.

use std::io::{BufRead, Write};

use chrono::{DateTime, TimeDelta, Utc};
use galaris_checkpoint::policy::JournalCipher;
use galaris_database::{
    Connection, Error, PgConnection, Postgres, Row, Settings, Transaction, query, query_scalar,
};
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{scheduler_budget as budget, scheduler_outcome as outcome, timing};

type Tx<'a> = Transaction<'a, Postgres>;

const AGENT_LOCK: i32 = 0x47414c;
const CLAIM_SLICE: usize = 16;

#[derive(Deserialize)]
struct Startup {
    database: Settings,
    checkpoint_key: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
enum Request {
    Claim(Claim),
    Renew {
        task: String,
        lease: String,
        seconds: i32,
    },
    Settle(outcome::Settlement),
    Recover(outcome::Recovery),
    Workflow(outcome::Workflow),
    TreeControl(crate::tree_control::TreeCommand),
    Retry(crate::retry_control::Retry),
    Preempt(crate::tree_control::Preempt),
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Inline {
    Interactive,
    Workflow,
}

#[derive(Deserialize)]
struct Claim {
    specific: Option<String>,
    priority: i32,
    fast: bool,
    fairness: i64,
    interactive_only: bool,
    running: Vec<String>,
    blocked_agents: Vec<i32>,
    worker: String,
    seconds: i32,
    actor: Option<i32>,
    limits: budget::Limits,
    inline: Option<Inline>,
}

#[derive(Deserialize)]
struct Policy {
    max_parallel: Option<i64>,
    messages: BudgetMessages,
}

#[derive(Deserialize)]
struct BudgetMessages {
    user_capacity: String,
    cycle: String,
    time: String,
    tokens: String,
    cost: String,
}

impl BudgetMessages {
    fn message(&self, reason: budget::Reason) -> &str {
        match reason {
            budget::Reason::OwnerCapacity => &self.user_capacity,
            budget::Reason::Cycle => &self.cycle,
            budget::Reason::Time => &self.time,
            budget::Reason::Tokens => &self.tokens,
            budget::Reason::Cost => &self.cost,
        }
    }

    fn clear(&self, last: Option<&str>, root_checked: bool) -> bool {
        last.is_some_and(|last| {
            last == self.user_capacity
                || (root_checked
                    && [&self.cycle, &self.time, &self.tokens, &self.cost]
                        .iter()
                        .any(|message| last == message.as_str()))
        })
    }
}

const CANDIDATE: &str = "
    WITH tick AS MATERIALIZED (SELECT clock_timestamp() AS ts)
    SELECT t.id::text AS id, t.agent_id, t.status::text AS phase, r.priority,
      to_char(tick.ts AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS at,
      t.goal_id::text AS goal, t.data->'calendar_trigger_id' AS calendar, t.data->'process_run_id' AS process,
      t.data->'_replacement' AS replacement, t.data->>'language' AS language,
      t.lifecycle_timing, t.data->'_startup_timing' AS startup, t.label, t.attempt_count,
      t.last_error, t.paused
    FROM public.tasks t CROSS JOIN tick CROSS JOIN LATERAL (
      SELECT CASE
        WHEN $1::text IS NOT NULL THEN $2
        WHEN t.goal_id IS NOT NULL OR t.data->>'calendar_trigger_id' IS NOT NULL THEN 2
        WHEN $3::bigint > 0 AND t.updated_at < tick.ts - $3::bigint * interval '1 second' THEN -1
        WHEN t.message_group_id IS NOT NULL OR t.message_platform IS NOT NULL THEN 0
        WHEN t.requester_agent_id IS NOT NULL THEN 1 ELSE 2 END AS priority
    ) r
    WHERE ($1::text IS NULL OR t.id = $1::text::uuid)
      AND t.status IN ('CREATE', 'DISPATCH', 'PLAN') AND NOT t.paused
      AND (t.data @> '{\"workflow_operation\": true}'::jsonb) IS NOT TRUE
      AND t.agent_id IS NOT NULL AND t.deleted_at IS NULL
      AND t.lease_token IS NULL
      AND (t.next_attempt_at IS NULL OR t.next_attempt_at <= tick.ts)
      AND (NOT $4 OR r.priority < 2)
      AND t.id <> ALL($5::text[]::uuid[]) AND t.agent_id <> ALL($6::integer[])
      AND (NOT $7 OR (t.goal_id IS NULL AND (t.data->>'calendar_trigger_id') IS NULL))
    ORDER BY r.priority, t.updated_at, t.created_at, t.id
    LIMIT 1 FOR NO KEY UPDATE OF t SKIP LOCKED";

const INLINE_CANDIDATE: &str = "
    SELECT t.id::text AS id, t.agent_id, t.status::text AS phase, 0::integer AS priority,
      to_char(clock_timestamp() AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS at,
      t.goal_id::text AS goal, t.data->'calendar_trigger_id' AS calendar, t.data->'process_run_id' AS process,
      t.data->'_replacement' AS replacement, t.data->>'language' AS language,
      t.lifecycle_timing, t.data->'_startup_timing' AS startup, t.label, t.attempt_count,
      t.last_error, t.paused, t.ai, t.data->'workflow_operation' AS workflow,
      coalesce(t.data->'pause_reasons' ? 'user', false) AS user_hold, t.lease_token IS NOT NULL AS leased
    FROM public.tasks t WHERE t.id = $1::text::uuid AND t.deleted_at IS NULL
    FOR NO KEY UPDATE OF t";

const FAST_EXISTS: &str = "
    SELECT EXISTS (SELECT 1 FROM public.tasks
     WHERE id = $1::text::uuid AND deleted_at IS NULL AND NOT paused AND agent_id IS NOT NULL
       AND status IN ('CREATE', 'DISPATCH', 'PLAN')
       AND goal_id IS NULL AND data->>'calendar_trigger_id' IS NULL)";

const RECORD: &str = "
    WITH claimed AS (
      UPDATE public.tasks t SET
        attempt_count = t.attempt_count + 1, lease_token = gen_random_uuid(), lease_owner = $2,
        lease_expires_at = $3::text::timestamptz + $4::integer * interval '1 second',
        status = CASE WHEN $9 THEN 'EXEC'::public.taskstatus ELSE t.status END,
        paused = CASE WHEN $10 THEN false ELSE t.paused END,
        data = CASE WHEN $10 THEN nullif((CASE WHEN jsonb_typeof(t.data) = 'object'
          THEN t.data - 'pause_reasons' ELSE '{}'::jsonb END), '{}'::jsonb) ELSE t.data END,
        next_attempt_at = NULL, cancel_requested = false,
        revision = t.revision + 1, updated_at = clock_timestamp(), updated_by = coalesce($5, t.updated_by),
        lifecycle_timing = coalesce($6::text::jsonb, t.lifecycle_timing),
        last_error = CASE WHEN $7 THEN NULL ELSE t.last_error END
      WHERE t.id = $1::text::uuid
      RETURNING t.id, t.attempt_count, t.cost, t.lease_token
    ) INSERT INTO public.task_attempts
      (id, task_id, attempt_number, phase, status, worker_id, lease_token, started_at, data)
      SELECT gen_random_uuid(), id, attempt_count, $11::text, 'CLAIMED', $2, lease_token,
        $3::text::timestamptz, jsonb_build_object('base_cost', coalesce(cost, 0), 'claimed_at', $3::text, 'priority', $8::integer)
          || CASE WHEN $10 THEN jsonb_build_object('inline_execution', true) ELSE '{}'::jsonb END
      FROM claimed RETURNING lease_token::text";

const DEFER: &str = "
    UPDATE public.tasks
    SET last_error = $2, next_attempt_at = $3::text::timestamptz,
        lifecycle_timing = coalesce($4::text::jsonb, lifecycle_timing),
        revision = revision + 1, updated_at = clock_timestamp(), updated_by = coalesce($5, updated_by)
    WHERE id = $1::text::uuid";

const CLEAR_OWNER_ERROR: &str = "
    UPDATE public.tasks SET last_error = NULL, revision = revision + 1,
        updated_at = clock_timestamp(), updated_by = coalesce($2, updated_by)
    WHERE id = $1::text::uuid";

const LOCK_RENEWAL: &str = "
    SELECT true FROM public.tasks t WHERE t.id = $1::text::uuid AND t.lease_token = $2::text::uuid
      AND t.lease_expires_at > clock_timestamp() AND t.deleted_at IS NULL
      AND NOT t.paused AND NOT t.cancel_requested
    FOR NO KEY UPDATE";

const RENEW: &str = "
    UPDATE public.tasks t SET lease_expires_at = clock_timestamp() + $3::integer * interval '1 second',
      updated_at = now()
    WHERE t.id = $1::text::uuid AND t.lease_token = $2::text::uuid
      AND t.lease_expires_at > clock_timestamp()
    RETURNING true";

/// Record the lease of an explicitly selected, separately admitted standalone
/// Task. The caller has already locked and checked the Task in this transaction.
pub(super) async fn record_standalone(
    tx: &mut Tx<'_>,
    task: &str,
    requester: i32,
    phase: &str,
    lifecycle: Option<Value>,
    seconds: i32,
) -> Result<String, Error> {
    let at: String = query_scalar(
        "SELECT to_char(clock_timestamp() AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')",
    ).fetch_one(&mut **tx).await?;
    let timing = timing::transition(
        lifecycle, "EXEC", true, false, false, None, timestamp(&at)?,
    );
    query_scalar(RECORD)
        .bind(task)
        .bind(crate::standalone_execution::WORKER)
        .bind(&at)
        .bind(seconds)
        .bind(requester)
        .bind(timing.map(|value| value.to_string()))
        .bind(false)
        .bind(2_i32)
        .bind(true)
        .bind(false)
        .bind(phase)
        .fetch_one(&mut **tx)
        .await
}

/// Use the ordinary scheduler attempt writer for the standalone PLAN root.
/// The caller has checked ownership, admission shape, absence of lease, and
/// that any hold is solely the PLAN hold whose child has already settled.
pub(super) async fn record_standalone_plan(
    tx: &mut Tx<'_>, task: &str, requester: i32, lifecycle: Option<Value>, seconds: i32,
) -> Result<String, Error> {
    let at: String = query_scalar(
        "SELECT to_char(clock_timestamp() AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')",
    ).fetch_one(&mut **tx).await?;
    let timing = timing::transition(lifecycle, "PLAN", true, false, false, None, timestamp(&at)?);
    let changed = query("UPDATE public.tasks SET status='PLAN', paused=false,
           data=data-'pause_reasons' WHERE id=$1::text::uuid AND status IN ('CREATE','PLAN')
           AND lease_token IS NULL AND NOT cancel_requested AND deleted_at IS NULL
           AND (NOT paused OR data->'pause_reasons' = '[\"plan\"]'::jsonb)")
        .bind(task).execute(&mut **tx).await?;
    if changed.rows_affected() != 1 { return Err(Error::Protocol("standalone PLAN cannot acquire its root".into())); }
    query_scalar(RECORD).bind(task).bind(crate::standalone_execution::WORKER).bind(&at).bind(seconds)
        .bind(requester).bind(timing.map(|value| value.to_string())).bind(false).bind(2_i32)
        .bind(false).bind(false).bind("PLAN").fetch_one(&mut **tx).await
}

pub(super) async fn lock_standalone_agent(tx: &mut Tx<'_>, agent: i32, task: &str) -> Result<bool, Error> {
    let locked: bool = query_scalar("SELECT pg_try_advisory_xact_lock($1, $2)")
        .bind(AGENT_LOCK).bind(agent).fetch_one(&mut **tx).await?;
    if !locked {
        return Ok(false);
    }
    query_scalar(
        "SELECT NOT EXISTS (SELECT 1 FROM public.tasks WHERE agent_id=$1 AND id<>$2::text::uuid
            AND deleted_at IS NULL AND lease_token IS NOT NULL
            AND (lease_expires_at IS NULL OR lease_expires_at>clock_timestamp()))",
    ).bind(agent).bind(task).fetch_one(&mut **tx).await
}

fn timestamp(value: &str) -> Result<DateTime<Utc>, Error> {
    value
        .parse()
        .map_err(|_| Error::Protocol("Invalid Task scheduler timestamp".into()))
}

fn truthy(value: Option<Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::String(value)) => !value.is_empty(),
        Some(Value::Bool(value)) => value,
        Some(Value::Number(value)) => value.as_f64() != Some(0.0),
        Some(Value::Array(value)) => !value.is_empty(),
        Some(Value::Object(value)) => !value.is_empty(),
    }
}

pub(super) fn ask(
    input: &mut impl BufRead,
    output: &mut impl Write,
    question: Value,
) -> Result<Value, Error> {
    send(output, question)
        .and_then(|()| receive(input))
        .map_err(|error| Error::Protocol(error.into()))
}

enum Candidate {
    Claimed(Value),
    Skipped(i32, bool),
    Idle(bool),
    InvalidWorkflow,
}

async fn select_candidate(
    tx: &mut Tx<'_>,
    request: &Claim,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Candidate, Error> {
    let row = if let Some(inline) = request.inline {
        let task = request
            .specific
            .as_ref()
            .ok_or_else(|| Error::Protocol("Missing inline Task identity".into()))?;
        let row = query(INLINE_CANDIDATE)
            .bind(task)
            .fetch_optional(&mut **tx)
            .await?;
        if inline == Inline::Workflow
            && match &row {
                None => true,
                Some(row) => row.try_get::<bool, _>("ai")? || !truthy(row.try_get("workflow")?),
            }
        {
            return Ok(Candidate::InvalidWorkflow);
        }
        if let Some(row) = &row {
            if row.try_get::<&str, _>("phase")? != "DISPATCH"
                || row.try_get::<bool, _>("leased")?
                || row.try_get::<bool, _>("user_hold")?
                || row.try_get::<Option<i32>, _>("agent_id")?.is_none()
                || (inline == Inline::Interactive && truthy(row.try_get("workflow")?))
            {
                return Ok(Candidate::Idle(false));
            }
        }
        row
    } else {
        query(CANDIDATE)
            .bind(request.specific.as_deref())
            .bind(request.priority)
            .bind(request.fairness)
            .bind(request.interactive_only)
            .bind(&request.running)
            .bind(&request.blocked_agents)
            .bind(request.fast)
            .fetch_optional(&mut **tx)
            .await?
    };
    let Some(row) = row else {
        let requeue = if request.fast
            && let Some(specific) = &request.specific
        {
            query_scalar::<_, bool>(FAST_EXISTS)
                .bind(specific)
                .fetch_one(&mut **tx)
                .await?
        } else {
            false
        };
        return Ok(Candidate::Idle(requeue));
    };
    let task: &str = row.try_get("id")?;
    let agent: i32 = row.try_get("agent_id")?;
    let phase: &str = row.try_get("phase")?;
    let priority: i32 = row.try_get("priority")?;
    let at = timestamp(row.try_get("at")?)?;
    let goal: Option<&str> = row.try_get("goal")?;
    let actor = request.actor.filter(|id| *id != 0);

    if !query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock($1, $2)")
        .bind(AGENT_LOCK)
        .bind(agent)
        .fetch_one(&mut **tx)
        .await?
    {
        return Ok(Candidate::Skipped(agent, false));
    }
    let policy: Policy = serde_json::from_value(ask(input, output, json!({
        "kind": "policy", "agent_id": agent, "language": row.try_get::<Option<&str>, _>("language")?,
    }))?).map_err(|_| Error::Protocol("Invalid Task harness policy reply".into()))?;
    if let Some(maximum) = policy.max_parallel {
        let count = query_scalar::<_, i64>(
            "SELECT count(*) FROM public.tasks WHERE agent_id = $1 AND id <> $2::text::uuid
             AND deleted_at IS NULL AND lease_token IS NOT NULL
             AND (lease_expires_at IS NULL OR lease_expires_at > $3::text::timestamptz)",
        )
        .bind(agent)
        .bind(task)
        .bind(at.to_rfc3339())
        .fetch_one(&mut **tx)
        .await?;
        if count >= maximum {
            return Ok(Candidate::Skipped(agent, false));
        }
    }
    if row
        .try_get::<Option<Value>, _>("replacement")?
        .is_some_and(|replacement| {
            replacement
                .as_object()
                .is_some_and(|state| !state.is_empty())
                && replacement["state"] != "confirmed"
        })
    {
        return Ok(Candidate::Skipped(agent, false));
    }
    if goal.is_some() || truthy(row.try_get("calendar")?) || truthy(row.try_get("process")?) {
        let answer = ask(
            input,
            output,
            json!({"kind": "automatic_budget", "task_id": task}),
        )?;
        let allowed = answer["allowed"]
            .as_bool()
            .ok_or_else(|| Error::Protocol("Invalid automatic inference budget reply".into()))?;
        if !allowed {
            return Ok(Candidate::Skipped(agent, false));
        }
    }
    let lifecycle: Option<Value> = row.try_get("lifecycle_timing")?;
    let last: Option<&str> = row.try_get("last_error")?;
    let root_checked = match budget::admit(tx, task, agent, goal, at, &request.limits).await? {
        budget::Decision::Admit { root_checked } => root_checked,
        budget::Decision::Busy { owner_checked } => {
            if owner_checked && policy.messages.clear(last, false) {
                query(CLEAR_OWNER_ERROR)
                    .bind(task)
                    .bind(actor)
                    .execute(&mut **tx)
                    .await?;
                return Ok(Candidate::Skipped(agent, true));
            }
            return Ok(Candidate::Skipped(agent, false));
        }
        budget::Decision::Defer(reason) => {
            let next = at + TimeDelta::seconds(reason.delay());
            let timing = timing::transition(
                lifecycle,
                phase,
                false,
                row.try_get("paused")?,
                false,
                Some(next),
                at,
            );
            query(DEFER)
                .bind(task)
                .bind(policy.messages.message(reason))
                .bind(next.to_rfc3339())
                .bind(timing.map(|timing| timing.to_string()))
                .bind(actor)
                .execute(&mut **tx)
                .await?;
            return Ok(Candidate::Skipped(agent, true));
        }
    };
    let claimed_at: String = query_scalar(
        "SELECT to_char(clock_timestamp() AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')",
    )
    .fetch_one(&mut **tx)
    .await?;
    let timing = timing::transition(
        lifecycle.clone(),
        if request.inline == Some(Inline::Workflow) {
            "EXEC"
        } else {
            phase
        },
        true,
        false,
        false,
        None,
        timestamp(&claimed_at)?,
    );
    let lease: String = query_scalar(RECORD)
        .bind(task)
        .bind(&request.worker)
        .bind(&claimed_at)
        .bind(request.seconds)
        .bind(actor)
        .bind(timing.map(|timing| timing.to_string()))
        .bind(policy.messages.clear(last, root_checked))
        .bind(priority)
        .bind(request.inline == Some(Inline::Workflow))
        .bind(request.inline.is_some())
        .bind(phase)
        .fetch_one(&mut **tx)
        .await?;
    let first_timing = if row.try_get::<i32, _>("attempt_count")? == 0 {
        json!({"label": row.try_get::<&str, _>("label")?, "admission": row.try_get::<Option<Value>, _>("startup")?,
               "claimed_at": claimed_at, "lifecycle": lifecycle})
    } else {
        Value::Null
    };
    Ok(Candidate::Claimed(
        json!({"task_id": task, "agent_id": agent, "phase": phase,
        "priority": priority, "lease": lease, "first_timing": first_timing}),
    ))
}

async fn claim(
    pg: &mut PgConnection,
    mut request: Claim,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Value, Error> {
    let mut deferred = false;
    for _ in 0..CLAIM_SLICE {
        let mut tx = pg.begin().await?;
        let answer = match select_candidate(&mut tx, &request, input, output).await {
            Ok(answer) => answer,
            Err(error) => {
                let _ = tx.rollback().await;
                return Err(error);
            }
        };
        match answer {
            Candidate::Claimed(task) => {
                tx.commit().await?;
                return Ok(json!({"state": "claimed", "claim": task, "deferred": deferred}));
            }
            Candidate::Idle(requeue) => {
                tx.rollback().await?;
                return Ok(json!({"state": "idle", "requeue": requeue, "deferred": deferred}));
            }
            Candidate::InvalidWorkflow => {
                tx.rollback().await?;
                return Ok(json!({"state": "invalid_workflow"}));
            }
            Candidate::Skipped(agent, changed) => {
                if changed {
                    tx.commit().await?;
                    deferred = true;
                } else {
                    tx.rollback().await?;
                }
                if request.specific.is_some() {
                    return Ok(
                        json!({"state": "idle", "requeue": request.fast, "deferred": deferred}),
                    );
                }
                request.blocked_agents.push(agent);
            }
        }
    }
    Ok(json!({"state": "continue", "blocked_agents": request.blocked_agents, "deferred": deferred}))
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let mut owner: Startup = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid Task scheduler configuration")?;
    let checkpoint_cipher = owner
        .checkpoint_key
        .take()
        .and_then(|key| JournalCipher::new(&key));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not start Task scheduler runtime")?;
    let mut pg = match runtime.block_on(owner.database.connect_for_write("galaris-task-scheduler"))
    {
        Ok(pg) => pg,
        Err(message) => {
            send(output, json!({"kind": "error", "message": message}))?;
            return Ok(());
        }
    };
    send(output, json!({"kind": "ready"}))?;
    while !input
        .fill_buf()
        .map_err(|_| "could not read Task scheduler input")?
        .is_empty()
    {
        let request: Request = serde_json::from_value(receive(input)?)
            .map_err(|_| "invalid Task scheduler request")?;
        let result = runtime.block_on(async {
            match request {
                Request::Claim(request) => claim(&mut pg, request, input, output).await,
                Request::Settle(request) => {
                    outcome::settle(&mut pg, request, input, output, checkpoint_cipher.as_ref())
                        .await
                }
                Request::Recover(request) => {
                    outcome::recover(&mut pg, request, input, output, checkpoint_cipher.as_ref())
                        .await
                }
                Request::Workflow(request) => outcome::workflow(&mut pg, request).await,
                Request::TreeControl(request) => {
                    crate::tree_control::tree(&mut pg, request, input, output).await
                }
                Request::Retry(request) => {
                    crate::retry_control::retry(&mut pg, request, input, output).await
                }
                Request::Preempt(request) => crate::tree_control::preempt(&mut pg, request).await,
                Request::Renew {
                    task,
                    lease,
                    seconds,
                } => {
                    let mut tx = pg.begin().await?;
                    let owned = query_scalar::<_, bool>(LOCK_RENEWAL)
                        .bind(&task)
                        .bind(&lease)
                        .fetch_optional(&mut *tx)
                        .await?
                        .is_some();
                    // A plain UPDATE can wait on an unchanged tuple after
                    // evaluating its predicate. Check the clock after the lock.
                    let renewed = if owned {
                        query_scalar::<_, bool>(RENEW)
                            .bind(task)
                            .bind(lease)
                            .bind(seconds)
                            .fetch_optional(&mut *tx)
                            .await?
                            .is_some()
                    } else {
                        false
                    };
                    tx.commit().await?;
                    Ok(json!({"state": "renewed", "owned": renewed}))
                }
            }
        });
        match result {
            Ok(result) => send(output, json!({"kind": "settled", "outcome": result}))?,
            Err(error) => {
                send(
                    output,
                    json!({"kind": "error", "message": owner.database.diagnostic(&error)}),
                )?;
                return Ok(());
            }
        }
    }
    Ok(())
}
