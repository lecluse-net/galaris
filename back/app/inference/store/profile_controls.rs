//! Recheck profile access in the domain that admitted the run. The caller
//! authenticates the session and takes these locks before the inference lock.
use super::StoreError;
use crate::app::inference::contracts::InferenceError;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

#[cfg(test)]
include!("../tests/support/profile_controls.rs");

/// Mirror a change made through the existing owner API before it releases
/// the source lock. The worker may still be draining a provider response.
/// A v1 command will see this new revision and reuse it for its receipt.
async fn owner_changed(
    db: &mut PgConnection,
    run: Uuid,
    source: &str,
) -> Result<(), InferenceError> {
    let updated = sqlx::query(
        "UPDATE public.llm_inferences i SET revision=revision+1
         WHERE i.id=$1 AND i.request ? 'run_file' AND i.authority->>'source_kind'=$2
           AND EXISTS (SELECT FROM public.llm_execution_states s
               WHERE s.inference_id=i.id AND s.revision=i.revision
                 AND s.state IN ('queued','running','pausing','paused','waiting'))",
    )
    .bind(run)
    .bind(source)
    .execute(&mut *db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if updated.rows_affected() == 1 {
        super::record_control(db, run)
            .await
            .map_err(|_| InferenceError::Storage)?;
    }
    Ok(())
}

pub(crate) async fn round_changed(db: &mut PgConnection, run: Uuid) -> Result<(), InferenceError> {
    owner_changed(db, run, "conversation").await
}

/// Closing a Claude approval and settling its provider turn may race. Lock
/// the matching inference even when it is still running. In that case the
/// worker will project the failure when it records the original conclusion.
/// Otherwise only append a state revision to the already parked execution.
pub(crate) async fn deep_approval_failed(
    db: &mut PgConnection,
    claim: &crate::app::conversation::inference::DeepClaim,
    requester: i32,
) -> Result<(), InferenceError> {
    let settled = sqlx::query_scalar::<_, bool>(
        "SELECT i.status IN ('interrupted','failed') FROM public.llm_inferences i
         WHERE i.id=$1 AND i.requester_user_id=$2 AND i.request ? 'run_file'
           AND i.request->>'purpose'='conversation.deep' AND i.request->'run_id'=to_jsonb($3::uuid)
           AND i.authority->>'source_kind'='conversation'
           AND i.authority->>'source_id'=concat('deep:',$4::uuid,':submission:',$3::uuid)
           AND i.authority->'manual_driver'='true'::jsonb
           AND i.authority#>>'{origin_claim,driver}'='claude_embedded'
           AND i.authority#>'{origin_claim,lease_token}'=to_jsonb(i.id)
           AND i.authority#>'{origin_claim,submission_id}'=to_jsonb($3::uuid)
           AND i.authority#>'{origin_claim,session_id}'=to_jsonb($4::uuid)
           AND i.authority#>'{origin_claim,agent_id}'=to_jsonb($5::integer)
         FOR UPDATE",
    )
    .bind(claim.lease_token)
    .bind(requester)
    .bind(claim.submission_id)
    .bind(claim.session_id)
    .bind(claim.agent_id)
    .fetch_optional(&mut *db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if settled == Some(true) {
        round_changed(db, claim.lease_token).await?;
    }
    Ok(())
}

pub(crate) async fn work_changed(db: &mut PgConnection, work: Uuid) -> Result<(), InferenceError> {
    let run = sqlx::query_scalar(
        "SELECT i.id FROM public.work w
         JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
         JOIN public.llm_inferences i
           ON i.id=CASE WHEN pg_input_is_valid(a.data#>>'{native_text,inference_id}','uuid')
                        THEN (a.data#>>'{native_text,inference_id}')::uuid
                        WHEN a.data ? 'native_external'
                         AND pg_input_is_valid(a.data#>>'{agent_run,request_run_id}','uuid')
                        THEN (a.data#>>'{agent_run,request_run_id}')::uuid END
         WHERE w.id=$1 AND i.request ? 'run_file' AND i.request->>'purpose'='agent.exec'
           AND i.authority->'source_id'=to_jsonb(w.id)
           AND (i.request#>'{origin,attempt_id}'=to_jsonb(a.id)
               OR (i.authority#>>'{origin_claim,claim,driver}'='openai_messages'
                 AND i.request#>'{origin,attempt_id}'=a.data#>'{native_external,attempt_id}'
                 AND i.authority#>'{origin_claim,lease_token}'=a.data#>'{native_external,lease_token}'))",
    )
    .bind(work)
    .fetch_optional(&mut *db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if let Some(run) = run {
        owner_changed(db, run, "work").await?;
    }
    Ok(())
}

/// Only follow a manual pause or an explicit transfer of an interrupted
/// tool journal. A plain retry of a failed run starts a separate execution.
pub(crate) async fn successor(tx: &mut Tx<'_>, run: Uuid) -> Result<Option<Uuid>, StoreError> {
    Ok(sqlx::query_scalar(
        "WITH source AS (
             SELECT id, status, authority, request, requester_user_id FROM public.llm_inferences
             WHERE id=$1 AND request ? 'run_file'
         ), resumed AS (
             SELECT (a.data#>>'{native_text,inference_id}')::uuid AS id
             FROM source i
             JOIN public.work_attempts p ON p.id=(i.request#>>'{origin,attempt_id}')::uuid
                 AND p.data#>'{native_text,inference_id}'=to_jsonb(i.id)
             JOIN public.work_attempts a ON a.work_id=p.work_id
                 AND a.attempt_number=p.attempt_number+1
                 AND a.data->'native_retry_of'=to_jsonb(p.id)
             WHERE i.authority->>'source_kind'='work' AND i.request->>'purpose'='agent.exec'
               AND i.authority->'source_id'=to_jsonb(p.work_id)
               AND ((p.status='CANCELLED' AND p.data ? 'native_pause_by')
                 OR (i.status='interrupted' AND p.status='ERROR' AND p.finished_at IS NOT NULL
                   AND a.data->'native_restore_from'=to_jsonb(p.id)
                   AND p.data#>'{native_text,claim,run_id}'=i.request->'run_id'
                   AND a.data#>'{native_text,claim,run_id}'=i.request->'run_id'
                   AND p.data #> ARRAY['agent_inference_receipts',i.id::text]
                       =jsonb_build_object('run_id',i.request->'run_id','status','interrupted')
                   AND (a.data#>'{native_tools,effects}') @> (p.data#>'{native_tools,effects}')))
             UNION ALL
             SELECT a.id FROM source i
             JOIN public.conversation_round_attempts p ON p.id=i.id AND p.status='USER_PAUSED'
             JOIN public.conversation_round_attempts a ON a.round_id=p.round_id
                 AND a.attempt_number=p.attempt_number+1
             WHERE i.authority->>'source_kind'='conversation'
               AND i.request->>'purpose'='conversation.text'
               AND i.request->'run_id'=to_jsonb(p.round_id)
         )
         SELECT n.id FROM source i CROSS JOIN resumed a
         JOIN public.llm_inferences n ON n.id=a.id
         WHERE n.request ? 'run_file' AND n.requester_user_id=i.requester_user_id
           AND n.authority->'source_kind'=i.authority->'source_kind'
           AND n.request->'agent_id'=i.request->'agent_id'
           AND n.request->'run_id'=i.request->'run_id'
           AND n.request->'purpose'=i.request->'purpose'",
    )
    .bind(run)
    .fetch_optional(&mut **tx)
    .await?)
}

/// This projection can run while settling an inference. Take no owner locks
/// here. A manual hold takes precedence over a pending approval without
/// resolving that approval or publishing a late supplier response. Work can
/// finish a parked actor before updating its own row in the same transaction.
pub(crate) async fn projected_state(
    db: &mut PgConnection,
    run: Uuid,
    default_state: &str,
    has_waits: bool,
) -> Result<String, StoreError> {
    let Some(control) = sqlx::query_scalar::<_, Option<String>>(
        "SELECT CASE
           WHEN d.stop_requested OR d.state='cancelled' THEN 'stop'
           WHEN d.state='waiting_approval' THEN 'parked'
           WHEN d.state='failed' AND i.authority#>>'{origin_claim,driver}'='claude_embedded'
               AND i.status IN ('interrupted','failed') THEN 'failed'
           WHEN w.cancel_requested OR (w.status='ERROR' AND p.status IN
               ('WAITING_APPROVAL','WAITING_CHILDREN','CANCELLED')) THEN 'stop'
           WHEN r.control_action='stop' OR r.status='CANCELLED' THEN 'stop'
           WHEN p.data ? 'native_external' AND w.status='DISPATCH' AND w.paused
               AND p.status IN ('WAITING_APPROVAL','WAITING_CHILDREN') THEN 'external_hold'
           WHEN w.paused AND (p.data ? 'native_pause_by' OR w.data->'pause_reasons' ? 'user')
               THEN 'pause'
           WHEN w.paused AND w.data->'pause_reasons' ? 'child' THEN 'waiting'
           WHEN w.status='DISPATCH' AND p.status='WAITING_APPROVAL' THEN 'approval'
           WHEN NOT w.paused AND w.status='DISPATCH' AND p.data ? 'native_pause_by'
               AND w.data#>'{native_retry,previous_attempt}'=to_jsonb(p.id) THEN 'resume'
           WHEN r.control_action='pause' OR r.status='PAUSED' THEN 'pause'
           WHEN r.id IS NULL AND a.status='USER_PAUSED' THEN 'resume'
         END
         FROM public.llm_inferences i
         LEFT JOIN (public.work_attempts p JOIN public.work w ON w.id=p.work_id
             AND p.attempt_number=w.attempt_count)
             ON i.authority->>'source_kind'='work'
             AND i.request->>'purpose'='agent.exec'
             AND w.id=(i.request#>>'{origin,work_id}')::uuid
             AND ((p.id=(i.request#>>'{origin,attempt_id}')::uuid
                    AND p.data#>'{native_text,inference_id}'=to_jsonb(i.id))
               OR (i.authority#>>'{origin_claim,claim,driver}'='openai_messages'
                    AND p.data#>'{agent_run,request_run_id}'=to_jsonb(i.id)
                    AND p.data#>'{native_external,attempt_id}'=i.request#>'{origin,attempt_id}'
                    AND p.data#>'{native_external,lease_token}'=i.authority#>'{origin_claim,lease_token}'))
         LEFT JOIN public.conversation_round_attempts a ON a.id=i.id
             AND i.authority->>'source_kind'='conversation'
             AND i.request->>'purpose'='conversation.text'
         LEFT JOIN public.conversation_rounds r ON r.id=a.round_id AND a.attempt_number=r.attempt_count
         LEFT JOIN public.deep_submissions d ON d.id=(i.request->>'run_id')::uuid
             AND i.authority->>'source_kind'='conversation'
             AND i.request->>'purpose'='conversation.deep'
             AND d.inference_admission->'claim'=to_jsonb(i.id)
             AND i.authority#>'{origin_claim,session_id}'=to_jsonb(d.session_id)
         WHERE i.id=$1 AND i.request ? 'run_file'
           AND i.request->>'purpose' IN ('agent.exec','conversation.text','conversation.deep')",
    )
    .bind(run)
    .fetch_optional(db)
    .await?
    else {
        return Ok(default_state.to_owned());
    };
    let active = matches!(default_state, "running" | "queued" | "pausing" | "stopping");
    Ok(match control.as_deref() {
        Some("stop") if active => "stopping",
        Some("stop") => "cancelled",
        Some("failed") => "failed",
        Some("external_hold") if active || default_state == "paused" => "paused",
        Some("parked") => "paused",
        Some("pause") if active => "pausing",
        Some("pause") => "paused",
        Some("resume") => "queued",
        Some("waiting") => "waiting",
        Some("approval") if !has_waits && default_state == "paused" => "queued",
        _ if has_waits && matches!(default_state, "running" | "queued" | "paused") => "waiting",
        _ => default_state,
    }
    .to_owned())
}
