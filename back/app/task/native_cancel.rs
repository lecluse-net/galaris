//! Revisioned terminal cancellation of one Task, without archiving it or
//! treating the request as proof that an in-flight transport has stopped.

use galaris_database::{Error, PgConnection, Postgres, Row, Transaction, query, query_scalar};
use serde_json::Value;

use crate::{
    archive_stop::{self, STATE, Target},
    archive_transport::Transport,
    recent_read::{PUBLIC_FIELDS, project_row},
    scheduler_outcome::clock,
    standalone_execution::{Claim, WORKER},
    task_events::notify_update,
    timing,
};

type Tx<'a> = Transaction<'a, Postgres>;
const VERSION: &str = "native-task-cancel-stop/v1";
const CURRENT: &str = "t.id=$1::text::uuid AND t.deleted_at IS NULL
    AND t.lease_token=$4::text::uuid AND t.data #>> '{_agent_run_identity,request_run_id}'=$3
    AND a.id=$2::text::uuid AND a.task_id=t.id AND a.lease_token=t.lease_token
    AND a.worker_id=t.lease_owner AND a.status='CLAIMED' AND a.finished_at IS NULL
    AND a.data #>> '{agent_run,request_run_id}'=$3";

pub struct ResultView {
    pub task: Value,
    pub pending_stop: bool,
}

pub enum Rejection {
    NotFound,
    Revision(i32),
    InvalidPhase(String),
    Busy,
    Unsupported,
    Database(Error),
}

impl From<Error> for Rejection {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

pub async fn cancel(
    tx: &mut Tx<'_>,
    actor: i32,
    global: bool,
    id: &str,
    expected: i64,
    reason: &str,
) -> Result<ResultView, Rejection> {
    let sql = format!(
        "SELECT task.id::text, task.agent_id, task.revision, task.cancel_requested,
                coalesce(task.lease_expires_at > clock_timestamp(),false) AS live, {STATE}
         FROM public.tasks task
         WHERE task.id=$1::text::uuid AND task.deleted_at IS NULL AND task.agent_id IS NOT NULL
           AND ($3 OR EXISTS (
               SELECT 1 FROM public.agents a WHERE a.id=task.agent_id AND a.user_id=$2 AND a.deleted_at IS NULL
           )) FOR NO KEY UPDATE OF task"
    );
    let row = query(&sql)
        .bind(id)
        .bind(actor)
        .bind(global)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Rejection::NotFound)?;
    if !global && query_scalar::<_, i32>(
        "SELECT id FROM public.agents WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL FOR SHARE",
    ).bind(row.try_get::<i32, _>("agent_id")?).bind(actor).fetch_optional(&mut **tx).await?.is_none() {
        return Err(Rejection::NotFound);
    }
    let revision: i32 = row.try_get("revision")?;
    if i64::from(revision) != expected {
        return Err(Rejection::Revision(revision));
    }
    let target = Target::from_row(&row)?;
    if !matches!(
        target.phase.as_str(),
        "CREATE" | "PAUSE" | "PLAN" | "DISPATCH" | "EXEC"
    ) {
        return Err(Rejection::InvalidPhase(target.phase));
    }
    if row.try_get::<bool, _>("cancel_requested")? {
        return Err(Rejection::Busy);
    }

    let pending = match archive_stop::stop_transport(tx, &target).await? {
        Transport::Closed => {
            if let Some(lease) = target.lease.as_deref() {
                // In the claim-to-reservation gap no provider has started. A
                // durable success or an exact prior stop is also conclusive.
                // In contrast a missing/error receipt may remain ambiguous.
                if !settled_or_unsubmitted(tx, id, lease).await? {
                    return Err(Rejection::Unsupported);
                }
                close_attempt(tx, id, lease, None).await?;
            }
            false
        }
        Transport::Supported { attempt, run } if row.try_get::<bool, _>("live")? => {
            let Some(lease) = target.lease.as_deref() else {
                return Err(Rejection::Unsupported);
            };
            if !stage(tx, &attempt, &run, lease).await? {
                return Err(Rejection::Unsupported);
            }
            true
        }
        _ => return Err(Rejection::Unsupported),
    };
    let timing = timing::transition(
        target.timing,
        "ERROR",
        pending,
        false,
        false,
        None,
        clock(tx).await?,
    );
    ensure_one(query(
        "UPDATE public.tasks SET status='ERROR', last_error=$2, feedback=$2,
            next_attempt_at=NULL, paused=false, cancel_requested=$3,
            data=nullif((CASE WHEN jsonb_typeof(data)='object' THEN data ELSE '{}'::jsonb END)-'pause_reasons','{}'::jsonb),
            lease_token=CASE WHEN $3 THEN lease_token ELSE NULL END,
            lease_owner=CASE WHEN $3 THEN lease_owner ELSE NULL END,
            lease_expires_at=CASE WHEN $3 THEN lease_expires_at ELSE NULL END,
            lifecycle_timing=coalesce($4::jsonb,lifecycle_timing),
            revision=revision+1, updated_at=clock_timestamp(),updated_by=$5
         WHERE id=$1::text::uuid AND revision=$6",
    ).bind(id).bind(reason).bind(pending).bind(timing).bind(actor).bind(revision)
        .execute(&mut **tx).await?.rows_affected())?;
    notify_update(tx, id).await?;
    let sql = format!("SELECT {PUBLIC_FIELDS} FROM public.tasks task WHERE task.id=$1::text::uuid");
    let row = query(&sql).bind(id).fetch_one(&mut **tx).await?;
    Ok(ResultView {
        task: project_row(row)?,
        pending_stop: pending,
    })
}

async fn settled_or_unsubmitted(
    db: &mut PgConnection,
    task: &str,
    lease: &str,
) -> Result<bool, Error> {
    query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.task_attempts a
           WHERE a.task_id=$1::text::uuid AND a.lease_token=$2::text::uuid
             AND a.status='CLAIMED' AND a.finished_at IS NULL)
         AND NOT EXISTS (SELECT 1 FROM public.llm_calls c
           WHERE c.task_id=$1::text::uuid AND c.deleted_at IS NULL
             AND (c.status='running' OR EXISTS (SELECT 1 FROM public.llm_provider_permits p WHERE p.call_id=c.id)
               OR (c.task_attempt_id=(SELECT a.id FROM public.task_attempts a WHERE a.lease_token=$2::text::uuid)
                   AND NOT (coalesce(c.status='completed' AND nullif(c.upstream_request_id,'') IS NOT NULL,false)
                     OR coalesce(c.status='cancelled' AND c.finish_reason IN ('task_pause','manual_call_recovery'),false)))))",
    ).bind(task).bind(lease).fetch_one(db).await
}

pub async fn advertise(db: &mut PgConnection, claim: &Claim) -> Result<bool, Error> {
    let sql = format!(
        "UPDATE public.task_attempts a SET data=a.data || jsonb_build_object('cancel_transport_stop',$5::text)
         FROM public.tasks t WHERE {CURRENT} AND t.status='EXEC' AND NOT t.cancel_requested"
    );
    Ok(query(&sql)
        .bind(&claim.task)
        .bind(&claim.attempt)
        .bind(&claim.run)
        .bind(&claim.lease)
        .bind(VERSION)
        .execute(db)
        .await?
        .rows_affected()
        == 1)
}

async fn stage(
    db: &mut PgConnection,
    attempt: &str,
    run: &str,
    lease: &str,
) -> Result<bool, Error> {
    Ok(query(
        "UPDATE public.task_attempts SET data=data || jsonb_build_object(
            'cancel_stop_request',pg_catalog.gen_random_uuid()::text,'cancel_stop_run',$3::text,'cancel_stop_lease',$4::text)
         WHERE id=$1::text::uuid AND data->>'cancel_transport_stop'=$2
           AND data #>> '{agent_run,request_run_id}'=$3 AND lease_token=$4::text::uuid
           AND NOT data ? 'cancel_stop_request' AND status='CLAIMED' AND finished_at IS NULL",
    ).bind(attempt).bind(VERSION).bind(run).bind(lease).execute(db).await?.rows_affected() == 1)
}

/// A separate archival operation must not take over a pending cancel lease.
pub(super) async fn owns_pending(
    db: &mut PgConnection,
    task: &str,
    lease: &str,
) -> Result<bool, Error> {
    query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.task_attempts WHERE task_id=$1::text::uuid
          AND lease_token=$2::text::uuid AND status='CLAIMED' AND finished_at IS NULL
          AND data->>'cancel_transport_stop'=$3 AND data->>'cancel_stop_lease'=$2
          AND jsonb_typeof(data->'cancel_stop_request')='string'
          AND data->>'cancel_stop_ack' IS DISTINCT FROM data->>'cancel_stop_request')",
    )
    .bind(task)
    .bind(lease)
    .bind(VERSION)
    .fetch_one(db)
    .await
}

pub struct Pending(String);

pub async fn pending(db: &mut PgConnection, claim: &Claim) -> Result<Option<Pending>, Error> {
    let sql = format!(
        "SELECT a.data->>'cancel_stop_request' FROM public.tasks t JOIN public.task_attempts a ON a.task_id=t.id
         WHERE {CURRENT} AND t.status='ERROR' AND t.cancel_requested
           AND a.data->>'cancel_transport_stop'=$5 AND a.data->>'cancel_stop_run'=$3
           AND a.data->>'cancel_stop_lease'=$4 AND jsonb_typeof(a.data->'cancel_stop_request')='string'
           AND a.data->>'cancel_stop_ack' IS DISTINCT FROM a.data->>'cancel_stop_request'"
    );
    Ok(query_scalar(&sql)
        .bind(&claim.task)
        .bind(&claim.attempt)
        .bind(&claim.run)
        .bind(&claim.lease)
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

/// The committed terminal command already revoked execution authority. Recheck
/// only the exact old slot and request; this worker performs no new user action.
pub async fn vote(tx: &mut Tx<'_>, claim: &Claim, request: &Pending) -> Result<Vote, Error> {
    let sql = format!(
        "WITH owner AS MATERIALIZED (
            SELECT id,status,lease_token,lease_owner,deleted_at,data,cancel_requested
              FROM public.tasks WHERE id=$1::text::uuid AND cancel_requested FOR NO KEY UPDATE
         ) SELECT a.id::text FROM owner t JOIN public.task_attempts a ON a.task_id=t.id
         WHERE {CURRENT} AND t.status='ERROR' AND a.data->>'cancel_transport_stop'=$5
           AND a.data->>'cancel_stop_request'=$6 AND a.data->>'cancel_stop_run'=$3
           AND a.data->>'cancel_stop_lease'=$4 AND a.data->>'cancel_stop_ack' IS DISTINCT FROM $6
         FOR NO KEY UPDATE OF a"
    );
    if query_scalar::<_, String>(&sql)
        .bind(&claim.task)
        .bind(&claim.attempt)
        .bind(&claim.run)
        .bind(&claim.lease)
        .bind(VERSION)
        .bind(&request.0)
        .fetch_optional(&mut **tx)
        .await?
        .is_none()
    {
        return Ok(Vote::No);
    }
    let row = query(
        "SELECT c.status, EXISTS (
             SELECT 1 FROM public.llm_provider_permits p WHERE p.call_id=c.id) AS permit
         FROM public.llm_calls c WHERE c.id=$1::text::uuid AND c.agent_run_id=c.id
           AND c.task_id=$2::text::uuid AND c.task_attempt_id=$3::text::uuid
           AND c.correlation_ref=$4 AND c.deleted_at IS NULL FOR NO KEY UPDATE",
    )
    .bind(&claim.run)
    .bind(&claim.task)
    .bind(&claim.attempt)
    .bind(WORKER)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else { return Ok(Vote::No) };
    Ok(
        match (
            row.try_get::<&str, _>("status")?,
            row.try_get::<bool, _>("permit")?,
        ) {
            ("running", true) => Vote::Running,
            ("completed" | "failed" | "error", false) => Vote::Closed,
            _ => Vote::No,
        },
    )
}

pub async fn acknowledge(tx: &mut Tx<'_>, claim: &Claim, request: &Pending) -> Result<(), Error> {
    let received: bool = query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.llm_calls c WHERE c.id=$1::text::uuid AND c.agent_run_id=c.id
           AND c.task_id=$2::text::uuid AND c.task_attempt_id=$3::text::uuid AND c.correlation_ref=$4
           AND c.deleted_at IS NULL AND (c.status IN ('completed','error','failed')
               OR (c.status='cancelled' AND c.finish_reason='task_cancel'))
           AND NOT EXISTS (SELECT 1 FROM public.llm_provider_permits p WHERE p.call_id=c.id))",
    ).bind(&claim.run).bind(&claim.task).bind(&claim.attempt).bind(WORKER).fetch_one(&mut **tx).await?;
    if !received {
        return Err(violation(
            "standalone Task cancellation lacks a physical receipt",
        ));
    }
    close_attempt(tx, &claim.task, &claim.lease, Some(&request.0)).await?;
    ensure_one(query(
        "UPDATE public.tasks SET lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL,cancel_requested=false,
             revision=revision+1,updated_at=clock_timestamp()
         WHERE id=$1::text::uuid AND lease_token=$2::text::uuid AND status='ERROR' AND cancel_requested",
    ).bind(&claim.task).bind(&claim.lease).execute(&mut **tx).await?.rows_affected())?;
    notify_update(tx, &claim.task).await?;
    crate::tree_control::wake(tx, "wake").await
}

async fn close_attempt(
    db: &mut PgConnection,
    task: &str,
    lease: &str,
    operation: Option<&str>,
) -> Result<(), Error> {
    ensure_one(query(
        "UPDATE public.task_attempts a SET status='CANCELLED',finished_at=clock_timestamp(),retryable=false,
            data=(CASE WHEN a.data #>> '{call_recovery,state}'='requested'
                   THEN jsonb_set(a.data,'{call_recovery,state}',to_jsonb('refused'::text))
                 ELSE coalesce(a.data,'{}'::jsonb) END)
                 || jsonb_build_object('local_execution_stopped',true)
                 || CASE WHEN $3::text IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('cancel_stop_ack',$3::text) END
         WHERE a.task_id=$1::text::uuid AND a.lease_token=$2::text::uuid AND a.status='CLAIMED' AND a.finished_at IS NULL
           AND ($3::text IS NULL OR (a.data->>'cancel_stop_request'=$3 AND a.data->>'cancel_stop_lease'=$2))",
    ).bind(task).bind(lease).bind(operation).execute(db).await?.rows_affected())
}

fn ensure_one(affected: u64) -> Result<(), Error> {
    if affected != 1 {
        return Err(violation(
            "Task cancellation lost its exact lease or revision",
        ));
    }
    Ok(())
}

fn violation(message: &str) -> Error {
    Error::Protocol(message.into())
}
