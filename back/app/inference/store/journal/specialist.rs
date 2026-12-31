//! Physical media calls remain in the canonical LLM journal, not the domain receipt.
use serde_json::json;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{
    AIResult, CallAccounting, CallAdmission, InferenceAuthority, StoreError, finish_call_in,
    insert_physical_call, validate_admission, validate_authority,
};
use crate::app::inference::model_admission::AdmissionError;
use crate::app::inference::model_admission::specialist::{self, Model, PRIORITY, Specialty};

pub(crate) mod avatar;

#[derive(Debug)]
pub(crate) enum SpecialistError {
    Admission(AdmissionError),
    Journal(StoreError),
}

impl From<StoreError> for SpecialistError {
    fn from(error: StoreError) -> Self {
        Self::Journal(error)
    }
}
impl From<sqlx::Error> for SpecialistError {
    fn from(error: sqlx::Error) -> Self {
        Self::Journal(error.into())
    }
}

pub(crate) struct MediaLineage {
    pub generation: Uuid,
    pub agent: i32,
    pub work: Option<Uuid>,
    pub specialty: Specialty,
}

/// The deferred service permit and submission checkpoint are held by the caller,
/// and the model was resolved under the provider lock in this transaction.
pub(crate) async fn reserve_media_in(
    tx: &mut Transaction<'_, Postgres>,
    authority: &InferenceAuthority,
    subject: &MediaLineage,
    model: &Model,
) -> Result<Uuid, SpecialistError> {
    validate_authority(authority)?;
    let own:Option<Uuid>=sqlx::query_scalar(
        "SELECT g.id FROM multimedia_generations g WHERE g.id=$1 AND g.agent_id=$2
         AND g.work_id IS NOT DISTINCT FROM $3 AND g.status IN ('queued','running','waiting')
         AND (g.work_id IS NULL OR EXISTS (SELECT 1 FROM work w WHERE w.id=g.work_id AND w.agent_id=g.agent_id))
         AND NOT g.authorization_settled FOR UPDATE OF g",
    ).bind(subject.generation).bind(subject.agent).bind(subject.work).fetch_optional(&mut **tx).await?;
    if own.is_none() {
        return Err(StoreError::Conflict("Invalid media generation authority").into());
    }
    reserve_in(tx, authority, subject, model, None, None).await
}

pub(crate) enum AnalysisSource<'a> {
    File(&'a str, Option<avatar::WorkSource>),
    Dream(Uuid),
}

/// Read-only analysis has no media generation and must never acquire its
/// submission authority. The caller owns the current MCP and resource locks.
pub(crate) async fn reserve_analysis(
    tx: &mut Transaction<'_, Postgres>,
    owner: i32,
    agent: i32,
    specialty: Specialty,
    model: &Model,
    source: AnalysisSource<'_>,
) -> Result<Uuid, SpecialistError> {
    let correlation;
    let (proof, work) = match source {
        AnalysisSource::File(key, work) if key.len() == 64 => (key, work),
        AnalysisSource::Dream(receipt) => {
            correlation = format!("dream-receipt:{receipt}");
            (correlation.as_str(), None)
        }
        _ => return Err(StoreError::Conflict("Invalid media analysis key").into()),
    };
    if !matches!(
        specialty,
        Specialty::Transcription
            | Specialty::ImageRead
            | Specialty::AudioRead
            | Specialty::VideoRead
            | Specialty::AudioSegment
            | Specialty::AudioFinal
            | Specialty::DreamSummary
            | Specialty::DreamDocument
    )
    {
        return Err(StoreError::Conflict("Invalid media analysis").into());
    }
    let subject = MediaLineage {
        generation: work.map(|w| w.run_id).unwrap_or_else(Uuid::new_v4),
        agent,
        work: work.map(|w| w.work_id),
        specialty,
    };
    let authority = InferenceAuthority {
        requester_user_id: Some(owner),
        source_kind: Some("media_analysis".into()),
        source_id: Some(proof.into()),
        ..Default::default()
    };
    validate_authority(&authority)?;
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM llm_calls WHERE agent_id=$1
        AND purpose=$2 AND correlation_ref=$3 AND status='running')",
    )
    .bind(agent)
    .bind(specialty.purpose())
    .bind(proof)
    .fetch_one(&mut **tx)
    .await?
    {
        return Err(StoreError::Conflict("Media analysis already running").into());
    }
    reserve_in(tx, &authority, &subject, model, Some(proof), work).await
}

async fn reserve_in(
    tx: &mut Transaction<'_, Postgres>,
    authority: &InferenceAuthority,
    subject: &MediaLineage,
    model: &Model,
    analysis: Option<&str>,
    work: Option<avatar::WorkSource>,
) -> Result<Uuid, SpecialistError> {
    let started = specialist::reserve_in(tx, authority.requester_user_id, model)
        .await
        .map_err(SpecialistError::Admission)?;
    let binding = &model.binding;
    let admission = CallAdmission {
        llm_id: binding.llm_id,
        provider_id: binding.provider_id,
        priority: PRIORITY,
        provider_name: &model.provider_name,
        provider_code: Some(&binding.provider_code),
        model: &binding.model,
        run_id: subject.generation,
        work_id: subject.work,
        work_attempt_id: work.map(|w| w.attempt_id),
        conversation_round_id: None,
        deep_session_id: None,
        deep_submission_id: None,
        agent_id: Some(subject.agent),
        purpose: subject.specialty.purpose(),
        codex: None,
    };
    validate_admission(&admission)?;
    let trace = match analysis {
        Some(key) => json!({"correlation_ref":key,"operation":subject.specialty}),
        None => json!({"media_generation_id":subject.generation,"operation":subject.specialty}),
    };
    let id = insert_physical_call(
        tx,
        work.map(|w| super::CallOwner::WorkTool(w.attempt_id))
            .unwrap_or(super::CallOwner::Standalone),
        authority,
        &trace,
        &admission,
        started,
        false,
    )
    .await?;
    sqlx::query("UPDATE llm_calls SET agent_run_id=CASE WHEN work_attempt_id IS NOT NULL THEN agent_run_id ELSE NULL END,media_generation_id=$2 WHERE id=$1")
        .bind(id)
        .bind(analysis.is_none().then_some(subject.generation))
        .execute(&mut **tx)
        .await?;
    Ok(id)
}

#[derive(Clone, Copy)]
pub(crate) enum MediaOutcome {
    Completed(Option<f64>),
    Rejected,
    Cancelled(Option<f64>),
    Unknown,
}

/// Polling a previously admitted provider task is not a second paid submission.
/// Its result may settle the original running call even after a worker restarts.
pub(crate) async fn settle_media_in(
    tx: &mut Transaction<'_, Postgres>,
    subject: &MediaLineage,
    call: Uuid,
    outcome: MediaOutcome,
) -> Result<(), StoreError> {
    let state: Option<(String, bool)> = sqlx::query_as(
        "SELECT status,is_subscription FROM llm_calls WHERE id=$1 AND media_generation_id=$2 AND purpose=$3 AND agent_id=$4
         AND inference_attempt_id IS NULL AND work_id IS NOT DISTINCT FROM $5 FOR UPDATE",
    ).bind(call).bind(subject.generation).bind(subject.specialty.purpose()).bind(subject.agent).bind(subject.work)
        .fetch_optional(&mut **tx).await?;
    match state {
        Some((status, included)) if status == "running" => settle(tx, call, outcome, included).await,
        Some((status, _)) if matches!(status.as_str(), "completed" | "failed" | "cancelled") => Ok(()),
        _ => Err(StoreError::Conflict("Invalid specialist call permit")),
    }
}

/// Close only calls left running by the former video worker. A provider might
/// already have accepted the task, so the cost and remote outcome are unknown.
pub(crate) async fn retire_video_calls_in(
    tx: &mut Transaction<'_, Postgres>,
    generation: Uuid,
    agent: i32,
    work: Option<Uuid>,
) -> Result<(), StoreError> {
    let calls = sqlx::query_as::<_, (Uuid, bool)>(
        "SELECT id,is_subscription FROM llm_calls WHERE media_generation_id=$1 AND agent_id=$2
         AND work_id IS NOT DISTINCT FROM $3 AND inference_attempt_id IS NULL
         AND purpose='multimedia.video_generate' AND status='running' FOR UPDATE",
    )
    .bind(generation)
    .bind(agent)
    .bind(work)
    .fetch_all(&mut **tx)
    .await?;
    for (call, included) in calls {
        settle(tx, call, MediaOutcome::Unknown, included).await?;
    }
    Ok(())
}

pub(crate) async fn settle_analysis(
    tx: &mut Transaction<'_, Postgres>,
    call: Uuid,
    agent: i32,
    specialty: Specialty,
    outcome: MediaOutcome,
    work: Option<avatar::WorkSource>,
) -> Result<(), StoreError> {
    let included = verify_analysis(tx, call, agent, specialty, work).await?;
    settle(tx, call, outcome, included).await
}

pub(crate) async fn settle_transcript(
    tx: &mut Transaction<'_, Postgres>,
    call: Uuid,
    agent: i32,
    specialty: Specialty,
    result: &AIResult,
    accounting: CallAccounting,
    cancelled: bool,
) -> Result<(), StoreError> {
    verify_analysis(tx, call, agent, specialty, None).await?;
    finish_call_in(tx, None, call, result, accounting, cancelled).await
}

async fn verify_analysis(
    tx: &mut Transaction<'_, Postgres>,
    call: Uuid,
    agent: i32,
    specialty: Specialty,
    work: Option<avatar::WorkSource>,
) -> Result<bool, StoreError> {
    if !matches!(
        specialty,
        Specialty::Transcription | Specialty::ImageRead | Specialty::AudioRead | Specialty::VideoRead |
        Specialty::AudioSegment | Specialty::AudioFinal |
        Specialty::DreamSummary | Specialty::DreamDocument
    ) {
        return Err(StoreError::LostLease);
    }
    let included = sqlx::query_scalar(
        "SELECT is_subscription FROM llm_calls WHERE id=$1 AND agent_id=$2 AND purpose=$3
            AND media_generation_id IS NULL AND inference_attempt_id IS NULL AND work_id IS NOT DISTINCT FROM $4
            AND agent_run_id IS NOT DISTINCT FROM $5 AND work_attempt_id IS NOT DISTINCT FROM $6
            AND status='running' FOR UPDATE",
    )
    .bind(call)
    .bind(agent)
    .bind(specialty.purpose())
    .bind(work.map(|w|w.work_id)).bind(work.map(|w|w.run_id)).bind(work.map(|w|w.attempt_id))
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StoreError::LostLease)?;
    super::verify_detached_permit(tx, call).await?;
    Ok(included)
}

async fn settle(
    tx: &mut Transaction<'_, Postgres>,
    call: Uuid,
    outcome: MediaOutcome,
    is_subscription: bool,
) -> Result<(), StoreError> {
    let (success, cancelled, cost, reason) = match outcome {
        MediaOutcome::Completed(cost) => (true, false, cost, "success"),
        MediaOutcome::Rejected => (false, false, None, "provider_rejected"),
        MediaOutcome::Cancelled(cost) => (false, true, cost, "cancelled"),
        MediaOutcome::Unknown => (false, false, None, "submission_unknown"),
    };
    let cost = cost.filter(|n| n.is_finite() && *n >= 0.0);
    let result: AIResult =
        serde_json::from_value(json!({"prompt":"","structured_output":null,"success":success}))
            .map_err(|_| StoreError::InvalidRequest("Invalid specialist outcome"))?;
    let accounting = CallAccounting {
        upstream_request_id: None,
        cost: if is_subscription { 0.0 } else { cost.unwrap_or_default() },
        inference_cost: cost.unwrap_or(0.0),
        cost_estimated: cost.is_none(),
        is_subscription,
        finish_reason: Some(reason.into()),
        cost_evidence: Some(json!({"source":if cost.is_some(){"provider"}else{"unknown"}})),
    };
    finish_call_in(tx, None, call, &result, accounting, cancelled).await
}
