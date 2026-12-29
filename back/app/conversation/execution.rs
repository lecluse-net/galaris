//! Connect the shared inference journal to the owner of native Chat turns.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        harness::{
            contracts::{AIResult, InferenceError, InferenceOrigin, InferenceRequest, Output},
            inference::InferenceFacade,
        },
        incident::{ConversationRecovery, mark_conversation_recovered},
        llm::{
            embedded_limit::{self, LimitError},
            profile_selection::{FallbackModel, resolve_chat_fallback_in},
            store::{InferenceAuthority, InferenceState, InferenceStore, StoreError},
        },
        messenger::native_reply::{Reply, ReplySource, lock_text_room, publish_reply},
    },
    core::params::crypto::Encryption,
};

use super::inference::{
    ConversationAuthority, DeepClaim, DeepDriver, NativeRoundSource, RoundClaim,
    authorize_deep, authorize_deep_terminal, authorize_native_round_source, authorize_round,
    authorize_round_terminal,
};
use super::{image_input, work_command::worker as work_preparation};

mod claude;
pub(super) mod claude_history;
mod claude_queue;
pub(super) mod deep_stream;
pub(crate) mod directory;
pub(super) mod external_deep;
pub(crate) use external_deep::{managed_deep_snapshot, serve_external_deep};
mod incident;
pub(super) use incident::capture_round_failure;
pub(super) mod projection;
mod recovery;
pub(crate) mod external_text;
pub(crate) use external_text::serve_external_text;
pub(crate) use claude_queue::{enqueue_claude_deep, serve_claude_deep};

pub(crate) const NATIVE_TEXT_WORKER: &str = "rust-native-chat";
pub(super) const LEASE_SECONDS: i32 = 45;
const MAX_ROUND_FAILURES: i64 = 2;
const CANNOT_COMPLETE: &str = "The native conversation inference did not complete.";

pub(super) fn round_error(language: &str, result: &Value, stored: &str) -> String {
    if stored == CANNOT_COMPLETE
        && let Some(metadata) = result["metadata"].as_object()
        && let Some(message) = incident::failure_reason(language, metadata)
    {
        return message;
    }
    stored.to_owned()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum OriginClaim {
    Round(RoundClaim),
    Deep(DeepClaim),
}

impl OriginClaim {
    fn inference_id(&self) -> Uuid {
        match self {
            Self::Round(claim) => claim.attempt_id,
            Self::Deep(claim) => claim.lease_token,
        }
    }

    fn agent_id(&self) -> i32 {
        match self {
            Self::Round(claim) => claim.agent_id,
            Self::Deep(claim) => claim.agent_id,
        }
    }

    fn manual_driver(&self) -> bool {
        matches!(self, Self::Deep(claim) if claim.driver == DeepDriver::ClaudeEmbedded)
    }

    fn permits(&self, id: Uuid, request: &InferenceRequest) -> bool {
        if id != self.inference_id() || !matches!(request.output, Output::Text) {
            return false;
        }
        match self {
            Self::Round(claim) => claim.permits(request),
            Self::Deep(claim) => claim.permits(request),
        }
    }

    async fn authorize(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        encryption: Option<&Encryption>,
        terminal_at: Option<DateTime<Utc>>,
    ) -> Result<ConversationAuthority, InferenceError> {
        match (self, terminal_at) {
            (Self::Round(claim), None) => authorize_round(transaction, claim).await,
            (Self::Deep(claim), None) => authorize_deep(transaction, claim, encryption).await,
            (Self::Round(claim), Some(at)) => {
                authorize_round_terminal(transaction, claim, at).await
            }
            (Self::Deep(claim), Some(at)) => {
                authorize_deep_terminal(transaction, claim, encryption, at).await
            }
        }
    }

    async fn lock_room(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
    ) -> Result<bool, InferenceError> {
        let origin = match self {
            Self::Round(claim) => claim.origin(),
            Self::Deep(claim) => claim.origin(),
        };
        crate::app::messenger::native_reply::lock_origin_room(transaction, origin).await
    }

    async fn require_fresh_text(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
    ) -> Result<(), InferenceError> {
        self.require_text(transaction, false).await
    }

    async fn require_text(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        allow_running_checkpoint: bool,
    ) -> Result<(), InferenceError> {
        let eligible: bool = match self {
            Self::Round(claim) => sqlx::query_scalar(
                "SELECT encrypted_checkpoint IS NULL AND NOT effect_started AND delivery_state = 'PENDING'
                 FROM public.conversation_rounds WHERE id = $1",
            ).bind(claim.round_id).fetch_one(&mut **transaction).await,
            Self::Deep(claim) => sqlx::query_scalar(
                "SELECT (d.encrypted_checkpoint IS NULL OR $4)
                        AND (NOT $3 OR (s.native_session IS NULL AND NOT s.fork_pending AND s.fork_native_source IS NULL))
                 FROM public.deep_submissions d JOIN public.deep_sessions s ON s.id = d.session_id
                 WHERE d.id = $1 AND s.id = $2",
            ).bind(claim.submission_id).bind(claim.session_id).bind(self.manual_driver())
             .bind(self.manual_driver() && allow_running_checkpoint)
             .fetch_one(&mut **transaction).await,
        }.map_err(|_| InferenceError::Storage)?;
        eligible.then_some(()).ok_or(InferenceError::Forbidden)
    }
}

pub(crate) struct CallScope {
    pub directory: Option<crate::app::mcp::native::Context>,
    pub memory_requester: Option<i32>,
    pub agent_id: i32,
    pub conversation_round_id: Option<Uuid>,
    pub deep_session_id: Option<Uuid>,
    pub deep_submission_id: Option<Uuid>,
    pub lease_until: DateTime<Utc>,
}

/// Bind the personal connection to the immutable native inference origin
/// before its worker opens the provider credentials.
pub(crate) async fn native_round_source(
    pool: &PgPool,
    inference_id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
) -> Result<NativeRoundSource, InferenceError> {
    let claim = decode_claim(inference_id, request, authority)?;
    let OriginClaim::Round(round) = &claim else {
        return Err(InferenceError::Forbidden);
    };
    let mut transaction = pool.begin().await.map_err(|_| InferenceError::Storage)?;
    check_bound_authority(&mut transaction, &claim, authority, None, None).await?;
    claim.require_fresh_text(&mut transaction).await?;
    let source = authorize_native_round_source(&mut transaction, round)
        .await?
        .ok_or(InferenceError::Forbidden)?;
    transaction
        .commit()
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(source.with_fallback(authority.profile_fallback.as_ref()))
}

/// Submit one logical text inference for the current native round attempt.
pub(crate) async fn enqueue_round(
    transaction: &mut Transaction<'_, Postgres>,
    store: &InferenceStore,
    claim: RoundClaim,
    request: &InferenceRequest,
) -> Result<Uuid, InferenceError> {
    enqueue(
        transaction,
        store,
        OriginClaim::Round(claim),
        request,
        None,
        None,
    )
    .await
}

pub(super) async fn enqueue_resumed_round(
    transaction: &mut Transaction<'_, Postgres>,
    store: &InferenceStore,
    round: RoundClaim,
    request: &InferenceRequest,
    profile_fallback: Option<FallbackModel>,
) -> Result<Uuid, InferenceError> {
    let claim = OriginClaim::Round(round);
    let current = authorize_enqueue(transaction, &claim, request, None).await?;
    persist_enqueue_with_fallback(
        transaction,
        store,
        claim,
        request,
        current,
        None,
        None,
        Some(profile_fallback),
    )
    .await
}

/// Submit the internal driver's Deep inference under its native submission lease.
pub(crate) async fn enqueue_deep(
    transaction: &mut Transaction<'_, Postgres>,
    store: &InferenceStore,
    claim: DeepClaim,
    request: &InferenceRequest,
) -> Result<Uuid, InferenceError> {
    if claim.driver != DeepDriver::Internal {
        return Err(InferenceError::Forbidden);
    }
    enqueue(
        transaction,
        store,
        OriginClaim::Deep(claim),
        request,
        None,
        None,
    )
    .await
}

async fn enqueue(
    transaction: &mut Transaction<'_, Postgres>,
    store: &InferenceStore,
    claim: OriginClaim,
    request: &InferenceRequest,
    encryption: Option<&Encryption>,
    scheduled_worker: Option<&str>,
) -> Result<Uuid, InferenceError> {
    let authority = authorize_enqueue(transaction, &claim, request, encryption).await?;
    persist_enqueue(
        transaction,
        store,
        claim,
        request,
        authority,
        scheduled_worker,
        None,
    )
    .await
}

async fn authorize_enqueue(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &OriginClaim,
    request: &InferenceRequest,
    encryption: Option<&Encryption>,
) -> Result<ConversationAuthority, InferenceError> {
    InferenceFacade::validate(request)?;
    let id = claim.inference_id();
    if !claim.permits(id, request) {
        return Err(InferenceError::Forbidden);
    }
    if !claim.lock_room(transaction).await? {
        return Err(InferenceError::Forbidden);
    }
    let authority = claim.authorize(transaction, encryption, None).await?;
    authority.validate_prompt_history(request)?;
    claim.require_fresh_text(transaction).await?;
    Ok(authority)
}

async fn persist_enqueue(
    transaction: &mut Transaction<'_, Postgres>,
    store: &InferenceStore,
    claim: OriginClaim,
    request: &InferenceRequest,
    authority: ConversationAuthority,
    scheduled_worker: Option<&str>,
    deadline_at: Option<DateTime<Utc>>,
) -> Result<Uuid, InferenceError> {
    persist_enqueue_with_fallback(
        transaction,
        store,
        claim,
        request,
        authority,
        scheduled_worker,
        deadline_at,
        None,
    )
    .await
}

async fn persist_enqueue_with_fallback(
    transaction: &mut Transaction<'_, Postgres>,
    store: &InferenceStore,
    claim: OriginClaim,
    request: &InferenceRequest,
    authority: ConversationAuthority,
    scheduled_worker: Option<&str>,
    deadline_at: Option<DateTime<Utc>>,
    frozen_fallback: Option<Option<FallbackModel>>,
) -> Result<Uuid, InferenceError> {
    let mut conversation_input_ids = match &claim {
        OriginClaim::Round(round) => native_input_ids(transaction, round).await?,
        OriginClaim::Deep(_) => Vec::new(),
    };
    let conversation_image = match &claim {
        OriginClaim::Round(_) if !conversation_input_ids.is_empty() => {
            image_input::bound_image(transaction, &conversation_input_ids).await?
        }
        OriginClaim::Deep(deep) => image_input::deep_image(transaction, deep).await?,
        _ => None,
    };
    let profile_fallback = match (frozen_fallback, &claim) {
        (Some(profile_fallback), _) => profile_fallback,
        (None, OriginClaim::Round(round))
            if !conversation_input_ids.is_empty() && authority.requester_user_id.is_some() =>
        {
            resolve_chat_fallback_in(&mut **transaction, round.agent_id, round.model_id)
                .await
                .map_err(|_| InferenceError::Storage)?
        }
        _ => None,
    };
    let mut payload = serde_json::to_value(request).map_err(|_| InferenceError::Storage)?;
    payload["agent_id"] = json!(claim.agent_id());
    let origin_claim = serde_json::to_value(&claim).map_err(|_| InferenceError::Storage)?;
    let conversation_direct_pair = match (&claim, authority.requester_user_id) {
        (OriginClaim::Round(round), Some(user)) if !conversation_input_ids.is_empty() => {
            Some(super::inference::direct_room_members(
                transaction, authority.room_id, round.agent_id, user,
            ).await?)
        }
        _ => None,
    };
    let conversation_input_id =
        (conversation_input_ids.len() == 1).then(|| conversation_input_ids.remove(0));
    let authority = InferenceAuthority {
        requester_user_id: authority.requester_user_id,
        source_kind: Some("conversation".into()),
        source_id: Some(authority.correlation_ref),
        origin_claim: Some(origin_claim),
        manual_driver: claim.manual_driver(),
        scheduled_worker: scheduled_worker.map(str::to_owned),
        conversation_input_id,
        conversation_input_ids,
        conversation_direct_pair,
        conversation_image,
        profile_fallback,
        ..Default::default()
    };
    if authority.has_conversation_inputs() && authority.requester_user_id.is_some() {
        // The owning attempt keeps the spending counter across Chat retries.
        // Freeze its original ceiling for the execution and approval replay.
        let tool_limit: Option<Value> = sqlx::query_scalar(
            "SELECT inference_admission->'tool_call_limit' FROM public.conversation_round_attempts
             WHERE id=$1 AND worker_id=$2",
        )
        .bind(claim.inference_id())
        .bind(NATIVE_TEXT_WORKER)
        .fetch_one(&mut **transaction)
        .await
        .map_err(|_| InferenceError::Storage)?;
        if let Some(limit) = tool_limit {
            payload["native_tool_limit"] = limit;
        }
    }
    submit_profile(
        transaction, store, claim.inference_id(), &payload, &authority, deadline_at,
    )
    .await
}

/// Only reached after locking the native sender or validating an external
/// contact's connection and consent. The policy decision never upgrades the
/// source to a local Chat requester. Deep keeps its own submission lease.
pub(super) async fn submit_profile(
    transaction: &mut Transaction<'_, Postgres>,
    store: &InferenceStore,
    run: Uuid,
    payload: &Value,
    authority: &InferenceAuthority,
    deadline_at: Option<DateTime<Utc>>,
) -> Result<Uuid, InferenceError> {
    let prompt = payload["prompt"].as_str().ok_or(InferenceError::Forbidden)?;
    let (profile, command) = crate::app::agent::execution::Profile::bind(
        store,
        transaction,
        run,
        payload,
        authority,
        deadline_at,
        super::routing::human_dispatch(prompt)?,
    )
    .map_err(store_error)?;
    crate::app::agent::execution::submit(profile, command)
        .await
        .map(|_| run)
        .map_err(|error| store_error(error.store_error()))
}

/// Revalidate the exact authorizing origin before claiming a provider permit.
pub(crate) async fn authorize_call(
    transaction: &mut Transaction<'_, Postgres>,
    inference_id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
    encryption: Option<&Encryption>,
) -> Result<CallScope, InferenceError> {
    authorize_bound_call(
        transaction,
        inference_id,
        request,
        authority,
        encryption,
        true,
    )
    .await
}

/// The paid alternate of a failed physical call shares the admitted model request.
/// The LLM journal checks the exact failed predecessor before admitting this route.
pub(crate) async fn authorize_profile_follow_up(
    transaction: &mut Transaction<'_, Postgres>,
    inference_id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
    encryption: Option<&Encryption>,
) -> Result<CallScope, InferenceError> {
    if !matches!(request.origin, InferenceOrigin::Conversation { .. })
        || !authority.has_conversation_inputs()
        || authority.profile_fallback.is_none()
    {
        return Err(InferenceError::Forbidden);
    }
    authorize_bound_call(
        transaction,
        inference_id,
        request,
        authority,
        encryption,
        false,
    )
    .await
}

pub(crate) async fn authorize_bound_call(
    transaction: &mut Transaction<'_, Postgres>,
    inference_id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
    encryption: Option<&Encryption>,
    new_request: bool,
) -> Result<CallScope, InferenceError> {
    let claim = decode_claim(inference_id, request, authority)?;
    if authority.manual_driver {
        return Err(InferenceError::Forbidden);
    }
    if authority.conversation_image.is_some() && !claim.lock_room(transaction).await? {
        return Err(InferenceError::Forbidden);
    }
    let directory_candidate = authority.conversation_image.is_none()
        && matches!(request.output, Output::Text)
        && match &claim {
            OriginClaim::Round(round) => {
                authority.has_conversation_inputs() && round.request_limit.is_some_and(|n| n > 1)
            }
            OriginClaim::Deep(deep) => {
                deep.driver == DeepDriver::Internal && deep.request_limit.is_some_and(|n| n > 1)
            }
        };
    // Transcribed audio and typed messages share this native round. Private
    // context also applies when the model cannot make a follow-up tool call.
    let memory_candidate = matches!(claim, OriginClaim::Round(_))
        && authority.has_conversation_inputs()
        && !external_text::bound(authority)
        && request.purpose == "conversation.text";
    if (directory_candidate || memory_candidate) && matches!(claim, OriginClaim::Deep(_)) {
        super::inference::lock_directory_room(transaction, request.origin).await?;
    }
    let mut current = if external_text::bound(authority) {
        external_text::authorize(transaction, encryption, &claim, authority, request, None).await?
    } else {
        check_bound_authority(transaction, &claim, authority, encryption, None).await?
    };
    if let Some(image) = &authority.conversation_image
        && !image_input::can_read(transaction, &current, claim.agent_id(), image).await?
    {
        return Err(InferenceError::Forbidden);
    }
    claim.require_fresh_text(transaction).await?;
    if new_request {
        embedded_limit::enforce(
            transaction,
            request.run_id,
            claim.agent_id(),
            request.origin,
            &request.purpose,
            current.request_limit,
        )
        .await
        .map_err(|error| match error {
            LimitError::InvalidClaim => InferenceError::Forbidden,
            LimitError::Exhausted => InferenceError::BudgetExhausted,
            LimitError::Storage => InferenceError::Storage,
        })?;
    }
    // Chat admissions bind the participant decision to this exact attempt.
    // Deep retains its own live directory check.
    let owner = if (directory_candidate || memory_candidate) && !current.has_checkout()
        && let Some(requester) = current.requester_user_id
        && match &claim {
            OriginClaim::Round(round) => match authority.conversation_direct_pair {
                Some(allowed) => allowed && crate::app::agent::lock_active_manager(
                    transaction, round.agent_id,
                ).await.map_err(|_| InferenceError::Storage)? == Some(requester),
                None => super::inference::direct_room_members(
                    transaction, current.room_id, round.agent_id, requester,
                ).await?,
            },
            OriginClaim::Deep(deep) => super::inference::owns_directory_room(
                transaction, current.room_id, deep.agent_id, requester,
            ).await?,
        }
    {
        // Tool execution and receipt verification run in separate transactions
        // without a provider stream. Renew between them before re-reading tools.
        if let OriginClaim::Round(round) = &claim {
            current.lease_until = renew_round(transaction, round).await?;
        } else {
            super::inference::check_lease(transaction, current.lease_until, None).await?;
        }
        Some(requester)
    } else {
        None
    };
    Ok(match claim {
        OriginClaim::Round(claim) => CallScope {
            memory_requester: owner.filter(|_| memory_candidate),
            directory: owner.filter(|_| directory_candidate).map(|requester| crate::app::mcp::native::Context::Conversation {
                terminal_at: None,
                claim: claim.clone(),
                requester,
            }),
            agent_id: claim.agent_id,
            conversation_round_id: Some(claim.round_id),
            deep_session_id: None,
            deep_submission_id: None,
            lease_until: current.lease_until,
        },
        OriginClaim::Deep(claim) => CallScope {
            memory_requester: None,
            directory: owner.map(|requester| crate::app::mcp::native::Context::Deep {
                terminal_at: None,
                key: None,
                claim: claim.clone(),
                requester,
            }),
            agent_id: claim.agent_id,
            conversation_round_id: None,
            deep_session_id: Some(claim.session_id),
            deep_submission_id: Some(claim.submission_id),
            lease_until: current.lease_until,
        },
    })
}

/// The caller checks this beside the inference heartbeat. A lost or controlled
/// origin stops the provider stream without affecting its billable journal.
pub(crate) async fn renew_call(
    pool: &PgPool,
    inference_id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
    encryption: Option<&Encryption>,
) -> Result<(), InferenceError> {
    renew_origin(pool, inference_id, request, authority, encryption, false).await.map(|_| ())
}

/// The caller holds the room lock. Never revive an expired or controlled round.
async fn renew_round(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &RoundClaim,
) -> Result<DateTime<Utc>, InferenceError> {
    sqlx::query_scalar(
        "WITH held AS MATERIALIZED (
           SELECT id,lease_expires_at FROM public.conversation_rounds
           WHERE id=$1 AND lease_token=$2 AND status IN ('CLAIMED','RUNNING')
             AND control_action IS NULL FOR NO KEY UPDATE
         ), valid AS MATERIALIZED (
           SELECT * FROM held WHERE lease_expires_at>clock_timestamp()
         ), renewed AS (
           UPDATE public.conversation_rounds r
           SET lease_expires_at=clock_timestamp()+make_interval(secs=>$3::integer)
           FROM valid v WHERE r.id=v.id AND v.lease_expires_at<=clock_timestamp()+interval '30 seconds'
           RETURNING r.lease_expires_at
         ) SELECT coalesce((SELECT lease_expires_at FROM renewed),lease_expires_at) FROM valid",
    )
    .bind(claim.round_id)
    .bind(claim.lease_token)
    .bind(LEASE_SECONDS)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)
}

/// Pin the exact source before checking its lease clock. Keep at least the
/// stream writer's 25-second window without rewriting a fresh lease. The
/// return value only signals a possible redirect, never permission to apply it.
async fn renew_origin(
    pool: &PgPool,
    inference_id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
    encryption: Option<&Encryption>,
    allow_running_checkpoint: bool,
) -> Result<bool, InferenceError> {
    let claim = decode_claim(inference_id, request, authority)?;
    let mut transaction = pool.begin().await.map_err(|_| InferenceError::Storage)?;
    // Match the room-before-origin order of terminal projection.
    let external_text = external_text::bound(authority);
    if external_text {
        external_text::authorize(&mut transaction, encryption, &claim, authority, request, None).await?;
    } else if !claim.lock_room(&mut transaction).await? {
        return Err(InferenceError::Forbidden);
    }
    let redirect = match &claim {
        OriginClaim::Round(claim) => {
            renew_round(&mut transaction, claim).await?;
            false
        }
        OriginClaim::Deep(claim) => {
            sqlx::query_scalar::<_, bool>(
                "WITH held AS MATERIALIZED (
                   SELECT id,lease_until FROM public.deep_submissions
                   WHERE id=$1 AND lease_token=$2 AND state='running' AND NOT stop_requested
                   FOR NO KEY UPDATE
                 ), valid AS MATERIALIZED (
                   SELECT * FROM held WHERE lease_until>clock_timestamp()
                 ), renewed AS (
                   UPDATE public.deep_submissions d
                   SET lease_until=clock_timestamp()+make_interval(secs=>$3::integer)
                   FROM valid v WHERE d.id=v.id AND v.lease_until<=clock_timestamp()+interval '30 seconds'
                 )
                 SELECT EXISTS(SELECT FROM public.deep_submissions queued
                   WHERE queued.redirects_submission_id=v.id AND queued.state='queued' AND NOT queued.stop_requested)
                 FROM valid v",
            )
            .bind(claim.submission_id)
            .bind(claim.lease_token)
            .bind(LEASE_SECONDS)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|_| InferenceError::Storage)?
            .ok_or(InferenceError::Forbidden)?
        }
    };
    if external_text {
        transaction.commit().await.map_err(|_| InferenceError::Storage)?;
        return Ok(false);
    }
    let current =
        check_bound_authority(&mut transaction, &claim, authority, encryption, None).await?;
    if let Some(image) = &authority.conversation_image
        && !image_input::can_read(&mut transaction, &current, claim.agent_id(), image).await?
    {
        return Err(InferenceError::Forbidden);
    }
    claim
        .require_text(&mut transaction, allow_running_checkpoint)
        .await?;
    transaction
        .commit()
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(redirect)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Projection {
    NoLongerOwned,
    AwaitingTerminal,
    Superseded,
    Recorded,
    Delivered(Uuid),
}

/// Read committed terminal evidence from the LLM owner and materialize it in
/// native Chat. The same operation may be projected again after a crash.
pub(crate) async fn project_terminal(
    pool: &PgPool,
    store: &InferenceStore,
    inference_id: Uuid,
    encryption: Option<&Encryption>,
) -> Result<Projection, InferenceError> {
    let mut transaction = pool.begin().await.map_err(|_| InferenceError::Storage)?;
    let Some((request, authority, state, result)) = store
        .terminal_in(&mut transaction, inference_id)
        .await
        .map_err(store_error)?
    else {
        return Ok(Projection::AwaitingTerminal);
    };
    if request["purpose"]
        .as_str()
        .is_some_and(work_preparation::is_preparation_purpose)
    {
        work_preparation::project_terminal_in(
            &mut transaction,
            store,
            inference_id,
            &request,
            &authority,
            state == InferenceState::Completed && result.success,
            &result,
            encryption,
        )
        .await?;
        transaction
            .commit()
            .await
            .map_err(|_| InferenceError::Storage)?;
        return Ok(Projection::Recorded);
    }
    let request = serde_json::from_value(request).map_err(|_| InferenceError::Storage)?;
    let claim = decode_claim(inference_id, &request, &authority)?;
    let attempt_id: Uuid = serde_json::from_value(
        result
            .metadata
            .get("attempt_id")
            .cloned()
            .ok_or(InferenceError::Storage)?,
    )
    .map_err(|_| InferenceError::Storage)?;
    let (completed_at, digest): (DateTime<Utc>, Option<String>) = sqlx::query_as(
        "SELECT completed_at, result->>'run_file' FROM public.llm_inference_attempts
         WHERE id = $1 AND inference_id = $2",
    )
    .bind(attempt_id)
    .bind(inference_id)
    .fetch_one(&mut *transaction)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let outcome = match &claim {
        OriginClaim::Round(round) if external_text::bound(&authority) => {
            external_text::project(&mut transaction, encryption, round, &authority, &request,
                state, &result, completed_at, digest.as_deref()).await?
        }
        OriginClaim::Round(round) => {
            project_round(
                &mut transaction,
                store,
                round,
                &claim,
                &authority,
                state,
                &result,
                encryption,
                completed_at,
                digest.as_deref(),
            )
            .await?
        }
        OriginClaim::Deep(deep) => {
            project_deep(
                &mut transaction,
                deep,
                &claim,
                &authority,
                state,
                &result,
                encryption,
                attempt_id,
                completed_at,
            )
            .await?
        }
    };
    if let OriginClaim::Round(round) = &claim
        && !matches!(outcome, Projection::NoLongerOwned | Projection::AwaitingTerminal)
        && !matches!(state, InferenceState::Stopped | InferenceState::Paused)
        && crate::app::incident::reportable(&result.metadata)
        && (!result.success || external_text::bound(&authority))
    {
        let code = if result.success {
            "invalid_reply"
        } else {
            crate::app::incident::failure_code(&result.metadata)
        };
        capture_round_failure(&mut transaction, round, code).await;
    }
    transaction
        .commit()
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(outcome)
}

/// Recover a terminal result committed before the native business projection.
/// Leave old attempts under their original owner and never replay a provider call.
pub(crate) async fn recover_terminal(
    pool: &PgPool,
    store: &InferenceStore,
    encryption: Option<&Encryption>,
) -> Result<bool, InferenceError> {
    let ids = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM (
             SELECT i.id, r.lease_expires_at AS expires
             FROM public.llm_inferences i
             JOIN public.llm_inference_attempts t ON t.inference_id = i.id AND t.number = i.generation
             JOIN public.conversation_round_attempts a ON a.id = i.id AND a.status = 'CLAIMED'
             JOIN public.conversation_rounds r ON r.id = a.round_id AND r.lease_token = a.lease_token
             WHERE i.status IN ('completed','failed','interrupted','stopped')
               AND i.authority->>'source_kind' = 'conversation'
               AND r.status IN ('CLAIMED','RUNNING','PREPARING')
               AND NOT r.effect_started AND r.delivery_state = 'PENDING'
               AND (r.control_action IS NULL AND t.completed_at < r.lease_expires_at
                    OR r.control_action IN ('stop','pause','respond') AND a.worker_id = $1
                    OR a.worker_id = $2 AND i.request->>'purpose'='conversation.work_objective'
                    OR a.worker_id = ANY($3::text[]))
             UNION ALL
             SELECT i.id, d.lease_until AS expires
             FROM public.llm_inferences i
             JOIN public.llm_inference_attempts t ON t.inference_id = i.id AND t.number = i.generation
             JOIN public.deep_submissions d ON d.lease_token = i.id AND d.state = 'running'
             JOIN public.deep_sessions s ON s.id = d.session_id AND s.closed_at IS NULL
             WHERE i.status IN ('completed','failed','interrupted','stopped')
               AND i.authority->>'source_kind' = 'conversation'
               AND (t.completed_at < d.lease_until OR s.target#>'{metadata,rust_native_text}'='true'::jsonb)
         ) candidates ORDER BY expires, id",
    )
    .bind(NATIVE_TEXT_WORKER)
    .bind(work_preparation::WORKER)
    .bind(external_text::workers().as_slice())
    .fetch_all(pool)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let mut found = !ids.is_empty();
    let mut failure = None;
    for id in ids {
        match project_terminal(pool, store, id, encryption).await {
            Ok(_) | Err(InferenceError::Forbidden) => {}
            Err(error) => {
                failure.get_or_insert(error);
            }
        }
    }
    if let Err(error) = recovery::retry_native_rounds(pool, store).await {
        failure.get_or_insert(error);
    }
    match super::deep_text_admission::pending_text::promote_ready(pool, store, encryption).await {
        Ok(promoted) => found |= promoted,
        Err(error) => { failure.get_or_insert(error); }
    }
    failure.map_or(Ok(found), Err)
}

pub(super) fn decode_claim(
    id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
) -> Result<OriginClaim, InferenceError> {
    if !matches!(
        request.origin,
        InferenceOrigin::Conversation { .. } | InferenceOrigin::Deep { .. }
    ) || authority.source_kind.as_deref() != Some("conversation")
        || authority.messenger_origin
    {
        return Err(InferenceError::Forbidden);
    }
    let claim: OriginClaim = serde_json::from_value(
        authority
            .origin_claim
            .clone()
            .ok_or(InferenceError::Forbidden)?,
    )
    .map_err(|_| InferenceError::Forbidden)?;
    (claim.permits(id, request) && claim.manual_driver() == authority.manual_driver)
        .then_some(claim)
        .ok_or(InferenceError::Forbidden)
}

async fn check_bound_authority(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &OriginClaim,
    authority: &InferenceAuthority,
    encryption: Option<&Encryption>,
    terminal_at: Option<DateTime<Utc>>,
) -> Result<ConversationAuthority, InferenceError> {
    let current = claim
        .authorize(transaction, encryption, terminal_at)
        .await?;
    if current.requester_user_id != authority.requester_user_id
        || authority.source_id.as_deref() != Some(&current.correlation_ref)
    {
        return Err(InferenceError::Forbidden);
    }
    if let OriginClaim::Round(round) = claim {
        let inputs = native_input_ids(transaction, round).await?;
        if !authority.matches_conversation_inputs(&inputs)
            || authority.conversation_image.is_some()
                && image_input::bound_image(transaction, &inputs).await?
                    != authority.conversation_image
        {
            return Err(InferenceError::Forbidden);
        }
    }
    if let OriginClaim::Deep(deep) = claim
        && matches!(
            authority.scheduled_worker.as_deref(),
            Some(claude_queue::WORKER | claude_queue::RESUME_WORKER)
        )
        && !claude_queue::is_native_session(transaction, deep.session_id).await?
    {
        return Err(InferenceError::Forbidden);
    }
    if let OriginClaim::Deep(deep) = claim
        && authority.conversation_image.is_some()
        && image_input::deep_image(transaction, deep).await? != authority.conversation_image
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(current)
}

pub(super) async fn native_input_ids(
    transaction: &mut Transaction<'_, Postgres>,
    round: &RoundClaim,
) -> Result<Vec<Uuid>, InferenceError> {
    let ids = sqlx::query_scalar::<_, Uuid>(
        "SELECT l.message_id FROM public.conversation_round_messages l
         JOIN public.conversation_round_attempts a ON a.id = $2 AND a.round_id = l.round_id
         WHERE l.round_id = $1 AND l.role = 'input' AND l.consumed_at IS NULL AND a.worker_id = $3
         ORDER BY l.sequence,l.message_id FOR SHARE OF l",
    )
    .bind(round.round_id)
    .bind(round.attempt_id)
    .bind(NATIVE_TEXT_WORKER)
    .fetch_all(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if ids.len() > 1 {
        let valid: bool = sqlx::query_scalar(
            "SELECT count(*)=cardinality($2::uuid[]) FROM public.conversation_rounds r
             JOIN public.messenger_rooms room ON room.id=r.room_id
             JOIN public.connections c ON c.id=room.connection_id
             JOIN public.messenger_messages m ON m.id=ANY($2) AND m.messenger_room_id=room.id
                   AND m.room_id=room.external_id AND m.connection_id=c.id AND m.service_id=c.service_id
                   AND m.platform='internal' AND m.direction='inbound' AND m.status='admitted'
                   AND m.deleted_at IS NULL AND m.created_by=r.requester_user_id AND m.requester_user_id=r.requester_user_id
             JOIN public.messenger_users human ON human.id=m.sender_messenger_user_id AND human.id=m.messenger_user_id
                   AND human.galaris_user_id=r.requester_user_id AND human.deleted_at IS NULL AND NOT human.is_ai
             JOIN public.messenger_room_users member ON member.user_id=human.id AND member.room_id=room.id
             WHERE r.id=$1 AND room.kind='direct'",
        ).bind(round.round_id).bind(&ids).fetch_one(&mut **transaction).await
            .map_err(|_| InferenceError::Storage)?;
        if !valid {
            return Err(InferenceError::Forbidden);
        }
    }
    Ok(ids)
}

pub(super) fn store_error(error: StoreError) -> InferenceError {
    match error {
        StoreError::LostLease | StoreError::NotFound | StoreError::Conflict(_) => {
            InferenceError::Forbidden
        }
        _ => InferenceError::Storage,
    }
}

#[derive(sqlx::FromRow)]
struct RoundProjection {
    language: String,
    objective: Option<String>,
    directory: Option<Value>,
    committed_effect: bool,
    room_id: Uuid,
    delivery_state: String,
    effect_started: bool,
    anchor_id: Option<Uuid>,
    contact_id: Option<Uuid>,
    attempt_count: i32,
    execution_result: Option<Value>,
}

async fn project_round(
    transaction: &mut Transaction<'_, Postgres>,
    store: &InferenceStore,
    round: &RoundClaim,
    claim: &OriginClaim,
    authority: &InferenceAuthority,
    state: InferenceState,
    result: &AIResult,
    encryption: Option<&Encryption>,
    completed_at: DateTime<Utc>,
    digest: Option<&str>,
) -> Result<Projection, InferenceError> {
    let Some(room_id): Option<Uuid> =
        sqlx::query_scalar("SELECT room_id FROM public.conversation_rounds WHERE id = $1")
            .bind(round.round_id)
            .fetch_optional(&mut **transaction)
            .await
            .map_err(|_| InferenceError::Storage)?
    else {
        return Ok(Projection::NoLongerOwned);
    };
    let active_room_locked = lock_text_room(transaction, room_id).await?;
    if !active_room_locked
        && !super::round_control::lock_control_room(transaction, room_id, round.round_id).await?
    {
        return Ok(Projection::NoLongerOwned);
    }
    if super::round_control::finish_requested_control(
        transaction,
        store,
        room_id,
        round,
        authority,
        result,
    )
    .await?
    {
        return Ok(Projection::Recorded);
    }
    if !active_room_locked {
        return Ok(Projection::NoLongerOwned);
    }
    let Some(mut active) = sqlx::query_as::<_, RoundProjection>(
        "SELECT r.room_id, r.delivery_state, r.effect_started, r.contact_memory_item_id AS contact_id,
                r.language, (SELECT m.text FROM public.conversation_round_messages l JOIN public.messenger_messages m ON m.id=l.message_id
                    WHERE l.round_id=r.id AND l.role='input' ORDER BY l.sequence DESC LIMIT 1) AS objective,
                coalesce(a.inference_admission ? 'native_effect',false) AS committed_effect,
                r.attempt_count, r.execution_result, a.inference_admission->'native_directory' AS directory,
                (SELECT l.message_id FROM public.conversation_round_messages l
                 WHERE l.round_id = r.id AND l.role = 'input' ORDER BY l.sequence DESC LIMIT 1) AS anchor_id
         FROM public.conversation_rounds r
         JOIN public.conversation_round_attempts a ON a.round_id = r.id
         WHERE r.id = $1 AND r.lease_token = $2 AND r.lease_expires_at > $4
               AND r.status IN ('CLAIMED', 'RUNNING') AND r.control_action IS NULL
               AND a.id = $3 AND a.lease_token = r.lease_token AND a.status = 'CLAIMED'
         FOR NO KEY UPDATE OF r, a",
    ).bind(round.round_id).bind(round.lease_token).bind(round.attempt_id).bind(completed_at)
     .fetch_optional(&mut **transaction).await.map_err(|_| InferenceError::Storage)?
    else { return Ok(Projection::NoLongerOwned) };
    if active.effect_started || active.delivery_state != "PENDING" {
        return Ok(Projection::NoLongerOwned);
    }
    let current =
        check_bound_authority(transaction, claim, authority, None, Some(completed_at)).await?;
    claim.require_fresh_text(transaction).await?;
    let verified = if let Some(receipts) = &active.directory {
        match directory::verify(
            transaction,
            claim,
            current.requester_user_id,
            receipts,
            encryption,
            completed_at,
        )
        .await
        {
            Ok(reads) => Some(reads),
            Err(InferenceError::Storage) => return Err(InferenceError::Storage),
            Err(_) => None,
        }
    } else {
        Some(Vec::new())
    };
    let rejected = verified.is_none();
    let image_denied = if let Some(image) = &authority.conversation_image {
        !image_input::can_read(transaction, &current, round.agent_id, image).await?
    } else {
        false
    };
    if rejected
        || image_denied
        || (active.committed_effect && (state != InferenceState::Completed || !result.success))
    {
        let mut denied = result.clone();
        if rejected || image_denied {
            denied.fail(InferenceError::Forbidden);
        }
        denied.messages.clear();
        if active.committed_effect {
            sqlx::query(
                "UPDATE public.conversation_round_messages SET consumed_at=clock_timestamp()
                         WHERE round_id=$1 AND role='input' AND consumed_at IS NULL",
            )
            .bind(round.round_id)
            .execute(&mut **transaction)
            .await
            .map_err(|_| InferenceError::Storage)?;
        }
        let reason = incident::failure_reason(&active.language, &denied.metadata);
        let mut execution = serde_json::to_value(denied).map_err(|_| InferenceError::Storage)?;
        execution["schema_version"] = json!("galaris.execution-result/v1");
        if active.attempt_count > 1 {
            account_retry(
                transaction,
                round.round_id,
                round.attempt_id,
                &mut execution,
            )
            .await?;
        }
        let execution = projection::compact(round, result, digest, execution).await?;
        finish_round(
            transaction,
            round,
            "ERROR_RESOLVED",
            "ERROR",
            "SKIPPED",
            &execution,
            Some(reason.as_deref().unwrap_or(CANNOT_COMPLETE)),
            true,
        )
        .await?;
        return Ok(Projection::Recorded);
    }
    let mut execution = serde_json::to_value(result).map_err(|_| InferenceError::Storage)?;
    let memory = projection::memory_operations(verified.as_deref().unwrap_or_default());
    if !memory.is_empty() {
        execution["metadata"]["memory_operations"] = Value::Object(memory);
    }
    if current.requester_user_id.is_some() {
        execution["metadata"]["dispatch_result"] = super::routing::human_trace(
            active.objective.as_deref().unwrap_or_default(),
            &active.language,
        )?;
    }
    execution["schema_version"] = json!("galaris.execution-result/v1");
    let failed =
        state == InferenceState::Failed || (state == InferenceState::Completed && !result.success);
    if failed {
        if let Some(previous) = active.execution_result.as_mut() {
            projection::hydrate(transaction, round.round_id, previous)
                .await
                .map_err(|_| InferenceError::Storage)?;
        }
        merge_failure(
            active.execution_result.as_ref(),
            &mut execution,
            active.attempt_count,
        );
    }
    if active.attempt_count > 1 {
        account_retry(
            transaction,
            round.round_id,
            round.attempt_id,
            &mut execution,
        )
        .await?;
    }
    if authority.conversation_image.is_some()
        && (state != InferenceState::Completed || !result.success)
    {
        execution["messages"] = json!([]);
        execution["result"] = json!("");
        execution["structured_output"] = Value::Null;
    }
    let reason = failed.then(|| incident::failure_reason(&active.language, &result.metadata)).flatten();
    let mut execution = projection::compact(round, result, digest, execution).await?;
    if digest.is_some() && !failed && state == InferenceState::Completed {
        projection::index_documents(&mut execution, result, verified.as_deref().unwrap_or_default());
    }
    let successor: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM public.conversation_rounds WHERE room_id = $1 AND id <> $2
         AND voice_session_id IS NULL AND status = 'FROZEN'
         ORDER BY created_at, id LIMIT 1 FOR NO KEY UPDATE",
    )
    .bind(active.room_id)
    .bind(round.round_id)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if let Some(successor) = successor.filter(|_| !active.committed_effect) {
        merge_inputs(transaction, round.round_id, successor).await?;
        finish_round(
            transaction,
            round,
            "SUPERSEDED",
            if failed { "ERROR" } else { "SUPERSEDED" },
            "PENDING",
            &execution,
            failed.then_some(reason.as_deref().unwrap_or(CANNOT_COMPLETE)),
            true,
        )
        .await?;
        return Ok(Projection::Superseded);
    }
    let outcome = match state {
        InferenceState::Completed if result.success => {
            let reply = if result.result.trim().is_empty() {
                None
            } else {
                let anchor_id = active.anchor_id.ok_or(InferenceError::Forbidden)?;
                Some(
                    publish_round_reply(
                        transaction,
                        round.round_id,
                        round.agent_id,
                        current.room_id,
                        anchor_id,
                        active.contact_id,
                        &result.result,
                    )
                    .await?,
                )
            };
            finish_round(
                transaction,
                round,
                "SUCCEEDED",
                "SUCCESS",
                if reply.is_some() {
                    "DELIVERED"
                } else {
                    "SKIPPED"
                },
                &execution,
                None,
                true,
            )
            .await?;
            sqlx::query(
                "UPDATE public.conversation_round_messages SET consumed_at = clock_timestamp()
                 WHERE round_id = $1 AND role = 'input' AND consumed_at IS NULL",
            )
            .bind(round.round_id)
            .execute(&mut **transaction)
            .await
            .map_err(|_| InferenceError::Storage)?;
            mark_conversation_recovered(
                transaction,
                ConversationRecovery::Round(round.round_id),
                round.agent_id,
                completed_at,
            )
            .await;
            reply.map_or(Projection::Recorded, Projection::Delivered)
        }
        InferenceState::Stopped | InferenceState::Interrupted => {
            finish_round(
                transaction,
                round,
                "FROZEN",
                "INTERRUPTED",
                "PENDING",
                &execution,
                None,
                false,
            )
            .await?;
            Projection::Recorded
        }
        _ => {
            let failed: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM public.conversation_round_attempts WHERE round_id = $1 AND status = 'ERROR'",
            ).bind(round.round_id).fetch_one(&mut **transaction)
             .await.map_err(|_| InferenceError::Storage)?;
            let exhausted = failed + 1 >= MAX_ROUND_FAILURES;
            let provider_notice = result.metadata.get("error_code")
                .filter(|code| *code == "provider")
                .and_then(|_| incident::provider_notice(&active.language, &result.metadata));
            let notice = if exhausted {
                recovery::failure_notice(
                    transaction,
                    round.round_id,
                    round.agent_id,
                    authority.requester_user_id,
                    result.metadata.get("error_code").is_some_and(|code| code == "deadline"),
                    provider_notice.as_deref(),
                )
                .await?
            } else {
                None
            };
            finish_round(
                transaction,
                round,
                if exhausted {
                    "ERROR_RESOLVED"
                } else {
                    "FROZEN"
                },
                "ERROR",
                match (exhausted, notice) {
                    (false, _) => "PENDING",
                    (true, Some(_)) => "DELIVERED",
                    (true, None) => "SKIPPED",
                },
                &execution,
                Some(reason.as_deref().unwrap_or(CANNOT_COMPLETE)),
                exhausted,
            )
            .await?;
            if exhausted {
                sqlx::query(
                    "UPDATE public.conversation_round_messages SET consumed_at = clock_timestamp()
                     WHERE round_id = $1 AND role = 'input' AND consumed_at IS NULL",
                )
                .bind(round.round_id)
                .execute(&mut **transaction)
                .await
                .map_err(|_| InferenceError::Storage)?;
            }
            notice.map_or(Projection::Recorded, Projection::Delivered)
        }
    };
    Ok(outcome)
}

async fn publish_round_reply(
    transaction: &mut Transaction<'_, Postgres>,
    round_id: Uuid,
    agent_id: i32,
    room_id: Uuid,
    anchor_id: Uuid,
    contact_id: Option<Uuid>,
    text: &str,
) -> Result<Uuid, InferenceError> {
    let message = publish_reply(
        transaction,
        Reply {
            room_id,
            agent_id,
            anchor_id,
            text,
            source: ReplySource::Round { id: round_id, contact_id },
        },
    )
    .await?;
    sqlx::query(
        "INSERT INTO public.conversation_round_messages
         (round_id, message_id, role, response_sequence, sequence)
         SELECT $1, $2, 'output', 1, coalesce(max(sequence), 0) + 1
         FROM public.conversation_round_messages WHERE round_id = $1 AND role = 'output'
         ON CONFLICT (round_id, message_id) DO NOTHING",
    )
    .bind(round_id)
    .bind(message)
    .execute(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?;
    Ok(message)
}

/// Rebuild the totals from this round's physical calls. The preceding
/// projection may already include multiple attempts or a profile fallback.
/// Never add a stored subtotal to the same calls on replay.
pub(super) async fn account_retry(
    tx: &mut Transaction<'_, Postgres>,
    round: Uuid,
    attempt: Uuid,
    outcome: &mut Value,
) -> Result<(), InferenceError> {
    let row = sqlx::query_as::<_, (i32, Option<Value>, Vec<Uuid>)>(
        "SELECT a.attempt_number, a.inference_admission->'tool_calls_used',
                ARRAY(SELECT c.id FROM public.llm_calls c
                      JOIN public.llm_inference_attempts ia ON ia.id=c.inference_attempt_id
                      JOIN public.conversation_round_attempts p ON p.id=ia.inference_id
                      WHERE c.conversation_round_id=$1 AND c.agent_run_id=$1
                        AND c.purpose='conversation.text' AND c.work_id IS NULL
                        AND p.round_id=a.round_id AND p.worker_id=a.worker_id
                        AND p.attempt_number<=a.attempt_number
                      ORDER BY c.started_at,c.id)
         FROM public.conversation_round_attempts a
         WHERE a.round_id=$1 AND a.id=$2 AND a.worker_id=$3 AND a.attempt_number>1",
    )
    .bind(round)
    .bind(attempt)
    .bind(NATIVE_TEXT_WORKER)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let Some((number, operations, ids)) = row else {
        return Ok(());
    };
    if let Some(count) = operations.as_ref().and_then(Value::as_u64) {
        outcome["usage"]["tool_calls"] = json!(count);
    }
    crate::app::llm::store::account_run_calls(tx, &ids, outcome)
        .await
        .map_err(store_error)?;
    outcome["metadata"]["conversation_attempt_count"] = json!(number);
    Ok(())
}

fn merge_failure(previous: Option<&Value>, current: &mut Value, attempt_count: i32) {
    if let Some(previous) = previous {
        let messages: Vec<_> = [previous, &*current]
            .into_iter()
            .filter_map(|value| value["messages"].as_array())
            .flatten()
            .cloned()
            .collect();
        let mut tools = Vec::new();
        for name in [previous, &*current]
            .into_iter()
            .filter_map(|value| value["tools_used"].as_array())
            .flatten()
        {
            if !tools.contains(name) {
                tools.push(name.clone());
            }
        }
        let mut metadata = previous["metadata"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        if let Some(latest) = current["metadata"].as_object() {
            metadata.extend(latest.clone());
        }
        current["messages"] = json!(messages);
        current["tools_used"] = json!(tools);
        current["metadata"] = json!(metadata);
        for field in ["execution_time", "cost"] {
            current[field] = json!(
                previous[field].as_f64().unwrap_or(0.0) + current[field].as_f64().unwrap_or(0.0)
            );
        }
    }
    current["metadata"]["conversation_attempt_count"] = json!(attempt_count);
    current["success"] = json!(false);
}

pub(super) async fn merge_inputs(
    transaction: &mut Transaction<'_, Postgres>,
    round: Uuid,
    successor: Uuid,
) -> Result<(), InferenceError> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT m.id FROM public.messenger_messages m
         WHERE EXISTS (SELECT 1 FROM public.conversation_round_messages l
                       WHERE l.message_id = m.id AND l.round_id IN ($1, $2)
                         AND l.role = 'input' AND l.consumed_at IS NULL)
         ORDER BY m.journal_position",
    )
    .bind(round)
    .bind(successor)
    .fetch_all(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?;
    sqlx::query(
        "DELETE FROM public.conversation_round_messages WHERE round_id = $1 AND role = 'input'",
    )
    .bind(successor)
    .execute(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?;
    sqlx::query(
        "INSERT INTO public.conversation_round_messages (round_id, message_id, role, sequence)
         SELECT $1, message, 'input', position::int FROM unnest($2::uuid[]) WITH ORDINALITY AS input(message, position)",
    ).bind(successor).bind(ids).execute(&mut **transaction)
     .await.map_err(|_| InferenceError::Storage)?;
    sqlx::query(
        "UPDATE public.conversation_rounds target
         SET source_round_id = coalesce(target.source_round_id, source.id),
             contact_memory_item_id = coalesce(target.contact_memory_item_id, source.contact_memory_item_id),
             requester_user_id = CASE WHEN target.requester_user_id = source.requester_user_id THEN target.requester_user_id END
         FROM public.conversation_rounds source WHERE target.id = $1 AND source.id = $2",
    ).bind(successor).bind(round).execute(&mut **transaction)
     .await.map_err(|_| InferenceError::Storage)?;
    sqlx::query("UPDATE public.conversation_rounds SET resolved_by_round_id = $2 WHERE id = $1")
        .bind(round)
        .bind(successor)
        .execute(&mut **transaction)
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(())
}

async fn finish_round(
    transaction: &mut Transaction<'_, Postgres>,
    round: &RoundClaim,
    status: &str,
    attempt_status: &str,
    delivery: &str,
    outcome: &Value,
    error: Option<&str>,
    finished: bool,
) -> Result<(), InferenceError> {
    let updated = sqlx::query_scalar::<_, Uuid>(
        "UPDATE public.conversation_rounds SET status = $3, delivery_state = $4, execution_result = $5,
             last_error = $6, finished_at = CASE WHEN $7 THEN clock_timestamp() END,
             effect_started = effect_started OR $4 = 'DELIVERED',
             effect_started_at = CASE WHEN $4 = 'DELIVERED' THEN coalesce(effect_started_at, clock_timestamp())
                                      ELSE effect_started_at END,
             lease_token = NULL, lease_owner = NULL, lease_expires_at = NULL
         WHERE id = $1 AND lease_token = $2 RETURNING room_id",
    ).bind(round.round_id).bind(round.lease_token).bind(status).bind(delivery).bind(outcome).bind(error)
     .bind(finished).fetch_optional(&mut **transaction).await.map_err(|_| InferenceError::Storage)?;
    let Some(room) = updated else {
        return Err(InferenceError::Forbidden);
    };
    let updated = sqlx::query(
        "UPDATE public.conversation_round_attempts SET status = $3, error = $4, finished_at = clock_timestamp()
         WHERE id = $1 AND lease_token = $2 AND status = 'CLAIMED'",
    ).bind(round.attempt_id).bind(round.lease_token).bind(attempt_status).bind(error)
     .execute(&mut **transaction).await.map_err(|_| InferenceError::Storage)?;
    if updated.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    if status == "SUCCEEDED" && finished {
        crate::core::websocket::notify(transaction, "topic.wake", None, Value::Null)
            .await.map_err(|_| InferenceError::Storage)?;
    }
    super::activity::notify(transaction, room, round.round_id)
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(())
}

async fn project_deep(
    transaction: &mut Transaction<'_, Postgres>,
    deep: &DeepClaim,
    claim: &OriginClaim,
    authority: &InferenceAuthority,
    state: InferenceState,
    result: &AIResult,
    encryption: Option<&Encryption>,
    attempt_id: Uuid,
    completed_at: DateTime<Utc>,
) -> Result<Projection, InferenceError> {
    let Some(room_id): Option<Uuid> = sqlx::query_scalar(
        "SELECT room_id FROM public.deep_sessions WHERE id = $1 AND closed_at IS NULL",
    )
    .bind(deep.session_id)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?
    else {
        return Ok(Projection::NoLongerOwned);
    };
    if !lock_text_room(transaction, room_id).await? {
        return Ok(Projection::NoLongerOwned);
    }
    let resumed = authority.scheduled_worker.as_deref() == Some(claude_queue::RESUME_WORKER);
    let resumable = if resumed && state == InferenceState::Completed && result.success {
        match super::approval_wait::lock_resume_owner(transaction, deep).await {
            Ok(()) => true,
            Err(InferenceError::Forbidden) => false,
            Err(error) => return Err(error),
        }
    } else {
        true
    };
    let active: Option<(Uuid, bool, bool, bool, Option<Value>)> = sqlx::query_as(
        "SELECT d.message_id, d.stop_requested, coalesce(d.lease_until > $4,false),
                coalesce(s.target#>'{metadata,rust_native_text}'='true'::jsonb,false),
                d.inference_admission->'native_directory'
         FROM public.deep_submissions d
         JOIN public.deep_sessions s ON s.id = d.session_id AND s.closed_at IS NULL
         WHERE d.id = $1 AND s.id = $2 AND d.lease_token = $3
           AND (d.lease_until > $4 OR s.target#>'{metadata,rust_native_text}'='true'::jsonb)
           AND d.state = 'running' FOR NO KEY UPDATE OF d, s",
    )
    .bind(deep.submission_id)
    .bind(deep.session_id)
    .bind(deep.lease_token)
    .bind(completed_at)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let Some((anchor_id, stopped, completed_within_lease, native_text, directory)) = active else {
        return Ok(Projection::NoLongerOwned);
    };
    if native_text
        && !stopped
        && completed_within_lease
        && state == InferenceState::Interrupted
        && !result.success
        && let Some(target) = result
            .metadata
            .get(super::deep_text_admission::pending_text::REDIRECT_RESULT_FIELD)
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
    {
        super::deep_text_admission::pending_text::acknowledge_redirect(
            transaction,
            deep,
            target,
            completed_at,
        )
        .await?;
    }
    let mut current = if stopped
        || !completed_within_lease
        || !resumable
        || matches!(state, InferenceState::Stopped | InferenceState::Interrupted)
    {
        None
    } else {
        let check = check_bound_authority(
            transaction,
            claim,
            authority,
            encryption,
            Some(completed_at),
        )
        .await;
        match check {
            Ok(current) => Some(current),
            Err(InferenceError::Forbidden) if native_text => None,
            Err(error) => return Err(error),
        }
    };
    if let Some(scope) = &current
        && state == InferenceState::Completed
        && result.success
    {
        let verified_read = if let Some(proof) = &directory {
            directory::verify(
                transaction,
                claim,
                scope.requester_user_id,
                proof,
                encryption,
                completed_at,
            )
            .await
            .map(|_| false)
        } else if resumed {
            match encryption {
                Some(encryption) => {
                    async {
                        claim.require_text(transaction, true).await?;
                        super::approval_wait::verify_terminal_resume(
                            transaction,
                            encryption,
                            deep,
                            scope.room_id,
                            scope.requester_user_id,
                            result,
                        )
                        .await
                    }
                    .await
                }
                None => Err(InferenceError::Forbidden),
            }
        } else if native_text && let Some(encryption) = encryption {
            super::deep_tools::validate_terminal_checkpoint(transaction, encryption, deep, &result)
                .await
        } else {
            Ok(false)
        };
        match verified_read {
            Ok(true) => {}
            Ok(false) => claim.require_fresh_text(transaction).await?,
            Err(InferenceError::Forbidden) if native_text => current = None,
            Err(error) => return Err(error),
        }
    }
    if let (Some(scope), Some(image)) = (&current, &authority.conversation_image)
        && !image_input::can_read(transaction, scope, deep.agent_id, image).await?
    {
        current = None;
    }
    let continuity = if native_text && deep.driver == DeepDriver::ClaudeEmbedded {
        encryption.map(|encryption| {
            (
                encryption,
                current
                    .as_ref()
                    .and_then(|current| current.requester_user_id),
            )
        })
    } else {
        None
    };
    let staged = if state == InferenceState::Completed
        && result.success
        && let Some((encryption, Some(requester_id))) = continuity
    {
        claude_history::pending(transaction, deep, encryption, requester_id).await?
    } else {
        None
    };
    let mut reply = None;
    let outcome = if let Some(current) = current {
        if state == InferenceState::Completed && result.success {
            if !result.result.trim().is_empty() {
                reply = Some(
                    publish_reply(
                        transaction,
                        Reply {
                            room_id: current.room_id,
                            agent_id: deep.agent_id,
                            anchor_id,
                            text: &result.result,
                            source: ReplySource::Deep {
                                session_id: deep.session_id,
                                submission_id: deep.submission_id,
                            },
                        },
                    )
                    .await?,
                );
                deep_stream::record_text_fallback(transaction, deep.submission_id, deep.lease_token, &result.result)
                    .await?;
            }
            "completed"
        } else {
            deep_event(
                transaction,
                deep.submission_id,
                "failure",
                incident::deep_failure(&result.metadata),
            )
            .await?;
            "failed"
        }
    } else {
        "interrupted"
    };
    let updated = sqlx::query(
        "UPDATE public.deep_submissions SET state = $3, response_message_id = $4, lease_until = NULL, lease_token = NULL
         WHERE id = $1 AND lease_token = $2 AND state = 'running'",
    ).bind(deep.submission_id).bind(deep.lease_token).bind(outcome).bind(reply)
     .execute(&mut **transaction).await.map_err(|_| InferenceError::Storage)?;
    if updated.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    crate::core::websocket::notify(transaction, "conversation.wake", None, Value::Null)
        .await.map_err(|_| InferenceError::Storage)?;
    if let Some((encryption, _)) = continuity {
        claude_history::finish(
            transaction,
            deep,
            encryption,
            staged,
            outcome == "completed",
        )
        .await?;
    }
    if outcome == "completed" {
        mark_conversation_recovered(
            transaction,
            ConversationRecovery::Deep(deep.submission_id),
            deep.agent_id,
            completed_at,
        )
        .await;
    } else if outcome == "failed" {
        incident::capture_deep_failure(transaction, deep, result, attempt_id, completed_at).await;
    }
    Ok(reply.map_or(Projection::Recorded, Projection::Delivered))
}

pub(super) async fn deep_event(
    transaction: &mut Transaction<'_, Postgres>,
    submission: Uuid,
    kind: &str,
    payload: Value,
) -> Result<(), InferenceError> {
    deep_events(transaction, submission, kind, payload, 1).await
}

/// A batch stores its last public sequence. Reading from the middle of
/// that batch must still return every later delta in its original order.
async fn deep_events(
    transaction: &mut Transaction<'_, Postgres>,
    submission: Uuid,
    kind: &str,
    payload: Value,
    count: i32,
) -> Result<(), InferenceError> {
    if (kind != "text" || payload.get("preview_stream").is_some())
        && !deep_stream::seal(transaction, submission).await?
    {
        // A missing preview leaves its end unknown. Do not invent a
        // position or prevent the owner from recording a terminal failure.
        return if kind == "failure" {
            Ok(())
        } else {
            Err(InferenceError::Storage)
        };
    }
    sqlx::query(
        "WITH sequence AS (UPDATE public.deep_submissions SET last_sequence = last_sequence + $4
                           WHERE id = $1 RETURNING id, last_sequence)
         INSERT INTO public.deep_events (id, submission_id, sequence, kind, payload)
         SELECT gen_random_uuid(), id, last_sequence, $2, $3 FROM sequence",
    )
    .bind(submission)
    .bind(kind)
    .bind(payload)
    .bind(count)
    .execute(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?;
    Ok(())
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::run_deep_fixture;
