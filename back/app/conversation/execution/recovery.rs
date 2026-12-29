use sqlx::Acquire;

use super::{
    CANNOT_COMPLETE, DateTime, InferenceError, InferenceState, InferenceStore, LEASE_SECONDS,
    MAX_ROUND_FAILURES, NATIVE_TEXT_WORKER, OriginClaim, PgPool, Postgres, Transaction, Utc, Uuid,
    Value, decode_claim, enqueue_round, json, lock_text_room, merge_failure, native_input_ids,
    store_error,
};

const LEASE_LOST: &str = "The conversation worker lost its round lease.";

const RETRYABLE_ROUND: &str = "
    (r.status = 'FROZEN' AND a.status IN ('ERROR', 'INTERRUPTED')
      OR r.status IN ('CLAIMED', 'RUNNING') AND a.status = 'CLAIMED'
         AND a.lease_token = r.lease_token AND r.lease_expires_at <= clock_timestamp()
         AND t.completed_at >= r.lease_expires_at)
    AND r.voice_session_id IS NULL AND r.driver_code = 'internal' AND r.control_action IS NULL
    AND r.encrypted_checkpoint IS NULL AND NOT r.effect_started AND r.delivery_state = 'PENDING'
    AND a.worker_id = $1 AND i.authority->>'source_kind' = 'conversation'
    AND i.status IN ('completed','failed','interrupted','stopped') AND t.result IS NOT NULL
    AND NOT EXISTS (SELECT FROM public.conversation_round_messages l
         WHERE l.round_id = r.id AND l.role = 'input' AND l.consumed_at IS NOT NULL)
    AND NOT EXISTS (
        SELECT 1 FROM public.conversation_rounds successor
        WHERE successor.room_id = r.room_id AND successor.id <> r.id AND successor.voice_session_id IS NULL
          AND successor.status IN ('FROZEN','CLAIMED','RUNNING','PAUSED','WAITING_APPROVAL')
    )";

const ATTEMPTS: &str = "
    FROM public.conversation_rounds r
    JOIN public.conversation_round_attempts a ON a.round_id = r.id AND a.attempt_number = r.attempt_count
    JOIN public.llm_inferences i ON i.id = a.id
    JOIN public.llm_inference_attempts t ON t.inference_id = i.id AND t.number = i.generation";

#[derive(sqlx::FromRow)]
struct PriorAttempt {
    id: Uuid,
    lease_token: Uuid,
    number: i32,
    active: bool,
    previous_failures: i64,
    inference_admission: Value,
    execution_result: Option<Value>,
}

/// Only claims issued by the native text ingress can be retried here. The
/// inference's terminal journal keeps the previous physical call accounting.
pub(super) async fn retry_native_rounds(
    pool: &PgPool,
    store: &InferenceStore,
) -> Result<(), InferenceError> {
    let candidates: Vec<(Uuid, Uuid)> = sqlx::query_as(&format!(
        "SELECT r.id, r.room_id {ATTEMPTS} WHERE {RETRYABLE_ROUND}
         ORDER BY r.created_at, r.id",
    ))
    .bind(NATIVE_TEXT_WORKER)
    .fetch_all(pool)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let mut failure = None;
    for (round_id, room_id) in candidates {
        if let Err(error) = decide_retry(pool, store, round_id, room_id).await {
            failure.get_or_insert(error);
        }
    }
    failure.map_or(Ok(()), Err)
}

async fn decide_retry(
    pool: &PgPool,
    store: &InferenceStore,
    round_id: Uuid,
    room_id: Uuid,
) -> Result<(), InferenceError> {
    let mut transaction = pool.begin().await.map_err(|_| InferenceError::Storage)?;
    if !lock_text_room(&mut transaction, room_id).await? {
        return Ok(());
    }
    let Some(prior) = sqlx::query_as::<_, PriorAttempt>(&format!(
        "SELECT a.id, a.lease_token, a.attempt_number AS number, a.status = 'CLAIMED' AS active,
                a.inference_admission, r.execution_result,
                (SELECT count(*) FROM public.conversation_round_attempts failure
                 WHERE failure.round_id=r.id AND failure.status IN ('ERROR','INTERRUPTED')) AS previous_failures
         {ATTEMPTS}
         WHERE {RETRYABLE_ROUND} AND r.id = $2 AND r.room_id = $3
         FOR NO KEY UPDATE OF r, a",
    ))
    .bind(NATIVE_TEXT_WORKER)
    .bind(round_id)
    .bind(room_id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|_| InferenceError::Storage)?
    else {
        return Ok(());
    };
    let Some((request, authority, state, result)) = store
        .terminal_in(&mut transaction, prior.id)
        .await
        .map_err(store_error)?
    else {
        return Ok(());
    };
    let request = serde_json::from_value(request).map_err(|_| InferenceError::Storage)?;
    let OriginClaim::Round(mut claim) = decode_claim(prior.id, &request, &authority)? else {
        return Err(InferenceError::Forbidden);
    };
    if claim.round_id != round_id || claim.lease_token != prior.lease_token {
        return Err(InferenceError::Forbidden);
    }
    if !authority.has_conversation_inputs()
        || !authority
            .matches_conversation_inputs(&native_input_ids(&mut transaction, &claim).await?)
    {
        return Err(InferenceError::Forbidden);
    }
    // A provider or tool may already have completed when persistence fails.
    // Re-enqueuing the same prompt cannot repair missing evidence.
    let storage_failure = ["problem_code", "error_code"].iter().any(|key| {
        result
            .metadata
            .get(*key)
            .is_some_and(|code| code == "storage")
    });
    if prior.active {
        sqlx::query(
            "UPDATE public.conversation_round_attempts SET status = 'ERROR', finished_at = clock_timestamp(), error = $2
             WHERE id = $1",
        )
        .bind(prior.id)
        .bind(LEASE_LOST)
        .execute(&mut *transaction)
        .await
        .map_err(|_| InferenceError::Storage)?;
        super::capture_round_failure(&mut transaction, &claim, "round_lease_lost").await;
        // The inference journal retains the paid call and its provider outcome.
        // A terminal result outside the round lease never authorizes a reply,
        // even when a model finished successfully after reading a tool.
        let mut expired = result;
        expired.prompt.clear();
        expired.system_prompt.clear();
        expired.messages.clear();
        expired.metadata.clear();
        expired.fail(InferenceError::Unavailable(LEASE_LOST));
        expired.metadata.insert("round_lease_lost".into(), json!(true));
        let mut outcome = serde_json::to_value(expired).map_err(|_| InferenceError::Storage)?;
        // A missed lease can inherit a compact subtotal only. Never pull a
        // private transcript back into this closed, non-deliverable outcome.
        merge_failure(prior.execution_result.as_ref(), &mut outcome, prior.number);
        if prior.number > 1 {
            super::account_retry(&mut transaction, round_id, prior.id, &mut outcome).await?;
        }
        outcome["schema_version"] = json!("galaris.execution-result/v1");
        sqlx::query("UPDATE public.conversation_rounds SET execution_result = $2 WHERE id = $1")
            .bind(round_id)
            .bind(outcome)
            .execute(&mut *transaction)
            .await
            .map_err(|_| InferenceError::Storage)?;
    }
    let agent_id = claim.agent_id;
    if matches!(state, InferenceState::Failed | InferenceState::Interrupted)
        && !storage_failure
        && prior.inference_admission.get("native_effect").is_none()
        && prior.previous_failures + i64::from(prior.active) < MAX_ROUND_FAILURES
    {
        let mut retry = transaction
            .begin()
            .await
            .map_err(|_| InferenceError::Storage)?;
        claim.attempt_id = Uuid::new_v4();
        claim.lease_token = Uuid::new_v4();
        let lease_until: DateTime<Utc> = sqlx::query_scalar(
            "UPDATE public.conversation_rounds SET status = 'RUNNING', attempt_count = attempt_count + 1,
                 lease_token = $2, lease_owner = $3, lease_expires_at = clock_timestamp()+make_interval(secs => $4)
             WHERE id = $1 RETURNING lease_expires_at",
        ).bind(round_id).bind(claim.lease_token).bind(NATIVE_TEXT_WORKER).bind(LEASE_SECONDS)
         .fetch_one(&mut *retry).await.map_err(|_| InferenceError::Storage)?;
        sqlx::query(
            "INSERT INTO public.conversation_round_attempts (
                 id, round_id, attempt_number, worker_id, lease_token, inference_admission
             ) VALUES ($1, $2, $3, $4, $5, $6::jsonb-'native_directory')",
        )
        .bind(claim.attempt_id)
        .bind(round_id)
        .bind(prior.number + 1)
        .bind(NATIVE_TEXT_WORKER)
        .bind(claim.lease_token)
        .bind(&prior.inference_admission)
        .execute(&mut *retry)
        .await
        .map_err(|_| InferenceError::Storage)?;
        match enqueue_round(&mut retry, store, claim, &request).await {
            Ok(_) => {
                let live: bool = sqlx::query_scalar("SELECT clock_timestamp() < $1::timestamptz")
                    .bind(lease_until)
                    .fetch_one(&mut *retry)
                    .await
                    .map_err(|_| InferenceError::Storage)?;
                if !live {
                    return Err(InferenceError::Forbidden);
                }
                retry.commit().await.map_err(|_| InferenceError::Storage)?;
                return transaction
                    .commit()
                    .await
                    .map_err(|_| InferenceError::Storage);
            }
            Err(InferenceError::Forbidden) => retry
                .rollback()
                .await
                .map_err(|_| InferenceError::Storage)?,
            Err(error) => return Err(error),
        }
    }
    let notice = failure_notice(
        &mut transaction,
        round_id,
        agent_id,
        authority.requester_user_id,
        false,
        None,
    )
    .await?;
    sqlx::query(
        "UPDATE public.conversation_rounds SET status = 'ERROR_RESOLVED',
             last_error = coalesce($2, nullif(last_error, ''), $4), finished_at = clock_timestamp(),
             delivery_state = CASE WHEN $3 THEN 'DELIVERED' ELSE 'SKIPPED' END,
             effect_started = $3, effect_started_at = CASE WHEN $3 THEN clock_timestamp() END,
             lease_token = NULL, lease_owner = NULL, lease_expires_at = NULL
         WHERE id = $1",
    )
    .bind(round_id)
    .bind(prior.active.then_some(LEASE_LOST))
    .bind(notice.is_some())
    .bind(CANNOT_COMPLETE)
    .execute(&mut *transaction)
    .await
    .map_err(|_| InferenceError::Storage)?;
    sqlx::query(
        "UPDATE public.conversation_round_messages SET consumed_at = clock_timestamp()
         WHERE round_id = $1 AND role = 'input' AND consumed_at IS NULL",
    )
    .bind(round_id)
    .execute(&mut *transaction)
    .await
    .map_err(|_| InferenceError::Storage)?;
    crate::app::conversation::activity::notify(&mut transaction, room_id, round_id)
        .await
        .map_err(|_| InferenceError::Storage)?;
    transaction
        .commit()
        .await
        .map_err(|_| InferenceError::Storage)
}

/// The room and round are locked. A missed lease never authorizes model
/// output. Only a fixed notice may be sent under the current dialogue grant.
pub(super) async fn failure_notice(
    transaction: &mut Transaction<'_, Postgres>,
    round_id: Uuid,
    agent_id: i32,
    requester: Option<i32>,
    timed_out: bool,
    provider_notice: Option<&str>,
) -> Result<Option<Uuid>, InferenceError> {
    let Some(user) = requester else { return Ok(None) };
    let anchor = sqlx::query_as::<_, (Uuid, Uuid, Option<Uuid>, String)>(
        "SELECT r.room_id, m.id, r.contact_memory_item_id, r.language
         FROM public.conversation_rounds r
         JOIN public.conversation_round_attempts a ON a.round_id=r.id AND a.attempt_number=r.attempt_count
         JOIN public.conversation_round_messages l ON l.round_id=r.id AND l.role='input'
         JOIN public.messenger_messages m ON m.id=l.message_id AND m.requester_user_id=r.requester_user_id
         JOIN public.messenger_users sender ON sender.id=m.sender_messenger_user_id
              AND sender.galaris_user_id=r.requester_user_id
         WHERE r.id=$1 AND r.requester_user_id=$2 AND a.worker_id=$3 AND l.consumed_at IS NULL
           AND NOT r.contact_authorization_pending AND NOT (a.inference_admission ? 'native_effect')
         ORDER BY l.sequence DESC LIMIT 1 FOR SHARE OF m,sender",
    )
    .bind(round_id)
    .bind(user)
    .bind(NATIVE_TEXT_WORKER)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let Some((room_id, anchor_id, contact_id, language)) = anchor else { return Ok(None) };
    if !crate::app::agent::dialogue::lock_human_dialogue(transaction, agent_id, user)
        .await
        .map_err(|_| InferenceError::Storage)?
    {
        return Ok(None);
    }
    let text = match (language.as_str(), timed_out) {
        ("fr", true) => "Le délai de réponse a expiré. Vous pouvez réessayer.",
        ("fr", false) => "Une erreur m’a empêché de répondre. Vous pouvez réessayer.",
        ("zh", true) => "回复超时，请重试。",
        ("zh", false) => "发生错误，无法回复。请重试。",
        (_, true) => "The response timed out. Please try again.",
        _ => "An error prevented me from replying. Please try again.",
    };
    match super::publish_round_reply(
        transaction, round_id, agent_id, room_id, anchor_id, contact_id, provider_notice.unwrap_or(text),
    )
    .await
    {
        Ok(message) => Ok(Some(message)),
        Err(InferenceError::Forbidden) => Ok(None),
        Err(error) => Err(error),
    }
}
