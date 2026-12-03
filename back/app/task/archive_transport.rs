//! Durable request and local transport-close receipt for one native Task claim.

use galaris_database::{
    Error, PgConnection, PgPool, Postgres, Row, Transaction, query, query_scalar,
};
use galaris_user::access::AccessIdentity;
use serde_json::Value;

use crate::{
    native_call_recovery::Authority,
    standalone_execution::{Claim, RequesterPolicy, WORKER},
};

type Tx<'a> = Transaction<'a, Postgres>;
const VERSION: &str = "native-task-archive-stop/v1";
const CURRENT: &str = "task.id=$1::text::uuid AND task.deleted_at IS NULL AND task.status='EXEC'
    AND task.lease_token=$4::text::uuid AND task.data #>> '{_agent_run_identity,request_run_id}'=$3
    AND attempt.id=$2::text::uuid AND attempt.task_id=task.id AND attempt.lease_token=task.lease_token
    AND attempt.worker_id=task.lease_owner AND attempt.status='CLAIMED' AND attempt.finished_at IS NULL
    AND attempt.data #>> '{agent_run,request_run_id}'=$3";

/// Called in the physical admission transaction before the reservation is
/// visible. Only a runtime that owns the physical future can advertise this.
pub async fn advertise(db: &mut PgConnection, claim: &Claim) -> Result<bool, Error> {
    let sql = format!(
        "UPDATE public.task_attempts AS attempt SET data=attempt.data || jsonb_build_object('archive_transport_stop',$5::text)
         FROM public.tasks AS task WHERE {CURRENT} AND NOT task.cancel_requested"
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

pub struct Pending {
    operation: String,
    proof: Value,
}

/// Observing an instruction is not authority to close or settle it.
pub async fn pending(db: &mut PgConnection, claim: &Claim) -> Result<Option<Pending>, Error> {
    let sql = format!(
        "SELECT attempt.data->>'archive_stop_request' AS operation,
                coalesce(attempt.data->'archive_stop_authority','null'::jsonb) AS proof
           FROM public.tasks AS task JOIN public.task_attempts AS attempt ON attempt.task_id=task.id
         WHERE {CURRENT} AND task.cancel_requested AND attempt.data->>'archive_transport_stop'=$5
           AND jsonb_typeof(attempt.data->'archive_stop_request')='string'
           AND attempt.data->>'archive_stop_refused' IS DISTINCT FROM attempt.data->>'archive_stop_request'
           AND attempt.data->>'archive_stop_ack' IS DISTINCT FROM attempt.data->>'archive_stop_request'"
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
            })
        })
        .transpose()
}

/// Revalidate the initiating credential and management scope before dropping
/// the sole transport. Hold Task then attempt until the worker records closure.
pub async fn lock_requested<P: RequesterPolicy>(
    tx: &mut Tx<'_>,
    claim: &Claim,
    request: &Pending,
) -> Result<bool, Error> {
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
              FROM public.tasks WHERE id=$1::text::uuid AND cancel_requested
              FOR NO KEY UPDATE
         ) SELECT task.agent_id FROM owner AS task JOIN public.task_attempts AS attempt ON attempt.task_id=task.id
         WHERE {CURRENT} AND attempt.data->>'archive_transport_stop'=$5
           AND attempt.data->>'archive_stop_request'=$6
           AND attempt.data->>'archive_stop_ack' IS DISTINCT FROM $6
           AND attempt.data->>'archive_stop_refused' IS DISTINCT FROM $6
           AND coalesce(attempt.data->'archive_stop_authority','null'::jsonb)=$7
         FOR NO KEY UPDATE OF attempt"
    );
    let Some(Some(agent)) = query_scalar::<_, Option<i32>>(&sql)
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
        return Ok(false);
    };
    if let Some(proof) = authorized
        && (proof.global || query_scalar::<_, i32>(
            "SELECT id FROM public.agents WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL FOR SHARE NOWAIT",
        ).bind(agent).bind(proof.user_id).fetch_optional(&mut **tx).await?.is_some())
    {
        return Ok(true);
    }
    // This exact request owns the flag. Keep the transport going, and never
    // undo the flag of an independent or superseding control operation.
    query(
        "UPDATE public.task_attempts SET data=data || jsonb_build_object('archive_stop_refused',$2::text)
          WHERE id=$1::text::uuid",
    ).bind(&claim.attempt).bind(&request.operation).execute(&mut **tx).await?;
    query(
        "UPDATE public.tasks SET cancel_requested=false WHERE id=$1::text::uuid AND lease_token=$2::text::uuid",
    ).bind(&claim.task).bind(&claim.lease).execute(&mut **tx).await?;
    Ok(false)
}

/// Only a closed, exact standalone ledger and released provider permit can
/// be acknowledged. The caller must own the transport and hold both fences.
pub async fn acknowledge_transport_closed(
    tx: &mut Tx<'_>,
    claim: &Claim,
    request: &Pending,
) -> Result<bool, Error> {
    let sql = format!(
        "UPDATE public.task_attempts AS attempt
            SET data=(CASE WHEN attempt.data #>> '{{call_recovery,state}}'='requested'
                               AND attempt.data #>> '{{call_recovery,run_id}}'=$3
                        THEN jsonb_set(attempt.data,'{{call_recovery,state}}',to_jsonb('refused'::text))
                        ELSE attempt.data END) || jsonb_build_object('archive_stop_ack',$6::text)
           FROM public.tasks AS task WHERE {CURRENT} AND task.cancel_requested
           AND attempt.data->>'archive_transport_stop'=$5
           AND attempt.data->>'archive_stop_request'=$6 AND attempt.data->'archive_stop_authority'=$7
           AND EXISTS (SELECT 1 FROM public.llm_calls call WHERE call.id=$3::text::uuid
                 AND call.task_attempt_id=attempt.id AND call.task_id=task.id AND call.agent_run_id=call.id
                 AND call.status='cancelled' AND call.finish_reason='task_archive' AND call.deleted_at IS NULL
                 AND NOT EXISTS (SELECT 1 FROM public.llm_provider_permits permit WHERE permit.call_id=call.id))"
    );
    Ok(query(&sql)
        .bind(&claim.task)
        .bind(&claim.attempt)
        .bind(&claim.run)
        .bind(&claim.lease)
        .bind(VERSION)
        .bind(&request.operation)
        .bind(&request.proof)
        .execute(&mut **tx)
        .await?
        .rows_affected()
        == 1)
}

pub(super) enum Transport {
    Closed,
    Supported { attempt: String, run: String },
    Unsupported,
}

/// Task is already locked. Lock its exact attempt and inspect the physical
/// slot. An old binary with the same worker name cannot prove a local closure.
pub(super) async fn inspect(
    db: &mut PgConnection,
    task: &str,
    lease: &str,
) -> Result<Transport, Error> {
    let row = query(
        "SELECT attempt.id::text, attempt.data #>> '{agent_run,request_run_id}' AS run,
                task.cancel_requested, task.status='EXEC' AS executable,
                attempt.status='CLAIMED' AND attempt.finished_at IS NULL AS claimed,
                attempt.data->>'archive_stop_request' AS operation,
                attempt.data->>'archive_stop_refused' AS refused,
                attempt.data->>'archive_transport_stop' AS capability,
                (SELECT count(*) FROM public.llm_calls AS call
                  WHERE call.task_attempt_id=attempt.id AND call.deleted_at IS NULL AND call.status='running') AS running,
                EXISTS (SELECT 1 FROM public.llm_calls AS call WHERE call.task_attempt_id=attempt.id
                  AND call.task_id=task.id AND call.deleted_at IS NULL AND call.status='running'
                  AND call.id::text=attempt.data #>> '{agent_run,request_run_id}'
                  AND call.agent_run_id=call.id AND call.correlation_ref=$3) AS exact_slot
           FROM public.task_attempts AS attempt JOIN public.tasks AS task ON task.id=attempt.task_id
          WHERE task.id=$1::text::uuid AND attempt.lease_token=$2::text::uuid AND task.lease_token=attempt.lease_token
            AND attempt.worker_id=$3 AND attempt.phase='EXEC'
            AND attempt.data #>> '{agent_run,task_admission}'=$3
            AND attempt.data #>> '{agent_run,request_run_id}'=task.data #>> '{_agent_run_identity,request_run_id}'
          FOR NO KEY UPDATE OF attempt NOWAIT",
    ).bind(task).bind(lease).bind(WORKER).fetch_optional(db).await?;
    let Some(row) = row else {
        return Ok(Transport::Unsupported);
    };
    let running: i64 = row.try_get("running")?;
    if running == 0 {
        return Ok(Transport::Closed);
    }
    let request: Option<String> = row.try_get("operation")?;
    let refused: Option<String> = row.try_get("refused")?;
    if running != 1
        || !row.try_get::<bool, _>("exact_slot")?
        || !row.try_get::<bool, _>("executable")?
        || !row.try_get::<bool, _>("claimed")?
        || row.try_get::<Option<&str>, _>("capability")? != Some(VERSION)
        || (row.try_get::<bool, _>("cancel_requested")?
            && (request.is_none() || request == refused))
    {
        return Ok(Transport::Unsupported);
    }
    Ok(Transport::Supported {
        attempt: row.try_get("id")?,
        run: row.try_get("run")?,
    })
}

pub struct StopReceipt {
    attempt: String,
    operation: String,
}

/// Stage just the request under the already held Task/attempt locks. Never
/// replace a currently pending request or take over another control's flag.
pub(super) async fn request(
    db: &mut PgConnection,
    task: &str,
    attempt: String,
    run: &str,
    lease: &str,
    actor: &AccessIdentity,
    global: bool,
) -> Result<StopReceipt, Error> {
    let existing: Option<String> = query_scalar(
        "SELECT data->>'archive_stop_request' FROM public.task_attempts
          WHERE id=$1::text::uuid AND data->>'archive_stop_request' IS DISTINCT FROM data->>'archive_stop_refused'",
    ).bind(&attempt).fetch_optional(&mut *db).await?;
    if let Some(operation) = existing {
        return Ok(StopReceipt { attempt, operation });
    }
    let operation: String = query_scalar("SELECT pg_catalog.gen_random_uuid()::text")
        .fetch_one(&mut *db)
        .await?;
    let proof = serde_json::to_value(Authority {
        user_id: actor.user_id,
        role_id: actor.role_id,
        assignment_id: actor.assignment_id,
        global,
        credential: actor.bound_credential().clone(),
        lease_token: lease.into(),
        run_id: run.into(),
        request_id: operation.clone(),
        version: 1,
    })
    .map_err(|_| Error::Protocol("invalid archive authority binding".into()))?;
    let stored = query(
        "UPDATE public.task_attempts SET data=data || jsonb_build_object(
                'archive_stop_request',$4::text,'archive_stop_authority',$5::jsonb)
          WHERE id=$2::text::uuid AND task_id=$1::text::uuid AND data->>'archive_transport_stop'=$3",
    ).bind(task).bind(&attempt).bind(VERSION).bind(&operation).bind(proof).execute(&mut *db).await?;
    let marked = query(
        "UPDATE public.tasks SET cancel_requested=true
          WHERE id=$1::text::uuid AND lease_token=$2::text::uuid AND NOT cancel_requested",
    )
    .bind(task)
    .bind(lease)
    .execute(db)
    .await?;
    if stored.rows_affected() != 1 || marked.rows_affected() != 1 {
        return Err(Error::Protocol(
            "archive request lost its Task fence".into(),
        ));
    }
    Ok(StopReceipt { attempt, operation })
}

pub enum Status {
    Pending,
    Closed,
    Refused,
}

impl StopReceipt {
    pub async fn status(&self, pool: &PgPool) -> Result<Status, Error> {
        let row = query(
            "SELECT data->>'archive_stop_ack'=$2 AS ack,
                    data->>'archive_stop_refused'=$2 AS refused,
                    EXISTS (SELECT 1 FROM public.llm_calls call
                        WHERE call.task_attempt_id=attempt.id AND call.deleted_at IS NULL AND call.status<>'running'
                          AND NOT EXISTS (SELECT 1 FROM public.llm_provider_permits permit WHERE permit.call_id=call.id)
                    ) AS finished
               FROM public.task_attempts AS attempt WHERE id=$1::text::uuid AND data->>'archive_stop_request'=$2",
        ).bind(&self.attempt).bind(&self.operation).fetch_optional(pool).await?;
        let Some(row) = row else {
            return Ok(Status::Refused);
        };
        if row.try_get::<Option<bool>, _>("refused")? == Some(true) {
            return Ok(Status::Refused);
        }
        let closed = row.try_get::<Option<bool>, _>("ack")? == Some(true)
            || row.try_get::<bool, _>("finished")?;
        Ok(if closed {
            Status::Closed
        } else {
            Status::Pending
        })
    }
}
