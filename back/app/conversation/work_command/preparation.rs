//! Consume the durable structured preparation of one direct text Work.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        agent::dialogue::lock_human_dialogue_for_role,
        conversation::inference::RoundClaim,
        dispatch::Effort,
        harness::{
            contracts::{InferenceError, InferenceOrigin, InferenceRequest, Output},
            inference::InferenceFacade,
        },
        llm::store::{AttemptSnapshot, InferenceAuthority, InferenceState, InferenceStore},
        messenger::native_input::{self, Target},
    },
    core::authorize,
};

type Tx<'a> = Transaction<'a, Postgres>;

pub(super) const PREPARATION_WORKER: &str = "rust-native-chat-work-objective";
pub(super) const PURPOSE: &str = "conversation.work_objective";
pub(super) const OUTPUT_RETRIES: u32 = 2;

/// A producer must freeze this exact proof in the inference's private authority
/// before any provider call. The round attempt ID is the logical inference ID.
/// The round and attempt use PREPARATION_WORKER, and the attempt's admission
/// records the selected model, effective effort and request limit. No HTTP body
/// or model output can supply the proof, input identity, or selected role.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WorkObjectiveSeal {
    pub(super) kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) topic_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) contact: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) external_target: Option<crate::app::harnesses::external::Target>,
    pub(super) round: RoundClaim,
    pub(super) input_id: Uuid,
    pub(super) source_digest: String,
    pub(super) role_id: Option<i32>,
    // Automatic dispatch seals a null effort. A missing field is invalid.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub(super) effort: Option<Effort>,
    pub(super) reasoning_effort_override: Option<String>,
}

pub(super) struct Prepared {
    pub(super) external_target: Option<crate::app::harnesses::external::Target>,
    pub(super) round_id: Uuid,
    pub(super) attempt_id: Uuid,
    pub(super) lease_token: Uuid,
    pub(super) completed_at: DateTime<Utc>,
    pub(super) input_id: Uuid,
    pub(super) role_id: Option<i32>,
    pub(super) language: String,
    pub(super) source_text: String,
    pub(super) objective_hint: String,
    pub(super) label: String,
    pub(super) objective: String,
    pub(super) cost: f64,
    pub(super) effort: Option<Effort>,
    pub(super) reasoning_effort_override: Option<String>,
    pub(super) action_key: String,
    /// The caller must additionally match the committed link and native Work
    /// marker in this transaction before acknowledging a replay.
    pub(super) already_settled: bool,
}

#[derive(Clone, Copy)]
pub(super) struct SourceScope {
    pub(super) room_id: Uuid,
    pub(super) agent_id: i32,
    pub(super) requester: i32,
    pub(super) topic_id: Option<Uuid>,
}

pub(super) struct AcceptedAnchor {
    pub(super) input_id: Uuid,
    pub(super) action_key: String,
}

impl From<&Target> for SourceScope {
    fn from(target: &Target) -> Self {
        Self {
            room_id: target.room_id,
            agent_id: target.agent_id,
            requester: target.requester,
            topic_id: target.topic_id,
        }
    }
}

#[derive(Deserialize)]
// Only text is consumable here. Extra suggestions (including write_targets)
// never enter the Work's authority or the tool arguments.
struct Generated {
    #[serde(default)]
    label: String,
    objective: String,
}

#[derive(FromRow)]
pub(super) struct Source {
    source_text: String,
    language: String,
    admission: Value,
    reasoning_effort_override: Option<String>,
    work_requested: bool,
    already_settled: bool,
    pub(super) lease_until: Option<DateTime<Utc>>,
}

#[derive(FromRow)]
struct Receipt {
    id: Uuid,
    status: String,
    llm_id: i32,
    fallback_profile_id: Option<i32>,
    fallback_from_llm_id: Option<i32>,
    finish_reason: Option<String>,
    output_retry_of: Option<String>,
    codex_retry_of: Option<String>,
    profile_fallback_from_call: Option<String>,
}

struct AcceptedReceipt {
    seal: WorkObjectiveSeal,
    authority: InferenceAuthority,
    completed_at: DateTime<Utc>,
    cost: f64,
    output: Value,
}

pub(super) fn output_schema() -> Value {
    json!({
        "type":"object",
        "required":["objective"],
        "properties":{
            "label":{"type":"string"},
            "objective":{"type":"string","minLength":1},
            "write_targets":{"type":"array","items":{"type":"object"}}
        }
    })
}

// Accept an outstanding preparation admitted with the previous contract.
fn legacy_schema() -> Value {
    json!({
        "type":"object",
        "additionalProperties":false,
        "required":["label","objective"],
        "properties":{
            "label":{"type":"string","minLength":1,"maxLength":400},
            "objective":{"type":"string","minLength":1,"maxLength":200000},
            "write_targets":{"type":"array","maxItems":0,"items":{"type":"object"}}
        }
    })
}

pub(super) fn source_digest(raw: &str) -> String {
    hex::encode(Sha256::digest(raw.as_bytes()))
}

pub(super) fn decode_frozen(
    inference_id: Uuid,
    frozen: &Value,
    authority: &InferenceAuthority,
) -> Result<(WorkObjectiveSeal, InferenceRequest), InferenceError> {
    let seal = WorkObjectiveSeal::deserialize(
        authority
            .origin_claim
            .as_ref()
            .ok_or(InferenceError::Forbidden)?,
    )
    .map_err(|_| InferenceError::Forbidden)?;
    let request = InferenceRequest::deserialize(frozen).map_err(|_| InferenceError::Forbidden)?;
    if !matches_frozen(&seal, authority, inference_id, &request, frozen) {
        return Err(InferenceError::Forbidden);
    }
    Ok((seal, request))
}

pub(super) async fn verified_in(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    target: &Target,
    inference_id: Uuid,
) -> Result<Prepared, InferenceError> {
    verified_receipt_in(db, store, inference_id, target.into(), Some(target)).await
}

/// Verify work after the original Chat effect was committed. The caller has
/// locked the room and must bind the returned preparation to its accepted link
/// and acknowledgement before claiming the queued Work.
pub(super) async fn verified_accepted_in(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    inference_id: Uuid,
    scope: SourceScope,
) -> Result<Prepared, InferenceError> {
    verified_receipt_in(db, store, inference_id, scope, None).await
}

/// Bind a withdrawn or changed source to its original committed effect. This
/// proof can close its waiting Work, but cannot authorize a provider or reply.
pub(super) async fn accepted_anchor_in(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    inference_id: Uuid,
    scope: SourceScope,
) -> Result<AcceptedAnchor, InferenceError> {
    let AcceptedReceipt {
        seal, completed_at, ..
    } = accepted_receipt_in(db, store, inference_id, scope).await?;
    let round = &seal.round;
    let source = sqlx::query_scalar::<_, String>(
        concat!("SELECT r.execution_result->>'prompt' FROM public.conversation_rounds r
         JOIN public.conversation_round_attempts a ON a.round_id=r.id AND a.attempt_number=r.attempt_count
         JOIN public.conversation_round_messages i ON i.round_id=r.id AND i.role='input' AND i.sequence=1
         JOIN public.messenger_messages input ON input.id=i.message_id AND input.messenger_room_id=r.room_id
         WHERE r.id=$1 AND a.id=$2 AND a.lease_token=$3 AND i.message_id=$4 AND r.room_id=$5
           AND r.requester_user_id=$6 AND ",
           crate::app::dream::live::topic_at_admission!("r.topic_id", "input.id", "r.id"),
           " IS NOT DISTINCT FROM $7
           AND r.contact_memory_item_id IS NOT DISTINCT FROM $11 AND input.contact_memory_item_id IS NOT DISTINCT FROM $11
           AND r.driver_code='internal' AND NOT r.response_only AND r.voice_session_id IS NULL
           AND r.resolved_by_round_id IS NULL AND r.control_action IS NULL
           AND r.status='SUCCEEDED' AND r.delivery_state='DELIVERED' AND r.effect_started
           AND r.lease_owner IS NULL AND r.lease_token IS NULL AND r.lease_expires_at IS NULL
           AND a.worker_id=$8 AND a.status='SUCCESS' AND a.inference_admission=$9
           AND a.started_at<=$10 AND a.finished_at>=$10 AND r.finished_at>=$10 AND i.consumed_at>=$10
           AND input.requester_user_id=$6 AND input.created_by=$6
           AND input.platform='internal' AND input.direction='inbound'
           AND jsonb_typeof(r.execution_result->'prompt')='string'
         FOR NO KEY UPDATE OF r,a FOR SHARE OF i,input"),
    )
    .bind(round.round_id)
    .bind(round.attempt_id)
    .bind(round.lease_token)
    .bind(seal.input_id)
    .bind(scope.room_id)
    .bind(scope.requester)
    .bind(scope.topic_id)
    .bind(PREPARATION_WORKER)
    .bind(round_admission(round))
    .bind(completed_at)
    .bind(seal.contact)
    .fetch_optional(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;
    let (effort, demand) = parse_directive(&source, true).ok_or(InferenceError::Forbidden)?;
    if source_digest(&source) != seal.source_digest || effort != seal.effort {
        return Err(InferenceError::Forbidden);
    }
    Ok(AcceptedAnchor {
        input_id: seal.input_id,
        action_key: direct_action_key(
            &demand,
            effort,
            seal.reasoning_effort_override.as_deref(),
            crate::app::dispatch::requested_route(&source),
        ),
    })
}

async fn verified_receipt_in(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    inference_id: Uuid,
    scope: SourceScope,
    active_target: Option<&Target>,
) -> Result<Prepared, InferenceError> {
    let AcceptedReceipt {
        seal,
        authority,
        completed_at,
        cost,
        output,
    } = accepted_receipt_in(db, store, inference_id, scope).await?;
    let (source, demand) = match active_target {
        Some(target) => {
            let active = native_input::lock_work_target(db, target.room_id, target.requester, seal.input_id)
                .await?
                .filter(|active| active.agent_id == target.agent_id && active.topic_id == target.topic_id)
                .ok_or(InferenceError::Forbidden)?;
            authorize_source_in(db, &active, &seal, &authority, Some(completed_at)).await?
        }
        None => {
            let verified =
                verified_source_in(db, scope, &seal, &authority, Some(completed_at), true).await?;
            if !verified.0.already_settled {
                return Err(InferenceError::Forbidden);
            }
            verified
        }
    };
    let context = validated_context(&output)?;
    let label = context
        .label
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let objective = context.objective.trim();
    let action_key = direct_action_key(
        &demand,
        seal.effort,
        seal.reasoning_effort_override.as_deref(),
        crate::app::dispatch::requested_route(&source.source_text),
    );
    Ok(Prepared {
        external_target: seal.external_target,
        round_id: seal.round.round_id,
        attempt_id: seal.round.attempt_id,
        lease_token: seal.round.lease_token,
        completed_at,
        input_id: seal.input_id,
        role_id: seal.role_id,
        language: source.language,
        source_text: source.source_text,
        objective_hint: demand,
        label,
        objective: objective.to_owned(),
        cost,
        effort: seal.effort,
        reasoning_effort_override: seal.reasoning_effort_override,
        action_key,
        already_settled: source.already_settled,
    })
}

async fn accepted_receipt_in(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    inference_id: Uuid,
    scope: SourceScope,
) -> Result<AcceptedReceipt, InferenceError> {
    let (frozen, authority, state, result) = store
        .terminal_in(db, inference_id)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)?;
    let (seal, request) = decode_frozen(inference_id, &frozen, &authority)?;
    if state != InferenceState::Completed
        || seal.topic_id != scope.topic_id
        || seal.round.agent_id != scope.agent_id
        || authority.requester_user_id != Some(scope.requester)
        || !result.success
        || !result.tools_used.is_empty()
        || result.prompt != request.prompt
        || result.system_prompt != request.system_prompt
    {
        return Err(InferenceError::Forbidden);
    }
    InferenceFacade::validate(&request)?;
    let ledger = store
        .read_in(db, inference_id)
        .await
        .map_err(|_| InferenceError::Storage)?;
    let [accepted] = ledger.attempts.as_slice() else {
        return Err(InferenceError::Forbidden);
    };
    let completed_at = accepted.completed_at.ok_or(InferenceError::Forbidden)?;
    if ledger.status != InferenceState::Completed
        || ledger.replay_of_id.is_some()
        || accepted.status != InferenceState::Completed
        || accepted.number != 1
        || !ledger.cost.is_finite()
        || ledger.cost < 0.0
        || !matches_receipts(db, &seal, &authority, scope.requester, accepted).await?
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(AcceptedReceipt {
        seal,
        authority,
        completed_at,
        cost: ledger.cost,
        output: result.structured_output.ok_or(InferenceError::Forbidden)?,
    })
}

fn matches_frozen(
    seal: &WorkObjectiveSeal,
    authority: &InferenceAuthority,
    inference_id: Uuid,
    request: &InferenceRequest,
    frozen: &Value,
) -> bool {
    let round = &seal.round;
    let source_id = format!("round:{}:attempt:{}", round.round_id, round.attempt_id);
    seal.kind == "work_objective"
        && !inference_id.is_nil()
        && !round.round_id.is_nil()
        && !round.lease_token.is_nil()
        && !seal.input_id.is_nil()
        && inference_id == round.attempt_id
        && round.agent_id > 0
        && round.request_limit.is_some_and(|n| n > 0)
        && request.origin
            == (InferenceOrigin::Conversation {
                round_id: round.round_id,
            })
        && request.run_id == round.round_id
        && request.purpose == PURPOSE
        && request.llm_id == round.model_id
        && request.history.is_empty()
        && request.parameters.temperature == Some(0.0)
        && seal
            .reasoning_effort_override
            .as_ref()
            .is_none_or(|effort| round.reasoning_effort.as_ref() == Some(effort))
        && request
            .parameters
            .additional
            .get("reasoning_effort")
            .unwrap_or(&Value::Null)
            == &json!(round.reasoning_effort)
        && matches!(&request.output, Output::ToolJson { name, schema }
                    if name == "final_result" && (*schema == output_schema() || *schema == legacy_schema()))
        && frozen["agent_id"] == json!(round.agent_id)
        && frozen["api_request"]
            == json!({"request_limit":round.request_limit,"output_retries":OUTPUT_RETRIES})
        && authority.source_kind.as_deref() == Some("conversation")
        && authority.source_id.as_deref() == Some(source_id.as_str())
        && authority
            .requester_user_id
            .is_some_and(|requester| requester > 0)
        && authority.matches_conversation_inputs(&[seal.input_id])
        && authority.conversation_image.is_none()
        && authority.profile_fallback.as_ref().is_none_or(|secondary|
            secondary.llm_id != round.model_id && secondary.llm_id > 0 && secondary.profile_id > 0)
        && !authority.connection_fallback_prepared
        && !authority.manual_driver
        && authority.scheduled_worker.is_none()
        && !authority.authenticated_direct
        && !authority.messenger_origin
        && authority.api_token_label.is_none()
}

pub(super) async fn authorize_source_in(
    db: &mut Tx<'_>,
    target: &Target,
    seal: &WorkObjectiveSeal,
    authority: &InferenceAuthority,
    completed_at: Option<DateTime<Utc>>,
) -> Result<(Source, String), InferenceError> {
    if seal.round.agent_id != target.agent_id
        || authority.requester_user_id != Some(target.requester)
        || !authorize::lock_any(db, target.requester, seal.role_id, &["CHAT_SEND"])
            .await
            .map_err(|_| InferenceError::Storage)?
        || !lock_human_dialogue_for_role(db, target.agent_id, target.requester, seal.role_id)
            .await
            .map_err(|_| InferenceError::Storage)?
        || !native_input::channel_enabled(db)
            .await
            .map_err(|_| InferenceError::Storage)?
        || !native_input::target_enabled(db, target)
            .await
            .map_err(|_| InferenceError::Storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    verified_source_in(db, target.into(), seal, authority, completed_at, false).await
}

async fn verified_source_in(
    db: &mut Tx<'_>,
    scope: SourceScope,
    seal: &WorkObjectiveSeal,
    authority: &InferenceAuthority,
    completed_at: Option<DateTime<Utc>>,
    already_accepted: bool,
) -> Result<(Source, String), InferenceError> {
    if seal.round.agent_id != scope.agent_id || authority.requester_user_id != Some(scope.requester)
    {
        return Err(InferenceError::Forbidden);
    }
    let source = load_source(db, scope, seal, completed_at, already_accepted).await?;
    let (effort, demand) = super::parse_directive(
        &source.source_text,
        source.work_requested || source.reasoning_effort_override.is_some(),
    )
    .ok_or(InferenceError::Forbidden)?;
    if effort != seal.effort
        || source_digest(&source.source_text) != seal.source_digest
        || !matches!(source.language.as_str(), "en" | "fr" | "zh")
        || seal.reasoning_effort_override != source.reasoning_effort_override
        || !valid_reasoning_effort(seal.reasoning_effort_override.as_deref())
    {
        return Err(InferenceError::Forbidden);
    }
    Ok((source, demand))
}

pub(super) fn validate_candidate(candidate: &Value) -> Result<(), InferenceError> {
    validated_context(candidate).map(|_| ())
}

fn validated_context(candidate: &Value) -> Result<Generated, InferenceError> {
    let mut output = Generated::deserialize(candidate).map_err(|_| {
        InferenceError::InvalidOutput(
            "Invalid Work label or context.",
        )
    })?;
    output.objective = crate::app::work::chat_admission::normalize_context_html(&output.objective)
        .ok_or(InferenceError::InvalidOutput(
            "Invalid textual Work objective.",
        ))?;
    // The title is the only varchar(400). Preserve the complete objective.
    if output.label.trim().is_empty() || output.label.contains('\0') {
        output.label = scraper::Html::parse_fragment(&output.objective)
            .root_element()
            .text()
            .collect::<Vec<_>>()
            .join(" ");
    }
    output.label = output.label.trim().chars().take(400).collect();
    Ok(output)
}

async fn load_source(
    db: &mut Tx<'_>,
    scope: SourceScope,
    seal: &WorkObjectiveSeal,
    completed_at: Option<DateTime<Utc>>,
    already_accepted: bool,
) -> Result<Source, InferenceError> {
    if seal.topic_id != scope.topic_id {
        return Err(InferenceError::Forbidden);
    }
    let round = &seal.round;
    let source = sqlx::query_as::<_, Source>(
        concat!(r#"SELECT m.text AS source_text, r.language, a.inference_admission AS admission,
                  m.metadata->>'work_reasoning_effort' AS reasoning_effort_override,
                  COALESCE(m.metadata->'work_requested'='true'::jsonb,false) AS work_requested,
                  r.status='SUCCEEDED' AS already_settled, r.lease_expires_at AS lease_until
           FROM public.conversation_rounds r
           JOIN public.conversation_round_attempts a ON a.round_id=r.id AND a.attempt_number=r.attempt_count
           JOIN public.conversation_round_messages l ON l.round_id=r.id AND l.role='input'
           JOIN public.messenger_messages m ON m.id=l.message_id AND m.messenger_room_id=r.room_id
           JOIN public.messenger_rooms room ON room.id=r.room_id AND room.connection_id=m.connection_id
           JOIN public.connections c ON c.id=room.connection_id AND ($11 OR c.active) AND c.service_id=m.service_id
           JOIN public.messenger_users sender ON sender.id=m.sender_messenger_user_id AND sender.id=m.messenger_user_id
           WHERE r.id=$1 AND a.id=$2 AND a.lease_token=$3 AND l.message_id=$4 AND l.sequence=1
             AND r.room_id=$5 AND r.requester_user_id=$6 AND c.agent_id=$7
             AND r.contact_memory_item_id IS NOT DISTINCT FROM $12 AND m.contact_memory_item_id IS NOT DISTINCT FROM $12
             AND "#, crate::app::dream::live::topic_at_admission!("r.topic_id", "m.id", "r.id"),
             r#" IS NOT DISTINCT FROM $8 AND a.worker_id=$9 AND r.driver_code='internal'
             AND a.started_at<=COALESCE($10::timestamptz,clock_timestamp()) AND a.inference_admission IS NOT NULL
             AND NOT r.response_only AND NOT r.contact_authorization_pending
             AND r.control_action IS NULL AND r.voice_session_id IS NULL
             AND r.resolved_by_round_id IS NULL AND r.encrypted_checkpoint IS NULL
             AND m.requester_user_id=$6 AND m.created_by=$6 AND m.platform='internal'
             AND m.direction='inbound' AND m.status='admitted' AND m.deleted_at IS NULL
             AND NOT (m.metadata ? 'rust_native_image')
             AND sender.galaris_user_id=$6 AND sender.service_id=c.service_id AND m.user_id=sender.external_id
             AND sender.agent_id IS NULL AND NOT sender.is_ai AND ($11 OR sender.deleted_at IS NULL)
             AND NOT EXISTS (SELECT FROM public.conversation_round_messages other
                             WHERE other.round_id=r.id AND other.role='input' AND other.message_id<>m.id)
             AND ((NOT $11 AND r.status IN ('PREPARING','RUNNING') AND r.lease_owner=$9 AND r.lease_token=$3
                   AND r.lease_expires_at>COALESCE($10,clock_timestamp())
                   AND r.finished_at IS NULL AND r.delivery_state='PENDING' AND NOT r.effect_started
                   AND a.status='CLAIMED' AND a.finished_at IS NULL AND l.consumed_at IS NULL
                   AND NOT EXISTS (SELECT FROM public.conversation_work_links link WHERE link.round_id=r.id))
                  OR (r.status='SUCCEEDED' AND r.delivery_state='DELIVERED' AND r.effect_started
                      AND r.lease_owner IS NULL AND r.lease_token IS NULL AND r.lease_expires_at IS NULL
                      AND r.finished_at>=$10 AND a.status='SUCCESS' AND a.finished_at>=$10
                      AND l.consumed_at>=$10))
           FOR NO KEY UPDATE OF r,a FOR SHARE OF l,m,sender"#),
    )
    .bind(round.round_id)
    .bind(round.attempt_id)
    .bind(round.lease_token)
    .bind(seal.input_id)
    .bind(scope.room_id)
    .bind(scope.requester)
    .bind(scope.agent_id)
    .bind(scope.topic_id)
    .bind(PREPARATION_WORKER)
    .bind(completed_at)
    .bind(already_accepted)
    .bind(seal.contact)
    .fetch_optional(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;
    if source.admission != round_admission(round) {
        return Err(InferenceError::Forbidden);
    }
    Ok(source)
}

fn round_admission(round: &RoundClaim) -> Value {
    json!({
        "model_id": round.model_id, "model_code": round.model_code,
        "reasoning_effort": round.reasoning_effort, "request_limit": round.request_limit,
    })
}

async fn matches_receipts(
    db: &mut Tx<'_>,
    seal: &WorkObjectiveSeal,
    authority: &InferenceAuthority,
    requester: i32,
    attempt: &AttemptSnapshot,
) -> Result<bool, InferenceError> {
    if attempt.call_ids.is_empty()
        || seal
            .round
            .request_limit
            .is_none_or(|n| attempt.call_ids.len() > n as usize)
    {
        return Ok(false);
    }
    let round = &seal.round;
    let receipts = sqlx::query_as::<_, Receipt>(
        "SELECT c.id, c.status, c.llm_id, c.fallback_profile_id, c.fallback_from_llm_id, c.finish_reason,
                e.payload#>>'{request,output_retry_of}' AS output_retry_of,
                e.payload#>>'{request,codex_retry_of}' AS codex_retry_of,
                e.payload#>>'{request,profile_fallback_from_call}' AS profile_fallback_from_call
         FROM public.llm_calls c JOIN public.llm_call_events e ON e.call_id=c.id AND e.sequence=1
         WHERE c.inference_attempt_id=$1 AND c.agent_run_id=$2 AND c.conversation_round_id=$2
           AND c.agent_id=$3 AND c.requester_user_id=$4 AND c.purpose=$5
           AND c.work_id IS NULL AND c.work_attempt_id IS NULL AND c.deep_session_id IS NULL
           AND c.deep_submission_id IS NULL AND c.process_run_id IS NULL AND c.media_generation_id IS NULL
           AND c.cost>=0 AND e.payload->>'runtime'='rust'
         ORDER BY e.inference_sequence",
    )
    .bind(attempt.id)
    .bind(round.round_id)
    .bind(round.agent_id)
    .bind(requester)
    .bind(PURPOSE)
    .fetch_all(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if receipts.len() != attempt.call_ids.len() {
        return Ok(false);
    }
    // Each attempt is a single chain. Corrections and credential renewals keep
    // the same model. Only a rejected primary can lead to the frozen alternate.
    let mut alternate = None;
    for (index, (receipt, id)) in receipts.iter().zip(&attempt.call_ids).enumerate() {
        let last = index + 1 == receipts.len();
        if receipt.id != *id || receipt.status != if last { "completed" } else { "failed" } {
            return Ok(false);
        }
        let mut output = None;
        let mut renewal = None;
        let mut replacement = None;
        if let Some(previous) = index.checked_sub(1).map(|pos| &receipts[pos]) {
            let predecessor = Some(previous.id.to_string());
            match previous.finish_reason.as_deref() {
                Some("structured_output_rejected") => output = predecessor,
                Some("codex_auth_rejected") => renewal = predecessor,
                Some("profile_fallback_eligible") if alternate.is_none() => {
                    let Some(secondary) = authority.profile_fallback.as_ref() else {
                        return Ok(false);
                    };
                    alternate = Some(secondary);
                    replacement = predecessor;
                }
                _ => return Ok(false),
            }
        }
        // The rejected primary records the target profile before the
        // replacement obtains its own permit. Only the replacement has a source model.
        let profile = if receipt.finish_reason.as_deref() == Some("profile_fallback_eligible") {
            authority.profile_fallback.as_ref()
        } else {
            alternate
        };
        if receipt.llm_id != alternate.map_or(round.model_id, |model| model.llm_id)
            || receipt.fallback_profile_id != profile.map(|model| model.profile_id)
            || receipt.fallback_from_llm_id != alternate.map(|_| round.model_id)
            || receipt.output_retry_of != output
            || receipt.codex_retry_of != renewal
            || receipt.profile_fallback_from_call != replacement
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Parse bare direct WorkItems and the supported explicit EXEC commands.
/// Retain the original separately and use only this demand for the action key.
pub(super) fn valid_reasoning_effort(effort: Option<&str>) -> bool {
    matches!(
        effort,
        None | Some("none" | "low" | "medium" | "high" | "xhigh" | "max")
    )
}

pub(super) fn parse_directive(
    source: &str,
    work_requested: bool,
) -> Option<(Option<Effort>, String)> {
    if source.contains('\0') {
        return None;
    }
    let mut work = work_requested;
    let mut exec = false;
    let mut plan = false;
    let mut effort = None;
    let mut demand = String::new();
    let mut start = 0;
    for (index, directive) in crate::app::dispatch::directives(source) {
        let tag = directive.to_ascii_lowercase();
        match tag.as_str() {
            "work" | "effort" => work = true,
            "exec" => exec = true,
            "plan" => plan = true,
            "high" | "standard" => {
                let selected = if tag == "high" {
                    Effort::High
                } else {
                    Effort::Standard
                };
                if effort.is_some_and(|earlier| earlier != selected) {
                    return None;
                }
                effort = Some(selected);
            }
            // The Work can proceed with normal approval checks. A bare tag
            // cannot authorize future side effects. Other domains' markers
            // stay in the user's demand.
            "approve" => {}
            _ => continue,
        }
        demand.push_str(&source[start..index]);
        start = index + 1 + directive.len();
    }
    demand.push_str(&source[start..]);
    let mut compact = String::new();
    let mut horizontal_space = false;
    for character in demand.chars() {
        if character == ' ' || character == '\t' {
            if !horizontal_space {
                compact.push(' ');
            }
            horizontal_space = true;
        } else {
            horizontal_space = false;
            compact.push(character);
        }
    }
    let compact = compact.trim();
    if plan {
        if exec || effort == Some(Effort::Standard) {
            return None;
        }
        effort = Some(Effort::High);
    }
    ((work || plan) && !compact.is_empty()).then(|| (effort, compact.to_owned()))
}

fn direct_action_key(
    demand: &str,
    effort: Option<Effort>,
    reasoning: Option<&str>,
    route: Option<&str>,
) -> String {
    let label = demand.chars().take(120).collect::<String>();
    let forced_effort = match effort {
        Some(Effort::Standard) => "standard",
        Some(Effort::High) => "high",
        None => "",
    };
    let fields = [
        label.as_str(),
        demand,
        route.unwrap_or_default(),
        forced_effort,
        reasoning.unwrap_or_default(),
        "False",
    ];
    let digest = Sha256::digest(fields.join("\x1f"));
    format!("direct-submit:{}", hex::encode(&digest[..16]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_submit_preserves_the_python_action_key_for_the_admitted_command() {
        let (effort, demand) = parse_directive(" @WORK  @exec\t@HIGH Synthetic  demand \n ", false)
            .expect("explicit high effort without an effect directive");
        assert_eq!(effort, Some(Effort::High));
        assert_eq!(demand, "Synthetic demand");
        assert_eq!(
            direct_action_key(&demand, effort, None, Some("EXEC")),
            "direct-submit:588a0c08338a2bd598364484754b8450",
        );
        assert!(parse_directive("@exec @high Synthetic demand", true).is_some());
        assert!(parse_directive("@exec @high Synthetic demand", false).is_none());
        assert_eq!(
            super::super::parse_directive("@exec @high Synthetic demand", false),
            Some((Some(Effort::High), "Synthetic demand".into()))
        );
        assert_eq!(
            parse_directive("@work @exec @high @approve Synthetic demand", false),
            Some((Some(Effort::High), "Synthetic demand".to_owned()))
        );
        let body = format!("@eff @topic @deep @steer {}", "x".repeat(100_001));
        assert_eq!(
            parse_directive(&format!("@work {body}"), false).unwrap().1,
            body
        );
        assert!(parse_directive("@work @exec @standard @plan Synthetic demand", false).is_none());
        assert!(parse_directive("@work @plan @standard Synthetic demand", false).is_none());
        assert_eq!(
            parse_directive("@work @plan Synthetic demand", false),
            Some((Some(Effort::High), "Synthetic demand".into()))
        );
    }

    #[test]
    fn bare_work_keeps_both_dispatch_controls_unset() {
        assert!(parse_directive("Explain `@work` to me", false).is_none());
        assert_eq!(
            parse_directive("@work Explain « @plan »", false),
            Some((None, "Explain « @plan »".into()))
        );
        for (text, hidden) in [
            (" @WORK Synthetic\t demand", false),
            (" @effort Synthetic\t demand", false),
            (" @work @effort Synthetic\t demand", false),
            ("Synthetic demand", true),
        ] {
            let (effort, demand) = parse_directive(text, hidden).unwrap();
            assert_eq!(effort, None);
            assert_eq!(demand, "Synthetic demand");
            assert_eq!(
                direct_action_key(&demand, effort, None, None),
                "direct-submit:975f0c75dcf87e6ddf1e03f205efec62",
            );
        }
        for (text, effort) in [
            ("@work @exec demand", None),
            ("@work @high demand", Some(Effort::High)),
            ("@plan demand", Some(Effort::High)),
            ("@work @standard demand", Some(Effort::Standard)),
        ] {
            assert_eq!(
                parse_directive(text, false),
                Some((effort, "demand".into()))
            );
        }
        for text in [
            "@work",
            "@task Synthetic demand",
            "@work @exec @plan demand",
        ] {
            assert!(parse_directive(text, false).is_none());
        }
        assert!(parse_directive("Synthetic demand", false).is_none());
    }

    #[test]
    fn frozen_effort_accepts_existing_explicit_values_and_requires_a_field_for_auto() {
        let seal = WorkObjectiveSeal {
            topic_id: None,
            contact: None,
            external_target: None,
            kind: "work_objective".into(),
            round: RoundClaim {
                round_id: Uuid::new_v4(),
                attempt_id: Uuid::new_v4(),
                lease_token: Uuid::new_v4(),
                agent_id: 1,
                model_id: 2,
                model_code: "synthetic-model".into(),
                reasoning_effort: None,
                request_limit: Some(17),
            },
            input_id: Uuid::new_v4(),
            source_digest: source_digest("@work @exec @standard Synthetic demand"),
            role_id: None,
            effort: Some(Effort::Standard),
            reasoning_effort_override: None,
        };
        let mut frozen = json!(seal);
        assert_eq!(frozen["effort"], "standard");
        assert_eq!(
            WorkObjectiveSeal::deserialize(&frozen).unwrap().effort,
            Some(Effort::Standard),
        );
        frozen["effort"] = Value::Null;
        assert_eq!(
            WorkObjectiveSeal::deserialize(&frozen).unwrap().effort,
            None
        );
        frozen.as_object_mut().unwrap().remove("effort");
        assert!(WorkObjectiveSeal::deserialize(&frozen).is_err());
    }

    #[test]
    fn a_closed_text_preparation_cannot_manufacture_write_targets() {
        let mut candidate = json!({"label":"Synthetic title","objective":"<p>Some context.</p>","write_targets":[]});
        assert!(validate_candidate(&candidate).is_ok());
        candidate["objective"] = json!("<p><em>Some context.");
        let repaired = validated_context(&candidate).unwrap();
        assert_eq!(repaired.objective, "<p>Some context.</p>");
        candidate["objective"] = json!("<script>hidden</script>");
        assert!(validate_candidate(&candidate).is_err());
        candidate["objective"] = json!("<p>document&#58;//synthetic ![image](local)</p>");
        candidate["write_targets"] = json!([{"target":"document://synthetic"}]);
        candidate["label"] = json!("字".repeat(401));
        let text = validated_context(&candidate).unwrap();
        assert_eq!(text.label.chars().count(), 400);
        assert!(text.objective.contains("document://synthetic"));
        assert!(!text.objective.contains("<img"));
        let long = json!({"objective": "x".repeat(200_001)});
        assert!(
            jsonschema::validator_for(&output_schema())
                .unwrap()
                .is_valid(&long)
        );
        assert!(
            validated_context(&long)
                .unwrap()
                .objective
                .contains(&"x".repeat(200_001))
        );
    }
}
