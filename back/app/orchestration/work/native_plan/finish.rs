//! Publish the outcome of an exact reserved, source-owned synthesis.

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{Acquire, Postgres, Transaction};

use super::{
    PlanPublishError, Uuid, WORKER,
    advance::{SynthesisStage, reserve_synthesis_in, verify_active_sequence_in},
    synthesis::{ActiveSynthesis, archived_chat_markers, lock_active_in},
};
use crate::app::{
    inference::contracts::AIResult,
    inference::store::{InferenceState, InferenceStore},
    orchestration::work::execution,
};

const FINAL_RECEIPT: &str = "native_plan_synthesis_result";

#[cfg(test)]
#[path = "../../tests/work/native_plan/finish/mod.rs"]
pub(super) mod tests;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::app::orchestration::work) enum ParentSettlement {
    Pending,
    Completed,
    Interrupted,
}

/// Observe the terminal inference and close the parent and its attempt in the
/// same transaction. The caller handles source cancellation and expired leases.
pub(in crate::app::orchestration::work) async fn finish_parent_in(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    stage: &SynthesisStage,
) -> Result<ParentSettlement, PlanPublishError> {
    let mut savepoint = tx.begin().await?;
    let result = finish_locked(store, &mut savepoint, stage).await;
    if result.is_ok() {
        savepoint.commit().await?;
    } else {
        savepoint.rollback().await?;
    }
    result
}

async fn finish_locked(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    stage: &SynthesisStage,
) -> Result<ParentSettlement, PlanPublishError> {
    let active = match lock_active_in(tx, stage).await {
        Ok(active) => active,
        Err(PlanPublishError::Forbidden) => {
            let completed = sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT FROM public.work t
                   JOIN public.work_attempts a ON a.work_id=t.id AND a.attempt_number=t.attempt_count
                   WHERE t.id=$1 AND a.id=$2 AND a.lease_token=$3 AND a.worker_id=$4
                     AND a.status='SUCCESS' AND a.phase='PLAN' AND a.finished_at IS NOT NULL
                     AND a.data->'native_plan_synthesis'=$5
                     AND a.data->$6->'inference_id'=to_jsonb($7::uuid)
                     AND a.data->$6->'run_id'=to_jsonb($8::uuid)
                     AND a.data->$6->>'status' IN ('completed','failed')
                     AND t.status='SUCCESS' AND t.execution_result IS NOT NULL
                     AND t.deleted_at IS NULL AND t.lease_token IS NULL)",
            )
            .bind(stage.publication.work_id)
            .bind(stage.attempt_id)
            .bind(stage.lease_token)
            .bind(WORKER)
            .bind(sqlx::types::Json(stage))
            .bind(FINAL_RECEIPT)
            .bind(stage.inference_id)
            .bind(stage.run_id)
            .fetch_one(&mut **tx)
            .await?;
            if completed {
                return Ok(ParentSettlement::Completed);
            }
            return Err(PlanPublishError::Forbidden);
        }
        Err(error) => return Err(error),
    };
    let Some((_, _, state, _)) = store
        .terminal_before_in(tx, stage.inference_id, active.lease_until)
        .await?
    else {
        return Ok(ParentSettlement::Pending);
    };
    if matches!(state, InferenceState::Stopped | InferenceState::Interrupted) {
        return Ok(ParentSettlement::Interrupted);
    }
    verify_active_sequence_in(store, tx, stage).await?;
    let result = execution::record_outcome(store, tx, stage.inference_id, stage.lease_token)
        .await?
        .ok_or(PlanPublishError::Conflict)?;
    let projection = result_projection(stage, &active.objective, state, result)?;
    persist_result(tx, stage, active, state, projection).await?;
    Ok(ParentSettlement::Completed)
}

/// A permanent synthesis preparation failure still leaves the parked plan's
/// exact text result usable. No Work execution lease or model call was opened.
pub(in crate::app::orchestration::work) async fn fallback_before_synthesis_in(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    stage: &SynthesisStage,
) -> Result<ParentSettlement, PlanPublishError> {
    let mut savepoint = tx.begin().await?;
    let result = fallback_locked(store, &mut savepoint, stage).await;
    if result.is_ok() {
        savepoint.commit().await?;
    } else {
        savepoint.rollback().await?;
    }
    result
}

async fn fallback_locked(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    stage: &SynthesisStage,
) -> Result<ParentSettlement, PlanPublishError> {
    let receipt = json!({"kind":"preflight_fallback","reservation":stage.run_id,"child_cost":stage.child_cost()});
    match reserve_synthesis_in(store, tx, stage.publication).await {
        Ok(Some(verified)) if verified == *stage => {}
        Err(PlanPublishError::Forbidden) => {
            let completed = sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT FROM public.work t
                   JOIN public.work_attempts a ON a.work_id=t.id AND a.attempt_number=t.attempt_count
                   WHERE t.id=$1 AND a.id=$2 AND a.lease_token=$3 AND a.worker_id=$4
                     AND a.status='SUCCESS' AND a.phase='PLAN' AND a.finished_at IS NOT NULL
                     AND a.data->'native_plan_synthesis'=$5 AND a.data->$6=$7
                     AND t.status='SUCCESS' AND t.execution_result IS NOT NULL
                     AND t.deleted_at IS NULL AND t.lease_token IS NULL)",
            )
            .bind(stage.publication.work_id)
            .bind(stage.publication.attempt_id)
            .bind(stage.publication.lease_token)
            .bind(WORKER)
            .bind(sqlx::types::Json(stage))
            .bind(FINAL_RECEIPT)
            .bind(&receipt)
            .fetch_one(&mut **tx)
            .await?;
            if completed {
                return Ok(ParentSettlement::Completed);
            }
            return Err(PlanPublishError::Forbidden);
        }
        Err(error) => return Err(error),
        _ => return Err(PlanPublishError::Conflict),
    }
    let (objective, attempt_count, archive): (String, i32, Value) = sqlx::query_as(
        "SELECT COALESCE(t.objective,''),t.attempt_count,a.data FROM public.work t
         JOIN public.agents g ON g.id=t.agent_id AND g.deleted_at IS NULL
         JOIN public.users u ON u.id=t.requester_user_id AND u.is_active
         JOIN public.work_attempts a ON a.work_id=t.id AND a.id=$4 AND a.attempt_number=t.attempt_count
         WHERE t.id=$1 AND NOT EXISTS (SELECT FROM public.work_attempts WHERE id=$2)
           AND NOT EXISTS (SELECT FROM public.llm_inferences WHERE id=$3)
         FOR SHARE OF g,u",
    )
    .bind(stage.publication.work_id)
    .bind(stage.attempt_id)
    .bind(stage.inference_id)
    .bind(stage.publication.attempt_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(PlanPublishError::Forbidden)?;
    let projection = result_projection_from_text(stage, &objective, stage.aggregate.clone(), 0.0)?;
    let fence = ParentFence {
        revision: stage.parent_revision,
        attempt_count,
        lease_until: None,
        retain_owner: archived_chat_markers(&archive)?.is_some(),
    };
    publish_projection(tx, stage, fence, &projection).await?;
    let closed = sqlx::query(
        "UPDATE public.work_attempts SET data=data || jsonb_build_object($2::text,$3::jsonb)
         WHERE id=$1 AND status='SUCCESS' AND finished_at IS NOT NULL AND NOT (data ? $2)",
    )
    .bind(stage.publication.attempt_id)
    .bind(FINAL_RECEIPT)
    .bind(receipt)
    .execute(&mut **tx)
    .await?;
    if closed.rows_affected() != 1 {
        return Err(PlanPublishError::Conflict);
    }
    Ok(ParentSettlement::Completed)
}

struct Projection {
    execution_result: Value,
    feedback: Option<String>,
    attempt_cost: f64,
    total_cost: f64,
}

fn result_projection(
    stage: &SynthesisStage,
    original_objective: &str,
    state: InferenceState,
    outcome: AIResult,
) -> Result<Projection, PlanPublishError> {
    if outcome.structured_output.is_some() || !outcome.tools_used.is_empty() {
        return Err(PlanPublishError::Conflict);
    }
    let (result, synthesis_cost) = match state {
        InferenceState::Completed if outcome.success => (outcome.result, outcome.cost),
        // The rejected run remains in the physical journal. Python keeps the
        // paid rejected amount out of the parent Work's successful result.
        InferenceState::Failed if !outcome.success => (stage.aggregate.clone(), 0.0),
        _ => return Err(PlanPublishError::Conflict),
    };
    result_projection_from_text(stage, original_objective, result, synthesis_cost)
}

fn result_projection_from_text(
    stage: &SynthesisStage,
    original_objective: &str,
    result: String,
    synthesis_cost: f64,
) -> Result<Projection, PlanPublishError> {
    let attempt_cost = stage.child_cost() + synthesis_cost;
    let total_cost = stage.base_cost + attempt_cost;
    if !total_cost.is_finite()
        || synthesis_cost < 0.0
        || stage.child_cost() < 0.0
        || stage.base_cost < 0.0
    {
        return Err(PlanPublishError::Conflict);
    }
    let result = match &stage.warning {
        Some(warning) => format!("{warning}\n\n{result}"),
        None => result,
    };
    let feedback = (!result.is_empty()).then(|| result.clone());
    let normalized = AIResult {
        prompt: original_objective.into(),
        system_prompt: String::new(),
        messages: Vec::new(),
        execution_time: 0.0,
        result,
        structured_output: None,
        cost: attempt_cost,
        usage: Default::default(),
        tools_used: Vec::new(),
        metadata: serde_json::Map::from_iter([("child_work_ids".into(), json!(stage.child_ids()))]),
        success: true,
    };
    let mut execution_result =
        serde_json::to_value(normalized).map_err(|_| PlanPublishError::Conflict)?;
    execution_result["schema_version"] = json!("galaris.execution-result/v1");
    if let Some(warning) = &stage.warning {
        execution_result["metadata"]["warnings"] = json!([warning]);
    }
    execution_result["failure"] = Value::Null;
    execution_result["disposition"] = json!("completed");
    execution_result["authorization_requests"] = json!([]);
    Ok(Projection {
        execution_result,
        feedback,
        attempt_cost,
        total_cost,
    })
}

struct ParentFence {
    revision: i32,
    attempt_count: i32,
    lease_until: Option<DateTime<Utc>>,
    retain_owner: bool,
}

async fn persist_result(
    tx: &mut Transaction<'_, Postgres>,
    stage: &SynthesisStage,
    active: ActiveSynthesis,
    state: InferenceState,
    mut projection: Projection,
) -> Result<(), PlanPublishError> {
    if state == InferenceState::Completed {
        crate::app::orchestration::work::result_content::compact(
            tx, stage.publication.work_id, stage.inference_id, &mut projection.execution_result,
        ).await?;
    }
    let fence = ParentFence {
        revision: stage
            .parent_revision
            .checked_add(1)
            .ok_or(PlanPublishError::Conflict)?,
        attempt_count: active.attempt_count,
        lease_until: Some(active.lease_until),
        retain_owner: active.chat_linked,
    };
    publish_projection(tx, stage, fence, &projection).await?;
    let receipt = json!({
        "inference_id":stage.inference_id,"run_id":stage.run_id,"status":state,
    });
    let closed = sqlx::query(
        "UPDATE public.work_attempts SET status='SUCCESS',finished_at=clock_timestamp(),
               cost=$6,error=NULL,retryable=false,data=data || jsonb_build_object($7::text,$8::jsonb)
         WHERE id=$1 AND work_id=$2 AND lease_token=$3 AND worker_id=$4 AND attempt_number=$5
           AND status='CLAIMED' AND phase='PLAN' AND finished_at IS NULL AND NOT (data ? $7)",
    )
    .bind(stage.attempt_id)
    .bind(stage.publication.work_id)
    .bind(stage.lease_token)
    .bind(WORKER)
    .bind(active.attempt_count)
    .bind(projection.attempt_cost)
    .bind(FINAL_RECEIPT)
    .bind(receipt)
    .execute(&mut **tx)
    .await?;
    if closed.rows_affected() != 1 {
        return Err(PlanPublishError::Conflict);
    }
    Ok(())
}

async fn publish_projection(
    tx: &mut Transaction<'_, Postgres>,
    stage: &SynthesisStage,
    fence: ParentFence,
    projection: &Projection,
) -> Result<(), PlanPublishError> {
    let lease_token: Option<Uuid> = fence.lease_until.map(|_| stage.lease_token);
    let written = sqlx::query(
        "UPDATE public.work SET status='SUCCESS',execution_result=$5,feedback=$6,cost=$7,
               plan=plan || jsonb_build_object('accounted_child_cost',$8::double precision),
               data=data-'_agent_run_identity'-'pause_reasons'-'objective_blocker',
               paused=false,last_error=NULL,lease_owner=CASE WHEN $14 THEN lease_owner END,
               lease_token=NULL,lease_expires_at=NULL,
               cancel_requested=false,next_attempt_at=NULL,consecutive_failures=0,
               updated_at=clock_timestamp(),revision=revision+1
         WHERE id=$1 AND lease_token IS NOT DISTINCT FROM $2 AND lease_owner=$3
           AND revision=$4 AND status='PLAN' AND cost=$12
           AND plan->'cursor'=to_jsonb($13::integer) AND plan->'accounted_child_cost' IS NULL
           AND paused=$11 AND NOT cancel_requested AND deleted_at IS NULL
           AND attempt_count=$9 AND lease_expires_at IS NOT DISTINCT FROM $10
           AND ($10::timestamptz IS NULL OR lease_expires_at>clock_timestamp())",
    )
    .bind(stage.publication.work_id)
    .bind(lease_token)
    .bind(WORKER)
    .bind(fence.revision)
    .bind(&projection.execution_result)
    .bind(&projection.feedback)
    .bind(projection.total_cost)
    .bind(stage.child_cost())
    .bind(fence.attempt_count)
    .bind(fence.lease_until)
    .bind(lease_token.is_none())
    .bind(stage.base_cost)
    .bind(stage.leaf_count() as i32)
    .bind(fence.retain_owner)
    .execute(&mut **tx)
    .await?;
    if written.rows_affected() != 1 {
        return Err(PlanPublishError::Forbidden);
    }
    crate::app::work::control::publish(tx, stage.publication.work_id).await?;
    Ok(())
}
