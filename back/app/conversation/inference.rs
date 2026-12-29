//! Authorize model requests against the current Conversation or Deep claim.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        agent::dialogue::{human_dialogue_allowed, lock_human_dialogue},
        harness::checkpoint::Checkpoint,
        harness::contracts::{InferenceError, InferenceOrigin, InferenceRequest},
    },
    core::params::crypto::Encryption,
};

pub(crate) mod runtime_snapshot;
mod display;
pub(crate) use display::{lock_current_input, lock_repository_origin};
mod native_source;
pub(crate) use native_source::{NativeRoundSource, authorize_native_round_source};

use super::{
    deep_checkout::{self, CheckoutBinding},
    deep_text_admission::{
        canonical_history, native_target,
        pending_text::{REDIRECT_SOURCE_FIELD, verify_redirect_source},
    },
};

/// A claim issued by the Conversation worker after choosing the round model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RoundClaim {
    pub round_id: Uuid,
    pub attempt_id: Uuid,
    pub lease_token: Uuid,
    pub agent_id: i32,
    pub model_id: i32,
    pub model_code: String,
    pub reasoning_effort: Option<String>,
    pub request_limit: Option<u32>,
}

impl RoundClaim {
    pub fn origin(&self) -> InferenceOrigin {
        InferenceOrigin::Conversation {
            round_id: self.round_id,
        }
    }

    pub fn permits(&self, request: &InferenceRequest) -> bool {
        request.origin == self.origin()
            && request.run_id == self.round_id
            && request.llm_id == self.model_id
            && request.purpose == "conversation.text"
            && request_effort_matches(request, self.reasoning_effort.as_deref())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DeepDriver {
    Internal,
    ClaudeEmbedded,
}

impl DeepDriver {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Internal => "internal",
            Self::ClaudeEmbedded => "claude_embedded",
        }
    }
}

/// Trusted Deep worker state or a verified, scoped Claude credential.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeepClaim {
    pub session_id: Uuid,
    pub submission_id: Uuid,
    pub lease_token: Uuid,
    pub agent_id: i32,
    pub model_id: i32,
    pub model_code: String,
    pub reasoning_effort: Option<String>,
    pub request_limit: Option<u32>,
    pub driver: DeepDriver,
}

impl DeepClaim {
    pub fn origin(&self) -> InferenceOrigin {
        InferenceOrigin::Deep {
            session_id: self.session_id,
            submission_id: self.submission_id,
        }
    }

    pub fn permits(&self, request: &InferenceRequest) -> bool {
        request.origin == self.origin()
            && request.run_id == self.submission_id
            && request.llm_id == self.model_id
            && request.purpose == "conversation.deep"
            && request_effort_matches(request, self.reasoning_effort.as_deref())
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ConversationAuthority {
    pub context_service: Option<String>,
    pub requester_user_id: Option<i32>,
    pub room_id: Uuid,
    pub lease_until: DateTime<Utc>,
    pub request_limit: Option<u32>,
    pub correlation_ref: String,
    pub(super) canonical_prompt_digest: Option<[u8; 32]>,
    pub(super) checkout: Option<CheckoutBinding>,
}

impl ConversationAuthority {
    pub(crate) fn has_checkout(&self) -> bool {
        self.checkout.is_some()
    }

    pub(super) fn validate_prompt_history(
        &self,
        request: &InferenceRequest,
    ) -> Result<(), InferenceError> {
        if let Some(expected) = self.canonical_prompt_digest
            && canonical_history::prompt_digest(&request.history)? != expected
        {
            return Err(InferenceError::Forbidden);
        }
        Ok(())
    }
}

/// Select the transport features before minting. This is not authorization.
pub(crate) async fn has_bound_checkout(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &DeepClaim,
) -> Result<bool, InferenceError> {
    sqlx::query_scalar(
        "SELECT workspace_bound OR workspace_id IS NOT NULL FROM public.deep_sessions
         WHERE id=$1 AND agent_id=$2 FOR SHARE",
    )
    .bind(claim.session_id)
    .bind(claim.agent_id)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)
}

#[derive(FromRow)]
struct ActiveRound {
    room_id: Uuid,
    connection_id: i32,
    service_id: i32,
    requester_user_id: Option<i32>,
    lease_until: DateTime<Utc>,
    admission: Value,
}

#[derive(FromRow)]
struct ActiveSubmission {
    room_id: Uuid,
    connection_id: i32,
    service_id: i32,
    requester_user_id: i32,
    message_id: Uuid,
    lease_until: Option<DateTime<Utc>>,
    admission: Value,
    target: Value,
    workspace_bound: bool,
    workspace_id: Option<Uuid>,
    encrypted_checkpoint: Option<String>,
    native_session: Option<String>,
    native_history: Option<String>,
    has_native_history: bool,
    #[sqlx(skip)]
    canonical_prompt_digest: Option<[u8; 32]>,
    #[sqlx(skip)]
    checkout: Option<CheckoutBinding>,
}

/// The caller commits the admission and journal before doing provider I/O.
/// This path handles canonical human input to a native Chat text round.
pub(crate) async fn authorize_round(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &RoundClaim,
) -> Result<ConversationAuthority, InferenceError> {
    check_round(transaction, claim, None).await
}

/// Chat readers lock the user before the room. Keep that order here too.
/// Otherwise a queued account writer can block the later dialogue check
/// behind a reader that is itself waiting for this room. The room still
/// precedes the round or session to avoid a lock upgrade during tool use.
pub(crate) async fn lock_directory_room(
    tx: &mut Transaction<'_, Postgres>,
    origin: InferenceOrigin,
) -> Result<(), InferenceError> {
    let (table, id) = match origin {
        InferenceOrigin::Conversation { round_id } => ("conversation_rounds", round_id),
        InferenceOrigin::Deep { session_id, .. } => ("deep_sessions", session_id),
        _ => return Err(InferenceError::Forbidden),
    };
    // Materialize the optional requester before locking the room. This
    // only orders locks. Origin, membership and dialogue checks still run.
    sqlx::query(&format!(
        "WITH origin AS MATERIALIZED (
             SELECT r.room_id, (SELECT u.id FROM public.users u
                 WHERE u.id=r.requester_user_id FOR SHARE) AS requester
             FROM public.{table} r WHERE r.id=$1
         )
         SELECT room.id, origin.requester FROM public.messenger_rooms room
         JOIN origin ON origin.room_id=room.id
         WHERE room.kind='direct' AND room.deleted_at IS NULL
         FOR UPDATE OF room"
    ))
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    Ok(())
}

/// The internal Deep directory is reserved to the requesting owner of a
/// native direct room. Return the locked scope to reuse it in this transaction.
pub(crate) async fn deep_directory(
    tx: &mut Transaction<'_, Postgres>,
    claim: &DeepClaim,
    requester: i32,
    key: Option<&Encryption>,
    terminal_at: Option<DateTime<Utc>>,
) -> Result<Option<ConversationAuthority>, InferenceError> {
    if (claim.driver == DeepDriver::ClaudeEmbedded) != key.is_some() {
        return Ok(None);
    }
    let scope = live_deep_authority(tx, claim, key, terminal_at).await?;
    if scope.requester_user_id != Some(requester) || scope.checkout.is_some()
        || !owns_directory_room(tx, scope.room_id, claim.agent_id, requester).await?
    {
        return Ok(None);
    }
    Ok(Some(scope))
}

/// Call only after checking the exact round lease and requester in this
/// transaction. Ordinary text in other rooms remains available without tools.
pub(crate) async fn owns_directory_room(
    tx: &mut Transaction<'_, Postgres>,
    room: Uuid,
    agent: i32,
    requester: i32,
) -> Result<bool, InferenceError> {
    // Serialize the membership snapshot even against inserts that only
    // take a foreign-key KEY SHARE lock. Never wait for a lock upgrade.
    if sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.messenger_rooms
        WHERE id=$1 AND kind='direct' AND deleted_at IS NULL
        FOR UPDATE SKIP LOCKED",
    )
    .bind(room)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?
    .is_none()
    {
        return Ok(false);
    }
    direct_room_members(tx, room, agent, requester).await
}

/// Native Chat creates both participants with the room. Check the pair at
/// admission under the existing room lock, without upgrading that lock.
pub(super) async fn direct_room_members(
    tx: &mut Transaction<'_, Postgres>,
    room: Uuid,
    agent: i32,
    requester: i32,
) -> Result<bool, InferenceError> {
    let members = sqlx::query_as::<_, (Option<i32>, Option<i32>, bool)>(
        "SELECT u.galaris_user_id,u.agent_id,u.is_ai
         FROM public.messenger_rooms room
         JOIN public.connections c ON c.id=room.connection_id AND c.active AND c.agent_id=$2
         JOIN public.agents a ON a.id=$2 AND a.user_id=$3 AND a.deleted_at IS NULL
         JOIN public.users owner ON owner.id=a.user_id AND owner.is_active
         JOIN public.messenger_room_users m ON m.room_id=room.id
         JOIN public.messenger_users u ON u.id=m.user_id
         WHERE room.id=$1 AND room.kind='direct' AND room.deleted_at IS NULL
         FOR SHARE OF room,c,a,owner,m,u",
    )
    .bind(room)
    .bind(agent)
    .bind(requester)
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    Ok(members.contains(&(Some(requester), None, false))
        && members.iter().all(|member| {
            *member == (Some(requester), None, false) || *member == (None, Some(agent), true)
        }))
}

/// Re-check an unchanged claim for terminal evidence committed within its lease.
pub(crate) async fn authorize_round_terminal(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &RoundClaim,
    completed_at: DateTime<Utc>,
) -> Result<ConversationAuthority, InferenceError> {
    check_round(transaction, claim, Some(completed_at)).await
}

async fn check_round(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &RoundClaim,
    terminal_at: Option<DateTime<Utc>>,
) -> Result<ConversationAuthority, InferenceError> {
    let active = sqlx::query_as::<_, ActiveRound>(
        "SELECT room.id AS room_id, connection.id AS connection_id, connection.service_id,
                round.requester_user_id, round.lease_expires_at AS lease_until,
                attempt.inference_admission AS admission
         FROM public.messenger_rooms room
         JOIN public.connections connection ON connection.id = room.connection_id AND connection.active
         JOIN public.services service ON service.id = connection.service_id AND service.code = 'chat'
         JOIN public.conversation_rounds round ON round.room_id = room.id
         JOIN public.conversation_round_attempts attempt ON attempt.round_id = round.id
         WHERE round.id = $1 AND attempt.id = $2 AND round.lease_token = $3
           AND attempt.lease_token = round.lease_token AND attempt.attempt_number = round.attempt_count
           AND connection.agent_id = $4 AND room.deleted_at IS NULL AND room.conversation_type = 'text'
           AND round.voice_session_id IS NULL AND round.driver_code = 'internal'
           AND round.status IN ('CLAIMED', 'RUNNING') AND round.control_action IS NULL
           AND NOT round.contact_authorization_pending AND round.lease_expires_at IS NOT NULL
           AND attempt.status = 'CLAIMED' AND attempt.finished_at IS NULL
           AND jsonb_typeof(attempt.inference_admission) = 'object'
         FOR SHARE OF room, connection, service, round, attempt",
    )
    .bind(claim.round_id)
    .bind(claim.attempt_id)
    .bind(claim.lease_token)
    .bind(claim.agent_id)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;

    if active
        .admission
        .get(canonical_history::DIGEST_FIELD)
        .is_some()
        || !matches_binding(
            &active.admission,
            claim.model_id,
            &claim.model_code,
            claim.reasoning_effort.as_deref(),
            claim.request_limit,
            None,
        )
    {
        return Err(InferenceError::Forbidden);
    }
    let inputs = sqlx::query_as::<_, (Uuid, Option<String>)>(
        "SELECT i.message_id, m.metadata->>'chat_context_service'
         FROM public.conversation_round_messages i JOIN public.messenger_messages m ON m.id=i.message_id
         WHERE i.round_id = $1 AND i.role = 'input' ORDER BY i.sequence FOR SHARE OF i",
    )
    .bind(claim.round_id)
    .fetch_all(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?;
    // Only the latest input selects a service, including when a paused round resumes.
    let context_service = inputs.last().and_then(|(_, service)| service.clone());
    let inputs: Vec<_> = inputs.into_iter().map(|(id, _)| id).collect();
    let senders = lock_native_senders(
        transaction,
        &inputs,
        active.room_id,
        active.connection_id,
        active.service_id,
        claim.agent_id,
    )
    .await?;
    if active
        .requester_user_id
        .is_some_and(|requester| !senders.contains(&requester))
    {
        return Err(InferenceError::Forbidden);
    }
    check_lease(transaction, active.lease_until, terminal_at).await?;
    Ok(ConversationAuthority {
        context_service,
        requester_user_id: active.requester_user_id,
        room_id: active.room_id,
        lease_until: active.lease_until,
        request_limit: claim.request_limit,
        correlation_ref: format!("round:{}:attempt:{}", claim.round_id, claim.attempt_id),
        canonical_prompt_digest: None,
        checkout: None,
    })
}

pub(crate) async fn authorize_deep(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &DeepClaim,
    encryption: Option<&Encryption>,
) -> Result<ConversationAuthority, InferenceError> {
    live_deep_authority(transaction, claim, encryption, None).await
}

/// Re-check an unchanged submission for terminal evidence committed within its lease.
pub(crate) async fn authorize_deep_terminal(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &DeepClaim,
    encryption: Option<&Encryption>,
    completed_at: DateTime<Utc>,
) -> Result<ConversationAuthority, InferenceError> {
    live_deep_authority(transaction, claim, encryption, Some(completed_at)).await
}

async fn live_deep_authority(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &DeepClaim,
    encryption: Option<&Encryption>,
    terminal_at: Option<DateTime<Utc>>,
) -> Result<ConversationAuthority, InferenceError> {
    let active = check_deep(transaction, claim, encryption, false).await?;
    let lease_until = active.lease_until.ok_or(InferenceError::Forbidden)?;
    check_lease(transaction, lease_until, terminal_at).await?;
    Ok(ConversationAuthority {
        context_service: None,
        requester_user_id: Some(active.requester_user_id),
        room_id: active.room_id,
        lease_until,
        request_limit: claim.request_limit,
        correlation_ref: format!(
            "deep:{}:submission:{}",
            claim.session_id, claim.submission_id
        ),
        canonical_prompt_digest: active.canonical_prompt_digest,
        checkout: active.checkout,
    })
}

/// Recheck the canonical conversation while it is parked. This scope cannot
/// mint a provider credential because a parked submission has no live lease.
pub(super) async fn authorize_deep_parked(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &DeepClaim,
    encryption: &Encryption,
) -> Result<(Uuid, i32), InferenceError> {
    if claim.driver != DeepDriver::ClaudeEmbedded {
        return Err(InferenceError::Forbidden);
    }
    let scope = check_deep(transaction, claim, Some(encryption), true).await?;
    Ok((scope.room_id, scope.requester_user_id))
}

async fn check_deep(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &DeepClaim,
    encryption: Option<&Encryption>,
    parked: bool,
) -> Result<ActiveSubmission, InferenceError> {
    let mut active = sqlx::query_as::<_, ActiveSubmission>(
        "SELECT room.id AS room_id, connection.id AS connection_id, connection.service_id,
                session.requester_user_id, submission.message_id,
                submission.lease_until, submission.inference_admission AS admission,
                session.target, session.workspace_bound, session.workspace_id,
                submission.encrypted_checkpoint, session.native_session,
                session.native_history IS NOT NULL AS has_native_history,
                CASE WHEN session.target#>'{metadata,rust_native_text}' = 'true'::jsonb
                     AND NOT ((session.target->'metadata') ? 'canonical_history_source')
                     THEN session.native_history END AS native_history
         FROM public.messenger_rooms room
         JOIN public.connections connection ON connection.id = room.connection_id AND connection.active
         JOIN public.services service ON service.id = connection.service_id AND service.code = 'chat'
         JOIN public.deep_sessions session ON session.room_id = room.id AND session.agent_id = connection.agent_id
         JOIN public.agents agent ON agent.id = session.agent_id AND agent.deleted_at IS NULL
         JOIN public.deep_submissions submission ON submission.session_id = session.id
         WHERE session.id = $1 AND submission.id = $2
           AND session.agent_id = $4 AND session.driver_code = $5 AND session.closed_at IS NULL
           AND room.deleted_at IS NULL AND room.conversation_type = 'text' AND room.kind = 'direct'
           AND NOT submission.stop_requested
           AND ((NOT $6 AND submission.state = 'running' AND submission.lease_token = $3
                        AND submission.lease_until IS NOT NULL)
                OR ($6 AND submission.state = 'waiting_approval' AND submission.lease_token IS NULL
                       AND submission.lease_until IS NULL AND submission.response_message_id IS NULL
                       AND session.target#>'{metadata,rust_native_text}' = 'true'::jsonb))
           AND ($5 <> 'internal' OR agent.agent_driver IN ('internal','claude_embedded'))
           AND jsonb_typeof(submission.inference_admission) = 'object'
         FOR SHARE OF room, connection, service, session, agent, submission",
    )
    .bind(claim.session_id)
    .bind(claim.submission_id)
    .bind(claim.lease_token)
    .bind(claim.agent_id)
    .bind(claim.driver.code())
    .bind(parked)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;

    if claim.driver != DeepDriver::Internal && active.admission.get("native_directory").is_some() {
        return Err(InferenceError::Forbidden);
    }
    let redirect_proof = active.admission.get(REDIRECT_SOURCE_FIELD);
    let checkout_proof = active.admission.get(deep_checkout::FIELD);
    let mut binding = std::borrow::Cow::Borrowed(&active.admission);
    if redirect_proof.is_some() {
        binding
            .to_mut()
            .as_object_mut()
            .ok_or(InferenceError::Forbidden)?
            .remove(REDIRECT_SOURCE_FIELD);
    }
    if checkout_proof.is_some() {
        binding
            .to_mut()
            .as_object_mut()
            .ok_or(InferenceError::Forbidden)?
            .remove(deep_checkout::FIELD);
    }
    if !matches_binding(
        &binding,
        claim.model_id,
        &claim.model_code,
        claim.reasoning_effort.as_deref(),
        claim.request_limit,
        Some(claim.lease_token),
    ) || !matches_deep_target(&active.target, claim)
    {
        return Err(InferenceError::Forbidden);
    }
    active.checkout = CheckoutBinding::read(
        &active.target,
        claim.agent_id,
        active.workspace_bound,
        active.workspace_id,
    )?;
    if active
        .checkout
        .as_ref()
        .map(|binding| json!(binding))
        .as_ref()
        != checkout_proof
    {
        return Err(InferenceError::Forbidden);
    }
    if let Some(binding) = active.checkout.as_ref() {
        if claim.driver != DeepDriver::ClaudeEmbedded || parked || redirect_proof.is_some() {
            return Err(InferenceError::Forbidden);
        }
        let current = CheckoutBinding::admit(
            transaction,
            binding.scope(active.room_id, claim.agent_id, active.requester_user_id),
            encryption.ok_or(InferenceError::Forbidden)?,
        )
        .await
        .map_err(|error| match error {
            InferenceError::Unavailable(_) => InferenceError::Forbidden,
            error => error,
        })?;
        if current != *binding {
            return Err(InferenceError::Forbidden);
        }
        let matches_note: bool = sqlx::query_scalar(
            "SELECT metadata->'rust_chat_displayed_repository' IS NULL
                 OR metadata->'rust_chat_displayed_repository'=to_jsonb($2::uuid)
             FROM public.messenger_messages WHERE id=$1 FOR SHARE",
        )
        .bind(active.message_id)
        .bind(binding.workspace)
        .fetch_optional(&mut **transaction)
        .await
        .map_err(|_| InferenceError::Storage)?
        .unwrap_or(false);
        if !matches_note {
            return Err(InferenceError::Forbidden);
        }
    }
    if let Some(proof) = redirect_proof {
        if active.target != native_target(claim.agent_id, claim.driver.code()) {
            return Err(InferenceError::Forbidden);
        }
        verify_redirect_source(transaction, claim, active.requester_user_id, proof).await?;
    }
    if claim.driver == DeepDriver::ClaudeEmbedded
        && active.target["metadata"]["rust_native_text"] == true
    {
        if active.native_session.is_some() {
            return Err(InferenceError::Forbidden);
        }
        if let Some(sealed) = active.native_history.as_deref() {
            let history = super::execution::claude_history::History::read(
                encryption.ok_or(InferenceError::Forbidden)?,
                sealed,
                claim.session_id,
                claim.agent_id,
                active.requester_user_id,
            )?;
            if !history
                .valid(
                    transaction,
                    encryption.ok_or(InferenceError::Forbidden)?,
                    claim.model_id,
                    &claim.model_code,
                )
                .await?
            {
                return Err(InferenceError::Forbidden);
            }
        }
    }
    if parked {
        let sealed = active
            .encrypted_checkpoint
            .as_deref()
            .ok_or(InferenceError::Forbidden)?;
        let status = Checkpoint::status_from_encrypted(
            sealed,
            encryption.ok_or(InferenceError::Forbidden)?,
            claim.driver.code(),
            &claim.submission_id.to_string(),
        )
        .map_err(|_| InferenceError::Forbidden)?;
        if status != "waiting_for_authorization" {
            return Err(InferenceError::Forbidden);
        }
    } else if let Some(checkpoint) = active.encrypted_checkpoint.as_deref()
        && claim.driver == DeepDriver::ClaudeEmbedded
    {
        authorize_checkpoint(checkpoint, encryption, claim.submission_id)?;
    }

    let senders = lock_native_senders(
        transaction,
        &[active.message_id],
        active.room_id,
        active.connection_id,
        active.service_id,
        claim.agent_id,
    )
    .await?;
    if !senders.contains(&active.requester_user_id) {
        return Err(InferenceError::Forbidden);
    }
    let source = canonical_history::source(&active.target, claim.agent_id)?;
    let proof = active.admission.get(canonical_history::DIGEST_FIELD);
    match (source, proof) {
        (None, None) => {}
        (archive, Some(proof))
            if claim.driver == DeepDriver::ClaudeEmbedded
                && !active.has_native_history
                && (archive.is_some()
                    || active.target == native_target(claim.agent_id, claim.driver.code())) =>
        {
            let saved = canonical_history::snapshot(
                transaction,
                &canonical_history::Scope {
                    room: active.room_id,
                    agent: claim.agent_id,
                    requester: active.requester_user_id,
                    archive,
                    successor: claim.session_id,
                    input: active.message_id,
                    workspace: active.checkout.as_ref().map(|binding| binding.workspace),
                },
                active.admission.get("history_pairs").and_then(Value::as_i64),
                proof.as_str(),
            )
            .await?;
            if proof.as_str() != Some(&saved.digest) {
                return Err(InferenceError::Forbidden);
            }
            active.canonical_prompt_digest =
                Some(canonical_history::prompt_digest(&saved.messages)?);
        }
        _ => return Err(InferenceError::Forbidden),
    }
    Ok(active)
}

/// Read each exact linked sender from the journal, retain its current room
/// membership, then apply the same dialogue policy used for human contact.
async fn lock_native_senders(
    transaction: &mut Transaction<'_, Postgres>,
    input_ids: &[Uuid],
    room_id: Uuid,
    connection_id: i32,
    service_id: i32,
    agent_id: i32,
) -> Result<BTreeSet<i32>, InferenceError> {
    let identified = native_sender_ids(
        transaction,
        input_ids,
        room_id,
        connection_id,
        service_id,
        true,
    )
    .await?;
    if identified.is_empty() || identified.len() != input_ids.len() {
        return Err(InferenceError::Forbidden);
    }
    let senders: BTreeSet<_> = identified.into_iter().collect();
    for &user_id in &senders {
        if !lock_human_dialogue(transaction, agent_id, user_id)
            .await
            .map_err(|_| InferenceError::Storage)?
        {
            return Err(InferenceError::Forbidden);
        }
    }
    Ok(senders)
}

pub(super) async fn deep_input_visible(
    db: &mut Transaction<'_, Postgres>,
    message: Uuid,
    room: Uuid,
    connection: i32,
    service: i32,
    agent: i32,
    requester: i32,
) -> Result<bool, InferenceError> {
    let senders = native_sender_ids(db, &[message], room, connection, service, false).await?;
    if senders != [requester] {
        return Ok(false);
    }
    human_dialogue_allowed(db, agent, requester)
        .await
        .map_err(|_| InferenceError::Storage)
}

async fn native_sender_ids(
    transaction: &mut Transaction<'_, Postgres>,
    input_ids: &[Uuid],
    room_id: Uuid,
    connection_id: i32,
    service_id: i32,
    lock: bool,
) -> Result<Vec<i32>, InferenceError> {
    let lock = if lock {
        "FOR SHARE OF message, sender, member"
    } else {
        ""
    };
    sqlx::query_scalar::<_, i32>(&format!(
        "SELECT sender.galaris_user_id
         FROM public.messenger_messages message
         JOIN public.messenger_users sender
           ON sender.service_id = message.service_id AND sender.external_id = message.user_id
         JOIN public.messenger_room_users member
           ON member.room_id = message.messenger_room_id AND member.user_id = sender.id
         WHERE message.id = ANY($1) AND message.messenger_room_id = $2
           AND message.connection_id = $3 AND message.service_id = $4
           AND message.platform = 'internal' AND message.direction = 'inbound' AND message.deleted_at IS NULL
           AND sender.deleted_at IS NULL AND sender.agent_id IS NULL AND NOT sender.is_ai
           AND sender.galaris_user_id IS NOT NULL
           AND (message.messenger_user_id IS NULL OR message.messenger_user_id = sender.id)
           AND (message.sender_messenger_user_id IS NULL OR message.sender_messenger_user_id = sender.id)
         ORDER BY message.journal_position {lock}",
    ))
    .bind(input_ids)
    .bind(room_id)
    .bind(connection_id)
    .bind(service_id)
    .fetch_all(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)
}

pub(crate) async fn round_french(db: &mut sqlx::PgConnection, round_id: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT lower(coalesce(language,'en'))='fr' FROM public.conversation_rounds WHERE id=$1")
        .bind(round_id)
        .fetch_one(db)
        .await
}

pub(crate) async fn check_lease(
    transaction: &mut Transaction<'_, Postgres>,
    lease_until: DateTime<Utc>,
    terminal_at: Option<DateTime<Utc>>,
) -> Result<(), InferenceError> {
    if let Some(completed_at) = terminal_at {
        return (completed_at < lease_until)
            .then_some(())
            .ok_or(InferenceError::Forbidden);
    }
    let live = sqlx::query_scalar::<_, bool>("SELECT clock_timestamp() < $1::timestamptz")
        .bind(lease_until)
        .fetch_one(&mut **transaction)
        .await
        .map_err(|_| InferenceError::Storage)?;
    live.then_some(()).ok_or(InferenceError::Forbidden)
}

fn request_effort_matches(request: &InferenceRequest, expected: Option<&str>) -> bool {
    request
        .parameters
        .additional
        .get("reasoning_effort")
        .unwrap_or(&Value::Null)
        == &json!(expected)
}

pub(super) fn matches_binding(
    stored: &Value,
    model_id: i32,
    model_code: &str,
    reasoning_effort: Option<&str>,
    request_limit: Option<u32>,
    lease_token: Option<Uuid>,
) -> bool {
    let Some(mut admission) = stored.as_object().cloned() else {
        return false;
    };
    if request_limit == Some(0) {
        return false;
    }
    let mut expected = json!({
        "model_id": model_id, "model_code": model_code, "reasoning_effort": reasoning_effort,
    });
    if admission.contains_key("request_limit") {
        expected["request_limit"] = json!(request_limit);
        if request_limit.is_none() {
            return false;
        }
    }
    if let Some(lease_token) = lease_token {
        expected["claim"] = json!(lease_token);
    }
    admission.remove("tool_call_limit");
    admission.remove("tool_calls_used");
    if admission.remove("history_pairs").is_some_and(|count| {
        lease_token.is_none() || count.as_i64().is_none_or(|value| value < 0)
    }) {
        return false;
    }
    // An ordinary Chat attempt may carry one sealed human decision. Its
    // identity, session, scope and message are verified by Messenger at use.
    if admission.remove("native_choice").is_some_and(|proof| {
        lease_token.is_some() || proof.as_str().is_none_or(|v| v.is_empty())
    }) {
        return false;
    }
    if admission.remove("native_submissions").is_some_and(|v| {
        !v.is_object() || admission.get("native_effect") != Some(&Value::Bool(true))
    }) {
        return false;
    }
    if admission
        .remove("native_effect")
        .is_some_and(|v| v != Value::Bool(true) || !admission.contains_key("native_directory"))
    {
        return false;
    }
    if let Some(proof) = admission.remove("native_directory")
        && !proof.is_string()
        && !(lease_token.is_none()
            && proof.as_object().is_some_and(|fields| fields.len() == 1)
            && proof["run_file"].as_str().is_some_and(|digest| {
                digest.len() == 64 && digest.bytes().all(|c| c.is_ascii_hexdigit())
            }))
    {
        return false;
    }
    if admission
        .remove(canonical_history::DIGEST_FIELD)
        .is_some_and(|proof| !canonical_history::valid_digest(&proof))
    {
        return false;
    }
    Value::Object(admission) == expected
}

pub(super) fn matches_deep_target(target: &Value, claim: &DeepClaim) -> bool {
    let driver = claim.driver.code();
    let target_ref = format!("agent:{}:driver:{driver}", claim.agent_id);
    target["provider_code"].as_str() == Some(driver)
        && target["target_ref"].as_str() == Some(target_ref.as_str())
        && target["transport"].as_str() == Some("embedded")
        && target
            .get("ready")
            .is_none_or(|value| value.as_bool() == Some(true))
        && target
            .get("revision")
            .is_none_or(|value| value.as_str() == Some(""))
}

fn authorize_checkpoint(
    stored: &str,
    encryption: Option<&Encryption>,
    submission_id: Uuid,
) -> Result<(), InferenceError> {
    let status = Checkpoint::status_from_encrypted(
        stored,
        encryption.ok_or(InferenceError::Forbidden)?,
        DeepDriver::ClaudeEmbedded.code(),
        &submission_id.to_string(),
    )
    .map_err(|_| InferenceError::Forbidden)?;
    (status == "running")
        .then_some(())
        .ok_or(InferenceError::Forbidden)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_binding_fences_claim_and_preserves_a_frozen_request_allowance() {
        let lease = Uuid::new_v4();
        let mut stored = json!({
            "model_id": 1, "model_code": "synthetic-claude", "reasoning_effort": "high",
            "claim": lease, "request_limit": 5, "tool_call_limit": 3, "tool_calls_used": 2,
        });
        let matches = |stored: &Value, limit, lease| {
            matches_binding(stored, 1, "synthetic-claude", Some("high"), limit, lease)
        };
        assert!(matches(&stored, Some(5), Some(lease)));
        assert!(!matches(&stored, Some(6), Some(lease)));
        assert!(!matches(&stored, Some(5), Some(Uuid::new_v4())));
        assert!(!matches(&stored, None, Some(lease)));
        stored.as_object_mut().unwrap().remove("request_limit");
        assert!(matches(&stored, Some(6), Some(lease)));
    }

    #[test]
    fn claude_checkpoint_denies_a_parked_or_unverified_lease() {
        let key =
            Encryption::from_master_key(Some("synthetic checkpoint encryption material"), false)
                .unwrap();
        let submission = Uuid::new_v4();
        let record = |status| {
            key.encrypt(
                &json!({
                    "driver_code": "claude_embedded",
                    "runtime_run_id": submission,
                    "status": status,
                    "data": {"format": "galaris.claude-effects/v1", "effects": []},
                })
                .to_string(),
            )
        };
        assert!(authorize_checkpoint(&record("running"), Some(&key), submission).is_ok());
        assert_eq!(
            authorize_checkpoint(&record("waiting_for_authorization"), Some(&key), submission),
            Err(InferenceError::Forbidden)
        );
        assert_eq!(
            authorize_checkpoint(&record("running"), None, submission),
            Err(InferenceError::Forbidden)
        );
        assert_eq!(
            authorize_checkpoint(&record("running"), Some(&key), Uuid::new_v4()),
            Err(InferenceError::Forbidden)
        );
        assert_eq!(
            authorize_checkpoint("invalid-ciphertext", Some(&key), submission),
            Err(InferenceError::Forbidden)
        );
    }
}

#[cfg(test)]
#[path = "inference/postgres_tests.rs"]
pub(super) mod postgres_tests;
