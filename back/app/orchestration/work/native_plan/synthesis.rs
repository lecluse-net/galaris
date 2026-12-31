use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Acquire, FromRow, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        inference::{
            contracts::{InferenceRequest, ModelParameters, Output},
        },
        dispatch::plan::PlanBrief,
        inference::store::InferenceStore,
        orchestration::work::{
            execution,
            inference::{WorkClaim, WorkDriver, WorkStep, authorize_work_step},
            native_text::{LEASE_SECONDS, WORKER, catalog, check_capacity},
        },
    },
    core::crypto::Encryption,
};

use super::{
    HOLD, PlanPublishError,
    advance::{SynthesisStage, reserve_synthesis_in, verify_active_sequence_in},
    synthesis_input::synthesis_prompts,
};

pub(super) const PURPOSE: &str = "agent.synthesis";

#[derive(FromRow)]
struct Parent {
    agent_id: i32,
    requester: i32,
    owner: i32,
    label: String,
    objective: Option<String>,
    reasoning_override: Option<String>,
    language: String,
    brief: Option<Value>,
    attempt_count: i32,
    archive_data: Value,
}

pub(super) struct ActiveSynthesis {
    pub lease_until: DateTime<Utc>,
    pub objective: String,
    pub attempt_count: i32,
    pub chat_linked: bool,
}

/// A Chat work has both private markers. The role may be explicitly null.
/// The caller checks the archive against the live canonical Work source.
pub(super) fn archived_chat_markers(
    data: &Value,
) -> Result<Option<(&Value, &Value)>, PlanPublishError> {
    match (
        data.get("native_chat_work_link"),
        data.get("native_chat_work_role_id"),
    ) {
        (None, None) => Ok(None),
        (Some(link), Some(role)) => {
            let id = Uuid::deserialize(link).map_err(|_| PlanPublishError::Forbidden)?;
            let role_id =
                Option::<i32>::deserialize(role).map_err(|_| PlanPublishError::Forbidden)?;
            if id.is_nil() || role_id.is_some_and(|id| id <= 0) {
                return Err(PlanPublishError::Forbidden);
            }
            Ok(Some((link, role)))
        }
        _ => Err(PlanPublishError::Forbidden),
    }
}

pub(super) async fn lock_active_in(
    tx: &mut Transaction<'_, Postgres>,
    stage: &SynthesisStage,
) -> Result<ActiveSynthesis, PlanPublishError> {
    stage.validate_shape()?;
    let (agent_id, requester, objective, attempt_count, identity, archive):
        (i32, i32, String, i32, Value, Value) = sqlx::query_as(
        "SELECT t.agent_id,t.requester_user_id,COALESCE(t.objective,''),t.attempt_count,
                a.data->'agent_run',p.data
         FROM public.work t JOIN public.work_attempts a ON a.work_id=t.id
         JOIN public.work_attempts p ON p.work_id=t.id AND p.id=$7 AND p.lease_token=$8
              AND p.phase='PLAN' AND p.worker_id=a.worker_id AND p.status='SUCCESS'
              AND p.finished_at IS NOT NULL AND p.data->'native_plan_synthesis'=$4::jsonb
         WHERE t.id=$1 AND a.id=$2 AND a.lease_token=$3 AND t.lease_token=$3
           AND a.phase='PLAN' AND a.status='CLAIMED' AND a.finished_at IS NULL
           AND a.data->'native_plan_synthesis'=$4::jsonb AND t.revision=$5
           AND t.requester_user_id IS NOT NULL AND t.execution_result IS NULL
           AND t.plan->'cursor'=to_jsonb($6::integer)
           AND jsonb_array_length(t.plan->'steps')=$6
           AND a.data->'native_chat_work_link' IS NOT DISTINCT FROM p.data->'native_chat_work_link'
           AND a.data->'native_chat_work_role_id' IS NOT DISTINCT FROM p.data->'native_chat_work_role_id'
         FOR UPDATE OF t,a FOR SHARE OF p",
    )
    .bind(stage.publication.work_id)
    .bind(stage.attempt_id)
    .bind(stage.lease_token)
    .bind(sqlx::types::Json(stage))
    .bind(
        stage
            .parent_revision
            .checked_add(1)
            .ok_or(PlanPublishError::Conflict)?,
    )
    .bind(stage.leaf_count() as i32)
    .bind(stage.publication.attempt_id)
    .bind(stage.publication.lease_token)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(PlanPublishError::Forbidden)?;
    let chat_linked = archived_chat_markers(&archive)?.is_some();
    let claim = WorkClaim {
        work_id: stage.publication.work_id,
        attempt_id: stage.attempt_id,
        run_id: stage.run_id,
        agent_id,
        model_id: i32::deserialize(&identity["model_id"])
            .map_err(|_| PlanPublishError::Conflict)?,
        model_code: identity["model_code"]
            .as_str()
            .ok_or(PlanPublishError::Conflict)?
            .into(),
        reasoning_effort: Option::deserialize(&identity["reasoning_effort"])
            .map_err(|_| PlanPublishError::Conflict)?,
        executor_profile_effort: Some("high".into()),
        request_limit: Some(
            u32::deserialize(&identity["request_limit"]).map_err(|_| PlanPublishError::Conflict)?,
        ),
        driver: WorkDriver::Internal,
    };
    let authority = authorize_work_step(tx, &claim, WorkStep::Synthesis).await?;
    if authority.requester_user_id != Some(requester)
        || authority.lease_token != stage.lease_token
        || authority.phase_inference_id != Some(stage.inference_id)
    {
        return Err(PlanPublishError::Forbidden);
    }
    Ok(ActiveSynthesis {
        lease_until: authority.lease_until,
        objective,
        attempt_count,
        chat_linked,
    })
}

/// Turn the exact, persisted final cursor reservation into a live synthesis
/// attempt and inference in the same source transaction.
pub(in crate::app::orchestration::work) async fn start_synthesis_in(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    stage: &SynthesisStage,
    encryption: Option<&Encryption>,
) -> Result<Uuid, PlanPublishError> {
    let mut savepoint = tx.begin().await?;
    let result = start_locked(store, &mut savepoint, stage, encryption).await;
    if result.is_ok() {
        savepoint.commit().await?;
    } else {
        savepoint.rollback().await?;
    }
    result
}

async fn start_locked(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    stage: &SynthesisStage,
    encryption: Option<&Encryption>,
) -> Result<Uuid, PlanPublishError> {
    stage.validate_shape()?;
    let leaf_count = stage.leaf_count() as i32;
    let parent_id = stage.publication.work_id;
    let frozen_stage = sqlx::types::Json(stage);
    sqlx::query_scalar::<_, Uuid>("SELECT id FROM public.work WHERE id=$1 FOR UPDATE")
        .bind(parent_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(PlanPublishError::Forbidden)?;
    let existing = sqlx::query_scalar::<_, Uuid>(
        "SELECT a.id FROM public.work t JOIN public.work_attempts a ON a.work_id=t.id
         WHERE t.id=$1 AND a.id=$2 AND t.lease_token=$3 AND a.lease_token=$3
           AND t.status='PLAN' AND t.plan->'cursor'=to_jsonb($6::integer) AND NOT t.paused
           AND NOT t.cancel_requested AND t.deleted_at IS NULL
           AND t.lease_expires_at>clock_timestamp() AND t.lease_owner=$4
           AND a.worker_id=$4 AND a.status='CLAIMED' AND a.phase='PLAN'
           AND t.attempt_count=a.attempt_number AND a.finished_at IS NULL
           AND t.data->'_agent_run_identity'=a.data->'agent_run'
           AND a.data->'native_plan_synthesis'=$5::jsonb",
    )
    .bind(parent_id)
    .bind(stage.attempt_id)
    .bind(stage.lease_token)
    .bind(WORKER)
    .bind(&frozen_stage)
    .bind(leaf_count)
    .fetch_optional(&mut **tx)
    .await?;
    if existing.is_some() {
        lock_active_in(tx, stage).await?;
        if leaf_count > 1 {
            verify_active_sequence_in(store, tx, stage).await?;
        }
        return Ok(store.read_in(tx, stage.inference_id).await?.id);
    }
    if leaf_count > 1
        && reserve_synthesis_in(store, tx, stage.publication)
            .await?
            .as_ref()
            != Some(stage)
    {
        return Err(PlanPublishError::Conflict);
    }
    let parent = sqlx::query_as::<_, Parent>(
        "SELECT t.agent_id,t.requester_user_id AS requester,g.user_id AS owner,t.label,t.objective,
                t.reasoning_effort_override AS reasoning_override,t.data->>'language' AS language,
                t.plan->'brief' AS brief,t.attempt_count,a.data AS archive_data
         FROM public.work t JOIN public.work_attempts a ON a.work_id=t.id
         JOIN public.agents g ON g.id=t.agent_id AND g.deleted_at IS NULL
         JOIN public.users u ON u.id=t.requester_user_id AND u.is_active
         WHERE t.id=$1 AND a.id=$2 AND t.revision=$3 AND t.status='PLAN' AND t.effort='high'
           AND t.lease_owner=$4 AND a.worker_id=$4 AND a.phase='PLAN' AND a.status='SUCCESS'
           AND a.finished_at IS NOT NULL AND t.attempt_count=a.attempt_number+
             CASE WHEN a.data->'native_plan_recovery'=t.data->'blocked_recovery' THEN 1 ELSE 0 END
           AND a.data->'native_plan_synthesis'=$5::jsonb AND t.data->'pause_reasons'=$6::jsonb
           AND t.paused AND NOT t.cancel_requested AND t.deleted_at IS NULL
           AND t.lease_token IS NULL AND t.lease_expires_at IS NULL AND t.execution_result IS NULL
           AND t.plan->'cursor'=to_jsonb($9::integer) AND jsonb_array_length(t.plan->'steps')=$9
           AND t.data->'execution_scope'=$7 AND t.cost=$8
         FOR UPDATE OF a",
    )
    .bind(parent_id)
    .bind(stage.publication.attempt_id)
    .bind(stage.parent_revision)
    .bind(WORKER)
    .bind(&frozen_stage)
    .bind(json!([HOLD]))
    .bind(&stage.execution_scope)
    .bind(stage.base_cost)
    .bind(leaf_count)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(PlanPublishError::Forbidden)?;
    let target = catalog::resolve_synthesis(
        tx,
        parent.agent_id,
        parent.requester,
        parent.reasoning_override.as_deref(),
        encryption,
    )
    .await?;
    check_capacity(tx, parent_id, parent.agent_id, parent.owner, target.parallel_work_items).await?;
    let brief = parent
        .brief
        .as_ref()
        .map(PlanBrief::deserialize)
        .transpose()
        .map_err(|_| PlanPublishError::Unsupported)?;
    let (system_prompt, prompt) = synthesis_prompts(
        &crate::app::orchestration::prompts::render(tx, parent.agent_id, "synthesis", &[crate::app::orchestration::prompts::WORK]).await?,
        &parent.language,
        parent.objective.as_deref(),
        &parent.label,
        brief.as_ref(),
        &stage.aggregate,
        false,
    );
    let claim = WorkClaim {
        work_id: parent_id,
        attempt_id: stage.attempt_id,
        run_id: stage.run_id,
        agent_id: parent.agent_id,
        model_id: target.model_id,
        model_code: target.model_code,
        reasoning_effort: target.reasoning_effort,
        executor_profile_effort: Some("high".into()),
        request_limit: Some(crate::app::inference::embedded_limit::limits(tx, false).await?.0),
        driver: WorkDriver::Internal,
    };
    let identity = json!({
        "schema_version":"galaris.agent-run-identity/v1","work_id":claim.work_id,
        "attempt_id":claim.attempt_id,"request_run_id":claim.run_id,"work_step":"synthesis",
        "synthesis_inference_id":stage.inference_id,"driver_code":claim.driver,
        "model_id":claim.model_id,"model_code":claim.model_code,
        "executor_profile_effort":claim.executor_profile_effort,"reasoning_effort":claim.reasoning_effort,
        "request_limit":claim.request_limit,"effort":"high","execution_scope":stage.execution_scope,
    });
    let number = parent
        .attempt_count
        .checked_add(1)
        .ok_or(PlanPublishError::Conflict)?;
    let mut attempt_data = json!({"agent_run":identity,"native_plan_synthesis":stage});
    if let Some((link, role_id)) = archived_chat_markers(&parent.archive_data)? {
        attempt_data["native_chat_work_link"] = link.clone();
        attempt_data["native_chat_work_role_id"] = role_id.clone();
    }
    sqlx::query(
        "INSERT INTO public.work_attempts
           (id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
         VALUES($1,$2,$3,'PLAN','CLAIMED',$4,$5,$6)",
    )
    .bind(stage.attempt_id)
    .bind(parent_id)
    .bind(number)
    .bind(WORKER)
    .bind(stage.lease_token)
    .bind(attempt_data)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE public.work SET paused=false,attempt_count=$2,lease_token=$3,
              lease_expires_at=clock_timestamp()+make_interval(secs=>$4::integer),
              data=(data-'pause_reasons')||jsonb_build_object('_agent_run_identity',$5::jsonb),
              updated_at=clock_timestamp(),revision=revision+1 WHERE id=$1",
    )
    .bind(parent_id)
    .bind(number)
    .bind(stage.lease_token)
    .bind(LEASE_SECONDS)
    .bind(&identity)
    .execute(&mut **tx)
    .await?;
    let request = InferenceRequest {
        origin: claim.origin(),
        run_id: claim.run_id,
        llm_id: claim.model_id,
        prompt,
        system_prompt,
        history: Vec::new(),
        parameters: ModelParameters {
            temperature: Some(0.2),
            additional: claim
                .reasoning_effort
                .iter()
                .map(|effort| ("reasoning_effort".into(), json!(effort)))
                .collect(),
            ..ModelParameters::default()
        },
        output: Output::Text,
        purpose: PURPOSE.into(),
        deadline_seconds: target.deadline_seconds,
    };
    execution::submit_synthesis_in(
        store,
        tx,
        stage.inference_id,
        &request,
        &claim,
        stage.lease_token,
    )
    .await?;
    Ok(stage.inference_id)
}
