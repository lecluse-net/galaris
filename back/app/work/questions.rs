//! A live tool waits on its own attempt. Commit the wait with the outgoing
//! prompt and the reply with the inbound journal entry.
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

pub(crate) async fn wait(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    work: Uuid,
    attempt: Uuid,
    agent: i32,
    user: i32,
) -> Result<bool, sqlx::Error> {
    let changed = sqlx::query(
        "UPDATE work_attempts a SET data=a.data ||
        jsonb_build_object('pending_question',$1::uuid)
        FROM work w WHERE w.id=$2 AND a.id=$3 AND a.work_id=w.id AND a.lease_token=w.lease_token
        AND w.agent_id=$4 AND w.requester_user_id=$5 AND w.status='EXEC' AND NOT w.cancel_requested
        AND w.deleted_at IS NULL AND a.status='CLAIMED' AND NOT a.data ? 'pending_question'",
    )
    .bind(id)
    .bind(work)
    .bind(attempt)
    .bind(agent)
    .bind(user)
    .execute(&mut **tx)
    .await?;
    if changed.rows_affected() != 1 {
        return Ok(false);
    }
    super::control::publish(tx, work).await?;
    Ok(true)
}

pub(crate) async fn answer(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    agent: i32,
    user: i32,
    response: &Value,
) -> Result<bool, sqlx::Error> {
    let work:Option<Uuid> = sqlx::query_scalar("UPDATE work_attempts a SET data=a.data ||
        jsonb_build_object('question_answer',$4::jsonb)
        FROM work w WHERE w.id=a.work_id AND a.attempt_number=w.attempt_count
        AND (a.lease_token=w.lease_token OR (w.lease_token IS NULL AND w.data->'parked_question'=to_jsonb($1::uuid)))
        AND w.agent_id=$2 AND w.requester_user_id=$3
        AND w.status='EXEC' AND NOT w.cancel_requested AND w.deleted_at IS NULL AND a.status='CLAIMED'
        AND a.data->'pending_question'=to_jsonb($1::uuid) AND NOT a.data ? 'question_answer'
        RETURNING w.id")
        .bind(id).bind(agent).bind(user).bind(response).fetch_optional(&mut **tx).await?;
    if let Some(work) = work {
        super::control::publish(tx, work).await?;
    }
    Ok(work.is_some())
}

pub(crate) async fn seal_sdk(
    tx: &mut Transaction<'_, Postgres>,
    attempt: Uuid,
    id: Uuid,
    sealed: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query_scalar::<_, Uuid>(
        "UPDATE work_attempts SET data=data||jsonb_build_object('sdk_question',$3::text)
        WHERE id=$1 AND data->'pending_question'=to_jsonb($2::uuid) AND status='CLAIMED'
        AND NOT data ? 'sdk_question' RETURNING id",
    )
    .bind(attempt)
    .bind(id)
    .bind(sealed)
    .fetch_one(&mut **tx)
    .await?;
    Ok(())
}

pub(crate) async fn sdk(
    tx: &mut Transaction<'_, Postgres>,
    attempt: Uuid,
    lease: Uuid,
) -> Result<Option<(Uuid, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT (data->>'pending_question')::uuid,data->>'sdk_question'
        FROM work_attempts WHERE id=$1 AND lease_token=$2 AND status='CLAIMED'
        AND data ? 'sdk_question' FOR UPDATE",
    )
    .bind(attempt)
    .bind(lease)
    .fetch_optional(&mut **tx)
    .await
}

pub(crate) async fn take(
    tx: &mut Transaction<'_, Postgres>,
    attempt: Uuid,
    id: Uuid,
) -> Result<Option<Value>, sqlx::Error> {
    let answer = sqlx::query_scalar(
        "SELECT data->'question_answer' FROM work_attempts
        WHERE id=$1 AND data->'pending_question'=to_jsonb($2::uuid)
        AND status='CLAIMED' AND data ? 'question_answer' FOR UPDATE",
    )
    .bind(attempt)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;
    if answer.is_some() {
        sqlx::query(
            "UPDATE work_attempts SET data=data-'question_answer'-'pending_question'-'sdk_question' WHERE id=$1",
        )
        .bind(attempt)
        .execute(&mut **tx)
        .await?;
    }
    Ok(answer)
}

/// Surrender the Work slot without losing the signed attempt identity.
pub(crate) async fn park(
    tx: &mut Transaction<'_, Postgres>,
    inference: Uuid,
    question: Uuid,
) -> Result<bool, sqlx::Error> {
    let work:Option<Uuid>=sqlx::query_scalar("UPDATE work w SET lease_token=NULL,lease_expires_at=NULL,
        data=w.data||jsonb_build_object('parked_question',$2::uuid),updated_at=clock_timestamp(),revision=revision+1
        FROM work_attempts a WHERE a.work_id=w.id AND a.attempt_number=w.attempt_count
        AND a.lease_token=w.lease_token AND w.lease_expires_at>clock_timestamp()
        AND a.status='CLAIMED' AND w.status='EXEC' AND NOT w.cancel_requested AND NOT w.paused
        AND a.data->'pending_question'=to_jsonb($2::uuid)
        AND a.data#>'{native_text,inference_id}'=to_jsonb($1::uuid) RETURNING w.id")
        .bind(inference).bind(question).fetch_optional(&mut **tx).await?;
    if let Some(id) = work {
        super::control::publish(tx, id).await?;
    }
    Ok(work.is_some())
}

/// Called under the scheduler's transaction. No other observer sees a lease
/// until the scheduler has also admitted capacity and woken the inference.
pub(crate) async fn reacquire(
    tx: &mut Transaction<'_, Postgres>,
    work: Uuid,
    worker: &str,
    seconds: i32,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar("UPDATE work w SET lease_token=a.lease_token,
        lease_expires_at=clock_timestamp()+make_interval(secs=>$3::integer),
        data=w.data-'parked_question',updated_at=clock_timestamp(),revision=revision+1
        FROM work_attempts a WHERE w.id=$1 AND w.status='EXEC' AND w.lease_owner=$2
        AND w.lease_token IS NULL AND NOT w.cancel_requested AND NOT w.paused AND w.deleted_at IS NULL
        AND a.work_id=w.id AND a.attempt_number=w.attempt_count AND a.worker_id=$2 AND a.status='CLAIMED'
        AND a.data->'pending_question'=w.data->'parked_question' AND a.data ? 'question_answer'
        RETURNING (a.data->>'pending_question')::uuid")
        .bind(work).bind(worker).bind(seconds).fetch_optional(&mut **tx).await
}

pub(crate) async fn cancel(
    tx: &mut Transaction<'_, Postgres>,
    work: Uuid,
    reason: &str,
) -> Result<Option<(Uuid, Uuid)>, sqlx::Error> {
    sqlx::query_as("WITH parked AS (
        UPDATE work SET data=data-'parked_question'
        WHERE id=$1 AND lease_token IS NULL AND data ? 'parked_question'
        RETURNING attempt_count
    ) UPDATE work_attempts a SET status='CANCELLED',finished_at=clock_timestamp(),retryable=false,error=$2
      FROM parked WHERE a.work_id=$1 AND a.attempt_number=parked.attempt_count AND a.status='CLAIMED'
        AND a.data ? 'pending_question'
      RETURNING (a.data#>>'{native_text,inference_id}')::uuid,(a.data->>'pending_question')::uuid")
        .bind(work).bind(reason).fetch_optional(&mut **tx).await
}
