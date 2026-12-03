//! Revoke a Task immediately. The old local worker may subsequently prove its
//! transport closed, without ever altering a new lease or a settled receipt.

use galaris_database::{Error, PgConnection, Postgres, Row, Transaction, query, query_scalar};
use serde_json::Value;

use crate::{
    archive_stop::{STATE, Target},
    process_await_retirement,
    scheduler_outcome::clock,
    standalone_execution::{Claim, WORKER},
    task_events::notify_update,
    timing, tree_control,
};

type Tx<'a> = Transaction<'a, Postgres>;
const VERSION: &str = "native-task-force-stop/v1";
const OLD_ATTEMPT: &str = "a.id=$2::text::uuid AND a.task_id=$1::text::uuid
    AND a.lease_token=$4::text::uuid AND a.worker_id=$5 AND a.status='CANCELLED' AND a.finished_at IS NOT NULL
    AND a.data #>> '{agent_run,request_run_id}'=$3 AND a.data #>> '{agent_run,task_admission}'=$5
    AND a.data->'force_terminated'='true'::jsonb AND a.data->>'force_transport_stop'=$6
    AND a.data->>'force_stop_lease'=$4 AND a.data->>'force_stop_run'=$3
    AND jsonb_typeof(a.data->'force_stop_request')='string'
    AND a.data->>'force_stop_ack' IS DISTINCT FROM a.data->>'force_stop_request'";

pub enum StopState {
    Pending,
    Unconfirmed,
    None,
}

pub struct Committed {
    pub task: Value,
    pub finished_at: String,
    pub stop: StopState,
    source: Option<Target>,
}

/// No revision compare here. The caller has validated the historical body and
/// verified/locked the bearer grant. This action never traverses descendants.
pub async fn revoke(
    tx: &mut Tx<'_>,
    actor: i32,
    global: bool,
    id: &str,
    reason: &str,
) -> Result<Option<Committed>, Error> {
    let sql = format!(
        "SELECT task.id::text, task.agent_id, {STATE} FROM public.tasks task
         WHERE task.id=$1::text::uuid AND task.deleted_at IS NULL AND task.agent_id IS NOT NULL
           AND ($3 OR EXISTS (
               SELECT 1 FROM public.agents a WHERE a.id=task.agent_id AND a.user_id=$2 AND a.deleted_at IS NULL
           )) FOR NO KEY UPDATE OF task"
    );
    let Some(row) = query(&sql)
        .bind(id)
        .bind(actor)
        .bind(global)
        .fetch_optional(&mut **tx)
        .await?
    else {
        return Ok(None);
    };
    if !global && query_scalar::<_, i32>(
        "SELECT id FROM public.agents WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL FOR SHARE",
    ).bind(row.try_get::<i32, _>("agent_id")?).bind(actor).fetch_optional(&mut **tx).await?.is_none() {
        return Ok(None);
    }
    let source = Target::from_row(&row)?;
    let managed_actor = source
        .data
        .as_ref()
        .and_then(|data| data.get("_agent_run_checkpoint"))
        .is_some_and(Value::is_object);
    let at = clock(tx).await?;
    let finished_at = at.to_rfc3339();
    let stop = match source.lease.as_deref() {
        Some(lease) => {
            let pending = stage(tx, id, lease).await?;
            close_attempt(tx, id, lease, reason, &finished_at).await?;
            if pending {
                StopState::Pending
            } else if source.lease_owner.as_deref() != Some(WORKER) || live_call(tx, id).await? {
                StopState::Unconfirmed
            } else {
                StopState::None
            }
        }
        None => {
            if query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM public.task_attempts a WHERE a.task_id=$1::text::uuid
                  AND a.status='CANCELLED' AND a.finished_at IS NOT NULL AND a.data->>'force_transport_stop'=$2
                  AND a.data->>'force_stop_lease'=a.lease_token::text
                  AND jsonb_typeof(a.data->'force_stop_request')='string'
                  AND a.data->>'force_stop_ack' IS DISTINCT FROM a.data->>'force_stop_request')",
            ).bind(id).bind(VERSION).fetch_one(&mut **tx).await? {
                StopState::Pending
            } else if source.lease_owner.is_some() || managed_actor || live_call(tx, id).await? {
                StopState::Unconfirmed
            } else {
                StopState::None
            }
        }
    };
    let phase = if source.active {
        "ERROR"
    } else {
        &source.phase
    };
    let duration = timing::transition(source.timing.clone(), phase, false, false, false, None, at);
    // The historical ORM flushes the active→terminal transition before
    // loading a leased attempt, then increments again when clearing the lease.
    // Keep that public revision without exposing an intermediate write.
    let revision_step = if source.active && source.lease.is_some() {
        2_i32
    } else {
        1_i32
    };
    query(
        "UPDATE public.tasks AS task SET status=$2::text::public.taskstatus,
             lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL,cancel_requested=false,next_attempt_at=NULL,
             paused=false,data=clean.data,
             last_error=CASE WHEN $3 THEN $4 ELSE task.last_error END,
             feedback=CASE WHEN $3 THEN $4 ELSE task.feedback END,
             lifecycle_timing=coalesce($5::jsonb,task.lifecycle_timing),
             revision=task.revision+$7::integer,updated_at=clock_timestamp(),updated_by=$6
         FROM (SELECT id, nullif((CASE WHEN jsonb_typeof(data)='object' THEN data ELSE '{}'::jsonb END)
                 -'pause_reasons','{}'::jsonb) AS data FROM public.tasks WHERE id=$1::text::uuid) clean
         WHERE task.id=clean.id AND task.deleted_at IS NULL
           AND ($3 OR task.lease_token IS NOT NULL OR task.lease_owner IS NOT NULL OR task.lease_expires_at IS NOT NULL
                OR task.cancel_requested OR task.next_attempt_at IS NOT NULL OR task.paused
                OR task.data IS DISTINCT FROM clean.data)",
    ).bind(id).bind(phase).bind(source.active).bind(reason).bind(duration).bind(actor).bind(revision_step)
        .execute(&mut **tx).await?;
    let task = snapshot(tx, actor, global, id)
        .await?
        .ok_or_else(|| violation("lost force-terminated Task snapshot"))?;
    Ok(Some(Committed {
        task,
        finished_at,
        stop,
        source: source.active.then_some(source),
    }))
}

async fn live_call(db: &mut PgConnection, task: &str) -> Result<bool, Error> {
    query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.llm_calls c WHERE c.task_id=$1::text::uuid
        AND c.deleted_at IS NULL AND c.status='running')",
    )
    .bind(task)
    .fetch_one(db)
    .await
}

/// Keep the authorization scope on the post-commit response refresh as well.
pub async fn snapshot(
    db: &mut PgConnection,
    actor: i32,
    global: bool,
    id: &str,
) -> Result<Option<Value>, Error> {
    let codes = if global {
        vec!["AGENT_MANAGE_ALL".to_owned()]
    } else {
        Vec::new()
    };
    crate::recent_read::detail(db, actor, &codes, id).await
}

pub async fn lock_followup(db: &mut PgConnection, id: &str) -> Result<bool, Error> {
    Ok(query_scalar::<_, String>(
        "SELECT id::text FROM public.tasks WHERE id=$1::text::uuid AND deleted_at IS NULL
           AND status IN ('SUCCESS','ERROR') AND lease_token IS NULL FOR NO KEY UPDATE",
    )
    .bind(id)
    .fetch_optional(db)
    .await?
    .is_some())
}

/// Only a Goal cycle that was actually closed releases this one retention.
pub async fn release_goal_retention(
    db: &mut PgConnection,
    id: &str,
    actor: i32,
) -> Result<(), Error> {
    query(
        "UPDATE public.tasks SET data=nullif(CASE WHEN (data->'retention_reasons')-'goal_judgement'='[]'::jsonb
            THEN data-'retention_reasons' ELSE jsonb_set(data,'{retention_reasons}',(data->'retention_reasons')-'goal_judgement') END,'{}'::jsonb),
             revision=revision+1,updated_at=clock_timestamp(),updated_by=$2
         WHERE id=$1::text::uuid AND jsonb_typeof(data->'retention_reasons')='array'
           AND (data->'retention_reasons') ? 'goal_judgement'",
    ).bind(id).bind(actor).execute(db).await?;
    Ok(())
}

pub async fn publish(db: &mut PgConnection, id: &str) -> Result<(), Error> {
    notify_update(db, id).await
}

pub async fn wake(db: &mut PgConnection) -> Result<(), Error> {
    tree_control::wake(db, "wake").await
}

/// For a newly terminal Task only. Unlike archive, this source remains visible
/// to the established fan-in, and its own children do not inherit the stop.
pub async fn terminal_followup(
    tx: &mut Tx<'_>,
    committed: &Committed,
    actor: i32,
) -> Result<(), Error> {
    if let Some(source) = &committed.source
        && lock_followup(tx, &source.id).await?
    {
        let changed = process_await_retirement::after_archived_peer(tx, source, actor).await?;
        for id in &changed {
            notify_update(tx, id).await?;
        }
        if !changed.is_empty() {
            wake(tx).await?;
        }
    }
    Ok(())
}

async fn stage(db: &mut PgConnection, id: &str, lease: &str) -> Result<bool, Error> {
    let written = query(
        "UPDATE public.task_attempts a SET data=a.data || jsonb_build_object(
             'force_stop_request',pg_catalog.gen_random_uuid()::text,'force_stop_lease',$2::text,
             'force_stop_run',a.data #>> '{agent_run,request_run_id}')
         FROM public.tasks t WHERE t.id=$1::text::uuid AND t.lease_token=$2::text::uuid AND t.lease_owner=$3
           AND a.task_id=t.id AND a.lease_token=t.lease_token AND a.worker_id=$3
           AND a.status='CLAIMED' AND a.finished_at IS NULL AND a.phase='EXEC' AND a.data->>'force_transport_stop'=$4
           AND a.data->'agent_run'=t.data->'_agent_run_identity' AND a.data #>> '{agent_run,task_admission}'=$3
           AND EXISTS (SELECT 1 FROM public.llm_calls c WHERE c.task_id=t.id AND c.task_attempt_id=a.id
                 AND c.id::text=a.data #>> '{agent_run,request_run_id}' AND c.agent_run_id=c.id AND c.correlation_ref=$3
                 AND c.deleted_at IS NULL AND c.status='running')",
    ).bind(id).bind(lease).bind(WORKER).bind(VERSION).execute(db).await?;
    Ok(written.rows_affected() == 1)
}

async fn close_attempt(
    db: &mut PgConnection,
    id: &str,
    lease: &str,
    reason: &str,
    at: &str,
) -> Result<(), Error> {
    query(
        "UPDATE public.task_attempts a SET status='CANCELLED',finished_at=$4::text::timestamptz,retryable=false,error=$3,
             data=(CASE WHEN a.data #>> '{call_recovery,state}'='requested'
                   THEN jsonb_set(a.data,'{call_recovery,state}',to_jsonb('refused'::text))
                   WHEN jsonb_typeof(a.data)='object' THEN a.data ELSE '{}'::jsonb END)
                   || jsonb_build_object('force_terminated',true)
         WHERE a.task_id=$1::text::uuid AND a.lease_token=$2::text::uuid AND a.finished_at IS NULL",
    ).bind(id).bind(lease).bind(reason).bind(at).execute(db).await?;
    Ok(())
}

pub async fn advertise(db: &mut PgConnection, claim: &Claim) -> Result<bool, Error> {
    Ok(query(
        "UPDATE public.task_attempts a SET data=a.data || jsonb_build_object('force_transport_stop',$6::text)
         FROM public.tasks t WHERE t.id=$1::text::uuid AND t.status='EXEC' AND NOT t.cancel_requested
           AND t.deleted_at IS NULL AND t.lease_token=$4::text::uuid AND a.lease_token=t.lease_token
           AND a.id=$2::text::uuid AND a.task_id=t.id AND a.worker_id=$5 AND t.lease_owner=$5
           AND a.status='CLAIMED' AND a.finished_at IS NULL AND a.data #>> '{agent_run,request_run_id}'=$3
           AND a.data->'agent_run'=t.data->'_agent_run_identity'",
    ).bind(&claim.task).bind(&claim.attempt).bind(&claim.run).bind(&claim.lease).bind(WORKER).bind(VERSION)
        .execute(db).await?.rows_affected() == 1)
}

pub struct Pending(String);

pub async fn pending(db: &mut PgConnection, claim: &Claim) -> Result<Option<Pending>, Error> {
    let sql = format!(
        "SELECT a.data->>'force_stop_request' FROM public.task_attempts a WHERE {OLD_ATTEMPT}"
    );
    Ok(query_scalar(&sql)
        .bind(&claim.task)
        .bind(&claim.attempt)
        .bind(&claim.run)
        .bind(&claim.lease)
        .bind(WORKER)
        .bind(VERSION)
        .fetch_optional(db)
        .await?
        .map(Pending))
}

pub enum Vote {
    Running,
    Closed,
    No,
}

pub async fn vote(tx: &mut Tx<'_>, claim: &Claim, request: &Pending) -> Result<Vote, Error> {
    let sql = format!(
        "SELECT a.id::text FROM public.task_attempts a WHERE {OLD_ATTEMPT}
                       AND a.data->>'force_stop_request'=$7 FOR NO KEY UPDATE"
    );
    if query_scalar::<_, String>(&sql)
        .bind(&claim.task)
        .bind(&claim.attempt)
        .bind(&claim.run)
        .bind(&claim.lease)
        .bind(WORKER)
        .bind(VERSION)
        .bind(&request.0)
        .fetch_optional(&mut **tx)
        .await?
        .is_none()
    {
        return Ok(Vote::No);
    }
    let row = query(
        "SELECT c.status, EXISTS (SELECT 1 FROM public.llm_provider_permits p WHERE p.call_id=c.id) AS permit
           FROM public.llm_calls c WHERE c.id=$1::text::uuid AND c.agent_run_id=c.id AND c.correlation_ref=$4
             AND c.task_id=$2::text::uuid AND c.task_attempt_id=$3::text::uuid AND c.deleted_at IS NULL
           FOR NO KEY UPDATE",
    ).bind(&claim.run).bind(&claim.task).bind(&claim.attempt).bind(WORKER).fetch_optional(&mut **tx).await?;
    let Some(row) = row else { return Ok(Vote::No) };
    Ok(
        match (
            row.try_get::<&str, _>("status")?,
            row.try_get::<bool, _>("permit")?,
        ) {
            ("running", true) => Vote::Running,
            ("completed" | "error" | "failed", false) => Vote::Closed,
            _ => Vote::No,
        },
    )
}

pub async fn acknowledge(tx: &mut Tx<'_>, claim: &Claim, request: &Pending) -> Result<(), Error> {
    let sql = format!(
        "UPDATE public.task_attempts a SET data=a.data || jsonb_build_object('force_stop_ack',$7::text)
         WHERE {OLD_ATTEMPT} AND a.data->>'force_stop_request'=$7
           AND EXISTS (SELECT 1 FROM public.llm_calls c WHERE c.id=$3::text::uuid AND c.agent_run_id=c.id
             AND c.task_id=a.task_id AND c.task_attempt_id=a.id AND c.correlation_ref=$5 AND c.deleted_at IS NULL
             AND (c.status IN ('completed','error','failed') OR c.status='cancelled' AND c.finish_reason='task_force_terminate')
             AND NOT EXISTS (SELECT 1 FROM public.llm_provider_permits p WHERE p.call_id=c.id))"
    );
    if query(&sql)
        .bind(&claim.task)
        .bind(&claim.attempt)
        .bind(&claim.run)
        .bind(&claim.lease)
        .bind(WORKER)
        .bind(VERSION)
        .bind(&request.0)
        .execute(&mut **tx)
        .await?
        .rows_affected()
        != 1
    {
        return Err(violation(
            "force-terminated Task lacks the old slot's transport receipt",
        ));
    }
    // ACK must never touch Task, including any subsequently acquired lease.
    Ok(())
}

fn violation(message: &str) -> Error {
    Error::Protocol(message.into())
}
