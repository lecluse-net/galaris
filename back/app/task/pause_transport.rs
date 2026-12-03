//! Durable request and completion of the standalone Task's human pause.
//!
//! The HTTP hold is not a physical stop. Only the exact worker may record a
//! stop after closing its transport, or preserve a receipt that already won.

use galaris_database::{Error, PgConnection, Postgres, Row, Transaction, query, query_scalar};
use galaris_user::access::AccessIdentity;
use serde_json::Value;

use crate::{
    native_call_recovery::Authority,
    scheduler_outcome::clock,
    standalone_execution::{Claim, RequesterPolicy, WORKER},
    timing, tree_control,
};

type Tx<'a> = Transaction<'a, Postgres>;
const VERSION: &str = "native-task-pause-stop/v1";
const CURRENT: &str = "t.id=$1::text::uuid AND t.deleted_at IS NULL AND t.status='EXEC'
    AND t.lease_token=$4::text::uuid AND t.data #>> '{_agent_run_identity,request_run_id}'=$3
    AND a.id=$2::text::uuid AND a.task_id=t.id AND a.lease_token=t.lease_token
    AND a.worker_id=t.lease_owner AND a.status='CLAIMED' AND a.finished_at IS NULL
    AND a.data #>> '{agent_run,request_run_id}'=$3";

pub async fn advertise(db: &mut PgConnection, claim: &Claim) -> Result<bool, Error> {
    let sql = format!(
        "UPDATE public.task_attempts a SET data=a.data || jsonb_build_object('pause_transport_stop',$5::text)
         FROM public.tasks t WHERE {CURRENT} AND NOT t.cancel_requested"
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ControlState {
    Available,
    Pending,
    Closed,
    Busy,
    Unsupported,
}

/// Observe only the exact attempt of the already locked Task. An old binary,
/// a different lease, and a slot with an ambiguous or settled receipt are not
/// evidence of a live transport we could stop.
pub(super) async fn control_state(
    db: &mut PgConnection,
    task: &str,
    lease: &str,
) -> Result<ControlState, Error> {
    let row = query(
        "SELECT t.cancel_requested, t.lease_expires_at > clock_timestamp() AS live,
                a.data->>'pause_transport_stop' AS capability,
                a.data->>'pause_stop_request' AS operation,
                a.data->>'pause_stop_ack' AS ack,
                a.data->>'pause_stop_refused' AS refused,
                (a.data #>> '{pause_stop_authority,lease_token}')=$2 AS exact_request,
                c.status AS call_status,
                EXISTS (SELECT 1 FROM public.llm_provider_permits p WHERE p.call_id=c.id) AS provider_permit
           FROM public.tasks t JOIN public.task_attempts a ON a.task_id=t.id AND a.lease_token=t.lease_token
           JOIN public.llm_calls c ON c.task_attempt_id=a.id AND c.task_id=t.id
                AND c.id::text=a.data #>> '{agent_run,request_run_id}' AND c.agent_run_id=c.id
                AND c.correlation_ref=$3 AND c.deleted_at IS NULL
          WHERE t.id=$1::text::uuid AND t.status='EXEC' AND t.lease_token=$2::text::uuid
            AND t.lease_owner=$3 AND a.worker_id=$3 AND a.phase='EXEC'
            AND a.status='CLAIMED' AND a.finished_at IS NULL
            AND a.data #>> '{agent_run,task_admission}'=$3
            AND t.data #> '{_agent_run_identity}'=a.data->'agent_run'
          FOR NO KEY UPDATE OF a NOWAIT",
    ).bind(task).bind(lease).bind(WORKER).fetch_optional(db).await?;
    let Some(row) = row else {
        return Ok(ControlState::Unsupported);
    };
    if row.try_get::<Option<&str>, _>("capability")? != Some(VERSION) {
        return Ok(ControlState::Unsupported);
    }
    let operation: Option<&str> = row.try_get("operation")?;
    let ack: Option<&str> = row.try_get("ack")?;
    let refused: Option<&str> = row.try_get("refused")?;
    let live = row.try_get::<Option<bool>, _>("live")? == Some(true);
    let cancel = row.try_get::<bool, _>("cancel_requested")?;
    let status: &str = row.try_get("call_status")?;
    if operation.is_some() && row.try_get::<Option<bool>, _>("exact_request")? == Some(true) {
        if operation == ack
            && !live
            && !cancel
            && status != "running"
            && !row.try_get::<bool, _>("provider_permit")?
        {
            return Ok(ControlState::Closed);
        }
        if cancel && operation != refused && operation != ack {
            // A disappeared owner is not a closure receipt. Do not release
            // an expired, possibly submitted slot through the resume route.
            return Ok(if live {
                ControlState::Pending
            } else {
                ControlState::Busy
            });
        }
    }
    if cancel || status != "running" {
        return Ok(ControlState::Busy);
    }
    Ok(if live {
        ControlState::Available
    } else {
        ControlState::Unsupported
    })
}

/// Bind the new request to the credential, run and exact lease. The caller
/// writes the user hold and cancel flag in this same transaction.
pub(super) async fn stage(
    db: &mut PgConnection,
    task: &str,
    lease: &str,
    actor: &AccessIdentity,
    global: bool,
    added_user_hold: bool,
) -> Result<(), Error> {
    let row = query(
        "SELECT id::text, data #>> '{agent_run,request_run_id}' AS run,
                pg_catalog.gen_random_uuid()::text AS operation
           FROM public.task_attempts WHERE task_id=$1::text::uuid AND lease_token=$2::text::uuid",
    )
    .bind(task)
    .bind(lease)
    .fetch_one(&mut *db)
    .await?;
    let operation: String = row.try_get("operation")?;
    let proof = serde_json::to_value(Authority {
        user_id: actor.user_id,
        role_id: actor.role_id,
        assignment_id: actor.assignment_id,
        global,
        credential: actor.bound_credential().clone(),
        lease_token: lease.into(),
        run_id: row.try_get("run")?,
        request_id: operation.clone(),
        version: 1,
    })
    .map_err(|_| violation("invalid Task pause authority"))?;
    let written = query(
        "UPDATE public.task_attempts SET data=data || jsonb_build_object(
             'pause_stop_request',$2::text,'pause_stop_authority',$3::jsonb,'pause_added_user_hold',$4::boolean)
         WHERE id=$1::text::uuid",
    ).bind(row.try_get::<&str, _>("id")?).bind(operation).bind(proof).bind(added_user_hold)
        .execute(db).await?;
    ensure_one(written.rows_affected())
}

pub struct Pending {
    operation: String,
    proof: Value,
    added_user_hold: bool,
}

pub async fn pending(db: &mut PgConnection, claim: &Claim) -> Result<Option<Pending>, Error> {
    let sql = format!(
        "SELECT a.data->>'pause_stop_request' AS operation, a.data->'pause_stop_authority' AS proof,
                a.data->'pause_added_user_hold'='true'::jsonb AS added
         FROM public.tasks t JOIN public.task_attempts a ON a.task_id=t.id
         WHERE {CURRENT} AND t.cancel_requested AND a.data->>'pause_transport_stop'=$5
           AND a.data #>> '{{pause_stop_authority,lease_token}}'=$4
           AND jsonb_typeof(a.data->'pause_stop_request')='string'
           AND a.data->>'pause_stop_ack' IS DISTINCT FROM a.data->>'pause_stop_request'
           AND a.data->>'pause_stop_refused' IS DISTINCT FROM a.data->>'pause_stop_request'"
    );
    query(&sql)
        .bind(&claim.task)
        .bind(&claim.attempt)
        .bind(&claim.run)
        .bind(&claim.lease)
        .bind(VERSION)
        .fetch_optional(db)
        .await?
        .map(|row| {
            Ok(Pending {
                operation: row.try_get("operation")?,
                proof: row.try_get("proof")?,
                added_user_hold: row.try_get("added")?,
            })
        })
        .transpose()
}

pub enum Vote {
    Running,
    Closed,
    No,
}

/// Acquire account/grants first, then Task, attempt and physical call. A
/// late command never closes a replacement lease, even for the same run.
pub async fn vote<P: RequesterPolicy>(
    tx: &mut Tx<'_>,
    claim: &Claim,
    request: &Pending,
) -> Result<Vote, Error> {
    let authorized = match serde_json::from_value::<Authority>(request.proof.clone()) {
        Ok(proof)
            if proof.lease_token == claim.lease
                && proof.run_id == claim.run
                && proof.request_id == request.operation
                && proof.version == 1
                && P::allow_recovery(tx, &proof).await? =>
        {
            Some(proof)
        }
        _ => None,
    };
    let sql = format!(
        "WITH owner AS MATERIALIZED (
            SELECT id,status,lease_token,lease_owner,deleted_at,data,cancel_requested,agent_id
              FROM public.tasks WHERE id=$1::text::uuid AND cancel_requested FOR NO KEY UPDATE
         ) SELECT t.agent_id FROM owner t JOIN public.task_attempts a ON a.task_id=t.id
         WHERE {CURRENT} AND a.data->>'pause_transport_stop'=$5
           AND a.data->>'pause_stop_request'=$6 AND a.data->'pause_stop_authority'=$7
           AND a.data->>'pause_stop_ack' IS DISTINCT FROM $6
           AND a.data->>'pause_stop_refused' IS DISTINCT FROM $6
         FOR NO KEY UPDATE OF a"
    );
    let Some(agent) = query_scalar::<_, i32>(&sql)
        .bind(&claim.task)
        .bind(&claim.attempt)
        .bind(&claim.run)
        .bind(&claim.lease)
        .bind(VERSION)
        .bind(&request.operation)
        .bind(&request.proof)
        .fetch_optional(&mut **tx)
        .await?
    else {
        return Ok(Vote::No);
    };
    if let Some(proof) = authorized
        && (proof.global || query_scalar::<_, i32>(
            "SELECT id FROM public.agents WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL FOR SHARE NOWAIT",
        ).bind(agent).bind(proof.user_id).fetch_optional(&mut **tx).await?.is_some())
    {
        // Even a completed network request is not evidence until the exact
        // provider row is settled and its concurrency permit is released.
        let receipt = query(
            "SELECT c.status, EXISTS (
               SELECT 1 FROM public.llm_provider_permits p WHERE p.call_id=c.id) AS permit
             FROM public.llm_calls c WHERE c.id=$1::text::uuid AND c.agent_run_id=c.id
               AND c.task_id=$2::text::uuid AND c.task_attempt_id=$3::text::uuid
               AND c.correlation_ref=$4 AND c.deleted_at IS NULL FOR NO KEY UPDATE",
        ).bind(&claim.run).bind(&claim.task).bind(&claim.attempt).bind(WORKER)
            .fetch_optional(&mut **tx).await?;
        if let Some(row) = receipt {
            return Ok(match (row.try_get::<&str,_>("status")?, row.try_get::<bool,_>("permit")?) {
                ("running", true) => Vote::Running,
                ("completed" | "failed" | "error", false) => Vote::Closed,
                _ => Vote::No,
            });
        }
        return Ok(Vote::No);
    }

    ensure_one(query(
        "UPDATE public.task_attempts SET data=data || jsonb_build_object('pause_stop_refused',$2::text)
         WHERE id=$1::text::uuid",
    ).bind(&claim.attempt).bind(&request.operation).execute(&mut **tx).await?.rows_affected())?;
    release_provisional_hold(tx, claim, request.added_user_hold).await?;
    Ok(Vote::No)
}

/// Require an immutable, permit-free physical receipt in the same commit as
/// the ACK. Run/attempt stay intact so resume can consume precisely that slot.
pub async fn acknowledge(tx: &mut Tx<'_>, claim: &Claim, pending: &Pending) -> Result<(), Error> {
    let sql = format!(
        "UPDATE public.task_attempts a SET data=(CASE WHEN a.data #>> '{{call_recovery,state}}'='requested'
                 AND a.data #>> '{{call_recovery,run_id}}'=$3
             THEN jsonb_set(a.data,'{{call_recovery,state}}',to_jsonb('refused'::text)) ELSE a.data END)
             || jsonb_build_object('pause_stop_ack',$6::text)
          FROM public.tasks t WHERE {CURRENT} AND t.cancel_requested
            AND a.data->>'pause_transport_stop'=$5 AND a.data->>'pause_stop_request'=$6
            AND a.data->'pause_stop_authority'=$7
            AND EXISTS (SELECT 1 FROM public.llm_calls c WHERE c.id=$3::text::uuid AND c.agent_run_id=c.id
                 AND c.task_id=t.id AND c.task_attempt_id=a.id AND c.correlation_ref=$8 AND c.deleted_at IS NULL
                 AND (c.status IN ('completed','failed','error') OR (c.status='cancelled' AND c.finish_reason='task_pause'))
                 AND NOT EXISTS (SELECT 1 FROM public.llm_provider_permits p WHERE p.call_id=c.id))"
    );
    ensure_one(
        query(&sql)
            .bind(&claim.task)
            .bind(&claim.attempt)
            .bind(&claim.run)
            .bind(&claim.lease)
            .bind(VERSION)
            .bind(&pending.operation)
            .bind(&pending.proof)
            .bind(WORKER)
            .execute(&mut **tx)
            .await?
            .rows_affected(),
    )?;
    let row =
        query("SELECT paused, data, lifecycle_timing FROM public.tasks WHERE id=$1::text::uuid")
            .bind(&claim.task)
            .fetch_one(&mut **tx)
            .await?;
    let paused: bool = row.try_get("paused")?;
    let data: Option<Value> = row.try_get("data")?;
    let at = clock(tx).await?;
    let timing = timing::transition(
        row.try_get("lifecycle_timing")?,
        "EXEC",
        false,
        paused,
        user_held(data.as_ref()),
        None,
        at,
    );
    ensure_one(query(
        "UPDATE public.tasks SET lease_expires_at=$3::text::timestamptz, cancel_requested=false,
                 lifecycle_timing=coalesce($4::jsonb,lifecycle_timing), revision=revision+1, updated_at=clock_timestamp()
         WHERE id=$1::text::uuid AND lease_token=$2::text::uuid AND cancel_requested",
    ).bind(&claim.task).bind(&claim.lease).bind(at.to_rfc3339()).bind(timing)
        .execute(&mut **tx).await?.rows_affected())?;
    crate::task_events::notify_update(tx, &claim.task).await?;
    if !paused {
        tree_control::wake(tx, &format!("resume:{}", claim.task)).await?;
    }
    Ok(())
}

async fn release_provisional_hold(
    tx: &mut Tx<'_>,
    claim: &Claim,
    remove: bool,
) -> Result<(), Error> {
    let row =
        query("SELECT paused, data, lifecycle_timing FROM public.tasks WHERE id=$1::text::uuid")
            .bind(&claim.task)
            .fetch_one(&mut **tx)
            .await?;
    let mut data: Value = row
        .try_get::<Option<Value>, _>("data")?
        .unwrap_or(Value::Null);
    let mut paused: bool = row.try_get("paused")?;
    if remove && let Some(reasons) = data.get_mut("pause_reasons").and_then(Value::as_array_mut) {
        reasons.retain(|reason| reason.as_str() != Some("user"));
        paused = !reasons.is_empty();
        if !paused && let Some(object) = data.as_object_mut() {
            object.remove("pause_reasons");
        }
    }
    let timing = timing::transition(
        row.try_get("lifecycle_timing")?,
        "EXEC",
        true,
        paused,
        user_held(Some(&data)),
        None,
        clock(tx).await?,
    );
    ensure_one(query(
        "UPDATE public.tasks SET cancel_requested=false, paused=$3, data=$4,
                 lifecycle_timing=coalesce($5::jsonb,lifecycle_timing), revision=revision+1, updated_at=clock_timestamp()
         WHERE id=$1::text::uuid AND lease_token=$2::text::uuid AND cancel_requested",
    ).bind(&claim.task).bind(&claim.lease).bind(paused).bind(data).bind(timing)
        .execute(&mut **tx).await?.rows_affected())?;
    crate::task_events::notify_update(tx, &claim.task).await?;
    Ok(())
}

fn user_held(data: Option<&Value>) -> bool {
    data.and_then(|data| data["pause_reasons"].as_array())
        .is_some_and(|reasons| reasons.iter().any(|reason| reason.as_str() == Some("user")))
}

fn ensure_one(affected: u64) -> Result<(), Error> {
    if affected != 1 {
        return Err(violation(
            "standalone Task pause lost its exact lease fence",
        ));
    }
    Ok(())
}

fn violation(message: &str) -> Error {
    Error::Protocol(message.into())
}
