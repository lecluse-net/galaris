//! Personal subscription provenance for a native direct text conversation.

use chrono::{DateTime, Utc};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{RoundClaim, authorize_round, check_lease};
use crate::{
    app::{
        conversation::execution::{NATIVE_TEXT_WORKER, OriginClaim},
        harness::contracts::{InferenceError, InferenceRequest, Output},
        llm::store::InferenceAuthority,
    },
    core::authorize,
};

/// A checked personal account, bound to the exact ordered native journal admissions.
/// This type is never restored from request or queue data. Re-derive it
/// inside the transaction that admits each physical call.
#[derive(Clone)]
pub(crate) struct NativeRoundSubscriber {
    claim: RoundClaim,
    requester: i32,
    room: Uuid,
    inputs: Vec<Uuid>,
    correlation_ref: String,
    lease_until: DateTime<Utc>,
}

impl NativeRoundSubscriber {
    pub(crate) fn requester(&self) -> i32 {
        self.requester
    }

    pub(crate) fn llm_id(&self) -> i32 {
        self.claim.model_id
    }

    pub(crate) fn round_id(&self) -> Uuid {
        self.claim.round_id
    }

    pub(crate) fn lease_until(&self) -> DateTime<Utc> {
        self.lease_until
    }

    pub(crate) fn permits(&self, request: &InferenceRequest) -> bool {
        matches!(request.output, Output::Text) && self.claim.permits(request)
    }

    pub(crate) fn same_source(&self, current: &Self) -> bool {
        self.requester == current.requester
            && self.room == current.room
            && self.inputs == current.inputs
            && self.claim == current.claim
    }

    pub(crate) fn matches_journal(
        &self,
        inference_id: Uuid,
        authority: &InferenceAuthority,
        agent_id: Option<i32>,
        request: &InferenceRequest,
    ) -> bool {
        self.claim.attempt_id == inference_id
            && agent_id == Some(self.claim.agent_id)
            && authority.requester_user_id == Some(self.requester)
            && authority.source_kind.as_deref() == Some("conversation")
            && authority.source_id.as_deref() == Some(self.correlation_ref.as_str())
            && authority.matches_conversation_inputs(&self.inputs)
            && !authority.authenticated_direct
            && !authority.messenger_origin
            && !authority.manual_driver
            && authority.scheduled_worker.is_none()
            && self.permits(request)
            && serde_json::to_value(OriginClaim::Round(self.claim.clone()))
                .is_ok_and(|frozen| authority.origin_claim.as_ref() == Some(&frozen))
    }

    pub(crate) async fn recheck(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
    ) -> Result<Self, InferenceError> {
        authorize_native_round_subscription(transaction, &self.claim)
            .await?
            .filter(|current| self.same_source(current))
            .ok_or(InferenceError::SubscriptionDenied)
    }
}

/// Check the live round and the server-authenticated native input identity.
/// Metered providers can continue to serve a valid round without this evidence.
pub(crate) async fn authorize_native_round_subscription(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &RoundClaim,
) -> Result<Option<NativeRoundSubscriber>, InferenceError> {
    let active = authorize_round(transaction, claim).await?;
    let Some(requester) = active.requester_user_id else {
        return Ok(None);
    };
    // The canonical locator binds the private transcript to the same human for
    // its lifetime, even if a later membership edit leaves a sole new owner.
    let locator = format!(
        "chat:direct:{}:{requester}:{}",
        claim.agent_id, active.room_id
    );
    let inputs = sqlx::query_scalar::<_, Uuid>(
        "SELECT message.id
         FROM public.conversation_rounds round
         JOIN public.conversation_round_attempts attempt ON attempt.id = $2 AND attempt.round_id = round.id
         JOIN public.messenger_rooms room ON room.id = round.room_id AND room.external_id = $3
         JOIN public.connections connection ON connection.id = room.connection_id
         JOIN public.conversation_round_messages source ON source.round_id = round.id
              AND source.role = 'input' AND source.consumed_at IS NULL
         JOIN public.messenger_messages message ON message.id = source.message_id
              AND message.status = 'admitted' AND message.created_by = $4 AND message.requester_user_id = $4
              AND message.room_id = room.external_id
              AND message.messenger_room_id = room.id AND message.connection_id = connection.id
              AND message.service_id = connection.service_id AND message.platform = 'internal'
              AND message.direction = 'inbound' AND message.deleted_at IS NULL
         JOIN public.messenger_users human ON human.id = message.sender_messenger_user_id
              AND human.id = message.messenger_user_id AND human.galaris_user_id = $4
              AND human.external_id = 'user:' || $4::integer::text AND NOT human.is_ai AND human.deleted_at IS NULL
         JOIN public.messenger_room_users human_member ON human_member.room_id = room.id
              AND human_member.user_id = human.id AND human_member.role = 'owner'
         JOIN public.messenger_users agent ON agent.service_id = connection.service_id AND agent.agent_id = $5
              AND agent.external_id = 'agent:' || $5::integer::text AND agent.is_ai AND agent.deleted_at IS NULL
         JOIN public.messenger_room_users assistant ON assistant.room_id = room.id AND assistant.user_id = agent.id
         WHERE round.id = $1 AND room.kind = 'direct' AND round.lease_owner = $6 AND attempt.worker_id = $6
           AND NOT EXISTS (SELECT FROM public.messenger_room_users peer
                           WHERE peer.room_id = room.id AND peer.user_id NOT IN (human.id, agent.id))
         ORDER BY source.sequence,message.id FOR SHARE OF source,message,human,human_member,agent,assistant",
    )
    .bind(claim.round_id)
    .bind(claim.attempt_id)
    .bind(locator)
    .bind(requester)
    .bind(claim.agent_id)
    .bind(NATIVE_TEXT_WORKER)
    .fetch_all(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if inputs.is_empty()
        || inputs
            != crate::app::conversation::execution::native_input_ids(transaction, claim).await?
    {
        return Ok(None);
    }
    if !authorize::lock_any(transaction, requester, None, &["CHAT_SEND"])
        .await
        .map_err(|_| InferenceError::Storage)?
    {
        return Ok(None);
    }
    check_lease(transaction, active.lease_until, None).await?;
    Ok(Some(NativeRoundSubscriber {
        claim: claim.clone(),
        requester,
        room: active.room_id,
        inputs,
        correlation_ref: active.correlation_ref,
        lease_until: active.lease_until,
    }))
}
