//! An inbound Chat message can wait for an acknowledged pause without a provider lease.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Acquire, FromRow};

use super::{Action, Tx, execution, storage};
use crate::app::{
    conversation::{
        inference::RoundClaim,
        text_admission::{continuation_prompt, recent_prompt_count},
    },
    harness::contracts::{InferenceError, InferenceRequest},
    llm::store::InferenceStore,
};
use crate::core::authorize;
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
pub(in crate::app::conversation) struct DeferredRequest {
    pub predecessor_attempt: Uuid,
    pub input_id: Uuid,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub following_input_ids: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_prompts: Vec<String>,
    pub claim: RoundClaim,
    pub request: InferenceRequest,
}

impl DeferredRequest {
    async fn matches_links(&self, db: &mut Tx<'_>) -> Result<bool, InferenceError> {
        let expected =
            std::iter::once(self.input_id).chain(self.following_input_ids.iter().copied());
        match execution::native_input_ids(db, &self.claim).await {
            Ok(inputs) => Ok(inputs.into_iter().eq(expected)),
            Err(InferenceError::Forbidden) => Ok(false),
            Err(error) => Err(error),
        }
    }
}

#[derive(FromRow)]
struct Parked {
    id: Uuid,
    attempt_id: Uuid,
    lease_token: Uuid,
    requester: i32,
    frozen: Value,
}

impl Parked {
    fn request(self, predecessor_attempt: Uuid) -> Result<Option<DeferredRequest>, InferenceError> {
        let request: DeferredRequest =
            serde_json::from_value(self.frozen).map_err(|_| InferenceError::Storage)?;
        Ok((request.claim.round_id == self.id
            && request.claim.attempt_id == self.attempt_id
            && request.claim.lease_token == self.lease_token
            && request.predecessor_attempt == predecessor_attempt
            && request.claim.permits(&request.request))
        .then_some(request))
    }
}

async fn load(
    db: &mut Tx<'_>,
    predecessor: Uuid,
    predecessor_attempt: Uuid,
    acknowledged: bool,
) -> Result<Option<Parked>, InferenceError> {
    sqlx::query_as::<_, Parked>(
        "SELECT successor.id, attempt.id AS attempt_id, attempt.lease_token, successor.requester_user_id AS requester,
                attempt.inference_admission->'deferred_pause' AS frozen
         FROM public.conversation_rounds source
         JOIN public.conversation_rounds successor ON successor.source_round_id=source.id
              AND successor.requester_user_id=source.requester_user_id AND successor.room_id=source.room_id
              AND successor.status='FROZEN' AND successor.lease_token IS NULL AND successor.lease_owner=$3
         JOIN public.conversation_round_attempts attempt ON attempt.round_id=successor.id
              AND attempt.attempt_number=successor.attempt_count AND attempt.worker_id=$3
              AND attempt.status='AWAITING_PAUSE'
              AND attempt.inference_admission#>>'{deferred_pause,predecessor_attempt}'=$2::uuid::text
         WHERE source.id=$1 AND (source.lease_token IS NULL)=$4
         FOR UPDATE OF successor,attempt",
    ).bind(predecessor).bind(predecessor_attempt).bind(execution::NATIVE_TEXT_WORKER)
     .bind(acknowledged).fetch_optional(&mut **db).await.map_err(storage)
}

pub(in crate::app::conversation) async fn appendable(
    db: &mut Tx<'_>,
    predecessor: Uuid,
    predecessor_attempt: Uuid,
    successor: Uuid,
) -> Result<Option<DeferredRequest>, InferenceError> {
    let Some(parked) = load(db, predecessor, predecessor_attempt, false)
        .await?
        .filter(|parked| parked.id == successor)
    else {
        return Ok(None);
    };
    let Some(request) = parked.request(predecessor_attempt)? else {
        return Ok(None);
    };
    Ok(request.matches_links(db).await?.then_some(request))
}

pub(in crate::app::conversation) async fn append(
    db: &mut Tx<'_>,
    mut deferred: DeferredRequest,
    input: Uuid,
    prompt: &str,
) -> Result<Uuid, InferenceError> {
    let sequence = i32::try_from(deferred.following_input_ids.len() + 2)
        .map_err(|_| InferenceError::Storage)?;
    sqlx::query(
        "INSERT INTO public.conversation_round_messages (round_id,message_id,role,sequence)
         VALUES($1,$2,'input',$3)",
    )
    .bind(deferred.claim.round_id)
    .bind(input)
    .bind(sequence)
    .execute(&mut **db)
    .await
    .map_err(storage)?;
    deferred.following_input_ids.push(input);
    if deferred.recent_prompts.is_empty() {
        deferred
            .recent_prompts
            .push(std::mem::take(&mut deferred.request.prompt));
    }
    deferred.recent_prompts.push(prompt.to_owned());
    let keep = recent_prompt_count(deferred.recent_prompts.iter().map(String::as_str));
    deferred
        .recent_prompts
        .drain(..deferred.recent_prompts.len() - keep);
    let frozen = serde_json::to_value(&deferred).map_err(|_| InferenceError::Storage)?;
    sqlx::query(
        "UPDATE public.conversation_round_attempts
         SET inference_admission=jsonb_set(inference_admission,'{deferred_pause}',$2)
         WHERE id=$1 AND status='AWAITING_PAUSE'",
    )
    .bind(deferred.claim.attempt_id)
    .bind(frozen)
    .execute(&mut **db)
    .await
    .map_err(storage)?;
    Ok(deferred.claim.round_id)
}

pub(super) async fn activate(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    predecessor: Uuid,
    predecessor_attempt: Uuid,
    action: Action,
) -> Result<(), InferenceError> {
    let Some(parked) = load(db, predecessor, predecessor_attempt, true).await? else {
        return Ok(());
    };
    let Parked {
        id,
        attempt_id,
        lease_token,
        requester,
        ..
    } = parked;
    let Some(deferred) = parked.request(predecessor_attempt)? else {
        return resolve_without_call(db, id, attempt_id).await;
    };
    if !deferred.matches_links(db).await?
        || !authorize::lock_any(db, requester, None, &["CHAT_SEND"])
            .await
            .map_err(storage)?
    {
        return resolve_without_call(db, id, attempt_id).await;
    }
    let DeferredRequest {
        mut request,
        claim,
        recent_prompts,
        ..
    } = deferred;
    let recent = if recent_prompts.is_empty() {
        std::slice::from_ref(&request.prompt)
    } else {
        &recent_prompts
    };

    let mut promotion = db.begin().await.map_err(storage)?;
    if action == Action::Pause {
        let snapshot = store
            .read_in(&mut promotion, predecessor_attempt)
            .await
            .map_err(execution::store_error)?;
        let previous: InferenceRequest =
            serde_json::from_value(snapshot.request).map_err(|_| InferenceError::Storage)?;
        request.prompt = continuation_prompt(Some(&previous.prompt), recent);
        request.history = previous.history;
        execution::merge_inputs(&mut promotion, predecessor, id).await?;
        sqlx::query(
            "UPDATE public.conversation_rounds SET status='SUPERSEDED',finished_at=clock_timestamp()
            WHERE id=$1 AND status='PAUSED'",
        ).bind(predecessor).execute(&mut *promotion).await.map_err(storage)?;
    } else {
        request.prompt = continuation_prompt(None, recent);
    }
    sqlx::query(
        "UPDATE public.conversation_rounds SET status='CLAIMED',lease_token=$2,
            lease_expires_at=clock_timestamp()+make_interval(secs=>$3)
         WHERE id=$1",
    )
    .bind(id)
    .bind(lease_token)
    .bind(execution::LEASE_SECONDS)
    .execute(&mut *promotion)
    .await
    .map_err(storage)?;
    sqlx::query(
        "UPDATE public.conversation_round_attempts SET status='CLAIMED',
            started_at=clock_timestamp(),inference_admission=inference_admission-'deferred_pause'
         WHERE id=$1",
    )
    .bind(attempt_id)
    .execute(&mut *promotion)
    .await
    .map_err(storage)?;
    match execution::enqueue_round(&mut promotion, store, claim, &request).await {
        Ok(_) => promotion.commit().await.map_err(storage),
        Err(InferenceError::Forbidden | InferenceError::SubscriptionDenied) => {
            promotion.rollback().await.map_err(storage)?;
            resolve_without_call(db, id, attempt_id).await
        }
        Err(error) => Err(error),
    }
}

async fn resolve_without_call(
    db: &mut Tx<'_>,
    round: Uuid,
    attempt: Uuid,
) -> Result<(), InferenceError> {
    // Authorization changes must not roll back the previous lease's acknowledgement.
    sqlx::query(
        "UPDATE public.conversation_rounds SET status='ERROR_RESOLVED',delivery_state='SKIPPED',
             lease_owner=NULL,finished_at=clock_timestamp(),last_error=$2 WHERE id=$1",
    )
    .bind(round)
    .bind("The deferred Chat response is no longer authorized.")
    .execute(&mut **db)
    .await
    .map_err(storage)?;
    sqlx::query(
        "UPDATE public.conversation_round_attempts SET status='ERROR',finished_at=clock_timestamp(),
             inference_admission=inference_admission-'deferred_pause' WHERE id=$1",
    ).bind(attempt).execute(&mut **db).await.map_err(storage)?;
    Ok(())
}
