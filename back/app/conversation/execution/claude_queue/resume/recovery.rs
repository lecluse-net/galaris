use crate::app::{
    conversation::approval_wait::open_resume,
    inference::store::{InferenceAuthority, REQUEST_VERSION, hydrate_input},
};
use serde_json::Value;
use sqlx::{Acquire, FromRow};

use super::{
    super::super::{check_bound_authority, lock_text_room},
    DateTime, DeepClaim, Encryption, InferenceError, InferenceRequest, LEASE_SECONDS, OriginClaim,
    Postgres, RESUME_WORKER, Transaction, Utc, Uuid, admit_remaining_budget, decode_claim,
};

#[derive(FromRow)]
struct PendingContinuation {
    request: Value,
    authority: Value,
    requester_user_id: Option<i32>,
    deadline_at: Option<DateTime<Utc>>,
}

/// Recover a reserved continuation whose process never acquired its logical
/// lease. A recorded first start or a newer physical receipt excludes recovery.
pub(in super::super::super) async fn recover_unstarted(
    db: &mut Transaction<'_, Postgres>,
    encryption: &Encryption,
    id: Uuid,
) -> Result<bool, InferenceError> {
    let mut scoped = db.begin().await.map_err(|_| InferenceError::Storage)?;
    let recovered = recover_in(&mut scoped, encryption, id).await?;
    scoped.commit().await.map_err(|_| InferenceError::Storage)?;
    Ok(recovered)
}

async fn recover_in(
    db: &mut Transaction<'_, Postgres>,
    encryption: &Encryption,
    id: Uuid,
) -> Result<bool, InferenceError> {
    let room_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT s.room_id FROM public.llm_inferences i
         JOIN public.deep_submissions d ON d.lease_token=i.id
         JOIN public.deep_sessions s ON s.id=d.session_id AND s.closed_at IS NULL
         WHERE i.id=$1 AND i.status='queued' AND i.authority->>'scheduled_worker'=$2
           AND d.state='running' AND NOT d.stop_requested AND d.lease_until<=clock_timestamp()
           AND s.target#>'{metadata,rust_native_text}'='true'::jsonb",
    )
    .bind(id)
    .bind(RESUME_WORKER)
    .fetch_optional(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let Some(room_id) = room_id else {
        return Ok(false);
    };
    if !lock_text_room(db, room_id).await? {
        return Ok(false);
    }

    let Some(queued) = sqlx::query_as::<_, PendingContinuation>(
        "SELECT i.request,i.authority,i.requester_user_id,i.deadline_at FROM public.llm_inferences i
         JOIN public.llm_inference_attempts t ON t.inference_id=i.id AND t.number=1
         JOIN public.deep_submissions d ON d.lease_token=i.id
         JOIN public.deep_sessions s ON s.id=d.session_id AND s.closed_at IS NULL
         WHERE i.id=$1 AND i.request->>'schema_version'=$2 AND i.status='queued' AND i.generation=1
           AND i.authority->>'scheduled_worker'=$3 AND i.authority->'manual_driver'='true'::jsonb
           AND t.status='queued' AND t.started_at IS NULL AND t.lease_token IS NULL
           AND t.lease_expires_at IS NULL AND t.completed_at IS NULL AND t.result IS NULL
           AND (i.deadline_at IS NULL OR i.deadline_at>clock_timestamp())
           AND d.state='running' AND NOT d.stop_requested AND d.response_message_id IS NULL
           AND d.lease_until<=clock_timestamp() AND d.encrypted_checkpoint IS NOT NULL
           AND s.room_id=$4 AND s.target#>'{metadata,rust_native_text}'='true'::jsonb
           AND i.authority#>>'{origin_claim,submission_id}'=d.id::text
           AND i.authority#>>'{origin_claim,session_id}'=s.id::text
           AND NOT EXISTS (SELECT 1 FROM llm_inference_attempts other
                           WHERE other.inference_id=i.id AND other.id<>t.id)
           AND NOT EXISTS (SELECT 1 FROM llm_calls c WHERE c.inference_attempt_id=t.id)
           AND NOT EXISTS (
               SELECT 1 FROM llm_calls c WHERE c.deep_session_id=s.id AND c.deep_submission_id=d.id
               AND c.agent_run_id=d.id AND c.agent_id=s.agent_id AND c.purpose='conversation.deep'
               AND c.started_at>=i.created_at
           )
         FOR UPDATE OF i, t",
    )
    .bind(id)
    .bind(REQUEST_VERSION)
    .bind(RESUME_WORKER)
    .bind(room_id)
    .fetch_optional(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?
    else {
        return Ok(false);
    };
    let frozen = hydrate_input(id, queued.request)
        .await
        .map_err(super::store_error)?;
    let request: InferenceRequest =
        serde_json::from_value(frozen).map_err(|_| InferenceError::Storage)?;
    let authority: InferenceAuthority =
        serde_json::from_value(queued.authority).map_err(|_| InferenceError::Storage)?;
    let source = decode_claim(id, &request, &authority)?;
    let OriginClaim::Deep(claim) = &source else {
        return Err(InferenceError::Forbidden);
    };
    if authority.requester_user_id != queued.requester_user_id {
        return Err(InferenceError::Forbidden);
    }
    renew_source(db, claim).await?;
    let current = check_bound_authority(db, &source, &authority, Some(encryption), None).await?;
    if current.room_id != room_id {
        return Err(InferenceError::Forbidden);
    }
    open_resume(db, encryption, claim).await?;
    admit_remaining_budget(db, claim, &request).await?;
    let timely: bool =
        sqlx::query_scalar("SELECT $1::timestamptz IS NULL OR $1 > clock_timestamp()")
            .bind(queued.deadline_at)
            .fetch_one(&mut **db)
            .await
            .map_err(|_| InferenceError::Storage)?;
    timely.then_some(true).ok_or(InferenceError::Deadline)
}

async fn renew_source(
    db: &mut Transaction<'_, Postgres>,
    claim: &DeepClaim,
) -> Result<(), InferenceError> {
    let updated = sqlx::query(
        "UPDATE public.deep_submissions SET lease_until=clock_timestamp()+make_interval(secs=>$4::integer)
         WHERE id=$1 AND session_id=$2 AND lease_token=$3 AND lease_until<=clock_timestamp()
           AND state='running' AND NOT stop_requested AND response_message_id IS NULL",
    )
    .bind(claim.submission_id)
    .bind(claim.session_id)
    .bind(claim.lease_token)
    .bind(LEASE_SECONDS)
    .execute(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    (updated.rows_affected() == 1)
        .then_some(())
        .ok_or(InferenceError::Forbidden)
}
