//! One operator retry for a standalone attempt proved not to have submitted.

use galaris_database::{Error, Postgres, Row, Transaction, query};
use serde::Serialize;
use serde_json::{Value, json};

use crate::standalone_execution::WORKER;

pub(super) const MARKER: &str = "_standalone_manual_retry";
// This exact diagnostic is emitted by the local credential decoder before
// provider::reserve. An error/timeout from a sent request is never this proof.
const NON_SUBMISSION: &str = "The standalone model has no authenticated API credential.";

#[derive(Serialize)]
pub(super) struct Witness {
    attempt: String,
    run: String,
    generation: i32,
    binding: String,
}

/// Call only after locking the root. Task and Attempt must agree precisely
/// about their last run, and the worker's terminal record must explicitly
/// carry the pre-reservation failure. A missing physical receipt alone is
/// insufficient even if the trace was later hidden.
pub(super) async fn proof(
    tx: &mut Transaction<'_, Postgres>,
    id: &str,
) -> Result<Option<Witness>, Error> {
    evidence(tx, id, true).await
}

pub(super) async fn stage(
    tx: &mut Transaction<'_, Postgres>,
    id: &str,
    witness: &Witness,
) -> Result<(), Error> {
    let updated = query(
        "UPDATE public.tasks SET data=jsonb_set(data,ARRAY[$2::text],$3::text::jsonb)
          WHERE id=$1::text::uuid AND status='DISPATCH' AND lease_token IS NULL AND attempt_count=$4",
    )
    .bind(id).bind(MARKER).bind(json!(witness).to_string()).bind(witness.generation)
    .execute(&mut **tx).await?.rows_affected();
    if updated != 1 {
        return Err(Error::Protocol(
            "Task retry did not retain its admission fence".into(),
        ));
    }
    Ok(())
}

/// Independently revalidate the prior receipt after a scan or wake. This is
/// not an execution admission by itself and never changes the old attempt.
pub(super) async fn check(
    tx: &mut Transaction<'_, Postgres>,
    id: &str,
    marker: Option<&Value>,
    binding: &str,
) -> Result<bool, Error> {
    let Some(marker) = marker else {
        return Ok(false);
    };
    Ok(evidence(tx, id, false)
        .await?
        .is_some_and(|proof| proof.binding == binding && marker == &json!(proof)))
}

pub(super) async fn consume(
    tx: &mut Transaction<'_, Postgres>,
    id: &str,
    new_lease: &str,
    marker: &Value,
) -> Result<(), Error> {
    let written = query(
        "UPDATE public.tasks SET data=data-$3::text
          WHERE id=$1::text::uuid AND lease_token=$2::text::uuid AND data->$3::text=$4::text::jsonb",
    )
    .bind(id).bind(new_lease).bind(MARKER).bind(marker.to_string())
    .execute(&mut **tx).await?.rows_affected();
    if written != 1 {
        return Err(Error::Protocol(
            "Task retry lost its one-use admission proof".into(),
        ));
    }
    Ok(())
}

async fn evidence(
    tx: &mut Transaction<'_, Postgres>,
    id: &str,
    before: bool,
) -> Result<Option<Witness>, Error> {
    let row = query(
        r#"SELECT a.id::text AS attempt, run.id AS run, a.attempt_number AS generation,
             a.data->'agent_run'->>'binding' AS binding
        FROM public.tasks t
        JOIN public.task_attempts a ON a.task_id=t.id AND a.attempt_number=t.attempt_count
        CROSS JOIN LATERAL (SELECT a.data->'agent_run'->>'request_run_id' AS id) run
        WHERE t.id=$1::text::uuid AND t.deleted_at IS NULL AND t.lease_token IS NULL
          AND t.attempt_count>0 AND t.cost=0
          AND t.plan IS NULL AND nullif(t.data->'_agent_run_checkpoint','null'::jsonb) IS NULL
          AND a.phase='EXEC' AND a.status='ERROR' AND a.worker_id=$3 AND a.error=$4
          AND a.finished_at IS NOT NULL AND NOT a.retryable AND a.cost=0
          AND jsonb_typeof(a.data->'agent_run')='object'
          AND a.data->'agent_run'=t.data->'_agent_run_identity'
          AND a.data->'agent_run'->>'task_admission'=$3
          AND a.data->'agent_run'->>'attempt_id'=a.id::text
          AND length(a.data->'agent_run'->>'binding')=64
          AND pg_input_is_valid(run.id,'uuid')
          AND NOT EXISTS (SELECT FROM public.llm_calls c
              WHERE c.task_id=t.id OR c.task_attempt_id=a.id
              OR c.id=CASE WHEN pg_input_is_valid(run.id,'uuid') THEN run.id::uuid END
              OR c.agent_run_id=CASE WHEN pg_input_is_valid(run.id,'uuid') THEN run.id::uuid END)
          AND CASE WHEN $2 THEN
               t.status='ERROR' AND t.last_error=$4 AND t.execution_result->>'result'=$4
               AND t.execution_result->'success'='false'::jsonb AND t.execution_result->'usage'='{}'::jsonb
               AND t.execution_result->'metadata'->>'task_admission'=$3
               AND t.execution_result->'metadata'->>'run_id'=run.id
               AND NOT (t.data ? $5)
               AND NOT (t.data ? 'delivery_recovery') AND NOT (t.data ? 'organization')
              ELSE t.status='DISPATCH' END
        FOR SHARE OF a"#,
    )
    .bind(id).bind(before).bind(WORKER).bind(NON_SUBMISSION).bind(MARKER)
    .fetch_optional(&mut **tx).await?;
    row.map(|row| {
        Ok(Witness {
            attempt: row.try_get("attempt")?,
            run: row.try_get("run")?,
            generation: row.try_get("generation")?,
            binding: row.try_get("binding")?,
        })
    })
    .transpose()
}
