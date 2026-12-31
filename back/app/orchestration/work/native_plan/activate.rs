use crate::app::orchestration::work::inference::WorkDriver;
use crate::{
    app::orchestration::work::native_text::{self, PlannedLeaf},
    core::crypto::Encryption,
};

#[cfg(test)]
use super::{Acquire, PlanningEvidence, progress::verified_parked_in};
use super::{
    FromRow, InferenceStore, PlanPublishError, Postgres, Transaction, Uuid, Value, WORKER,
    context::leaf_context, json, progress::VerifiedParked,
};

#[derive(FromRow)]
struct Leaf {
    label: String,
    objective: String,
    data: Value,
    ready: bool,
}

/// Activate only the first leaf of this exact parked publication. Duplicate
/// reservations observe the existing execution under the same parent proof.
#[cfg(test)]
pub(in crate::app::orchestration::work) async fn reserve_first_in(
    store: &InferenceStore,
    transaction: &mut Transaction<'_, Postgres>,
    evidence: PlanningEvidence,
    encryption: Option<&Encryption>,
) -> Result<Uuid, PlanPublishError> {
    reserve_in(store, transaction, evidence, encryption, true).await
}

/// Activate the leaf named by the durable cursor and its verified prior reports.
#[cfg(test)]
pub(in crate::app::orchestration::work) async fn reserve_current_in(
    store: &InferenceStore,
    transaction: &mut Transaction<'_, Postgres>,
    evidence: PlanningEvidence,
    encryption: Option<&Encryption>,
) -> Result<Uuid, PlanPublishError> {
    reserve_in(store, transaction, evidence, encryption, false).await
}

#[cfg(test)]
async fn reserve_in(
    store: &InferenceStore,
    transaction: &mut Transaction<'_, Postgres>,
    evidence: PlanningEvidence,
    encryption: Option<&Encryption>,
    first_only: bool,
) -> Result<Uuid, PlanPublishError> {
    let mut savepoint = transaction.begin().await?;
    let result = async {
        let parked = verified_parked_in(store, &mut savepoint, evidence).await?;
        if first_only && parked.cursor != 0 {
            return Err(PlanPublishError::Forbidden);
        }
        // These fixtures exercise recovery of the previous internal text
        // driver. HTTP tests reserve new leaves through reserve_verified_in.
        reserve_with_driver(store, &mut savepoint, &parked, encryption, WorkDriver::Internal).await
    }
    .await;
    if result.is_ok() {
        savepoint.commit().await?;
    } else {
        savepoint.rollback().await?;
    }
    result
}

/// Reuse the root locks and exact prefix already verified by reconciliation.
pub(super) async fn reserve_verified_in(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    parked: &VerifiedParked,
    encryption: Option<&Encryption>,
) -> Result<Uuid, PlanPublishError> {
    reserve_with_driver(store, tx, parked, encryption, WorkDriver::ClaudeEmbedded).await
}

async fn reserve_with_driver(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    parked: &VerifiedParked,
    encryption: Option<&Encryption>,
    driver: WorkDriver,
) -> Result<Uuid, PlanPublishError> {
    let VerifiedParked {
        source,
        publication,
        plan,
        cursor,
        completed,
        closing,
    } = parked;
    let cursor = *cursor;
    let evidence = publication.evidence;
    let current = *publication
        .children
        .get(cursor)
        .ok_or(PlanPublishError::Conflict)?;
    let expected = plan.leaves.get(cursor).ok_or(PlanPublishError::Conflict)?;
    let ordinal = i32::try_from(cursor).map_err(|_| PlanPublishError::Unsupported)?;
    let scope = &source.data["execution_scope"];
    let admission = super::retry::admission(source, publication, cursor)?;
    let leaf = sqlx::query_as::<_, Leaf>(
        "SELECT label,objective,data,(
              status='DISPATCH' AND paused AND data->'pause_reasons'='[\"plan\"]'::jsonb
              AND lease_owner=$7 AND lease_token IS NULL AND lease_expires_at IS NULL
              AND attempt_count=$11 AND next_attempt_at IS NULL AND cost=$12 AND NOT ai
              AND NOT auto_approve AND consecutive_failures=0 AND dispatch_result IS NULL
              AND execution_result IS NULL AND last_error IS NULL
              AND forced_route IS NULL AND forced_effort IS NULL
              AND reasoning_effort_override IS NULL AND data->'_agent_run_identity' IS NULL
              AND NOT (data ?| ARRAY['plan_root_steps','plan_path','plan_context','plan_mission','plan_results'])
              AND (($11=0 AND $13::uuid IS NULL) OR EXISTS (
                    SELECT FROM public.work_attempts a WHERE a.work_id=work.id AND a.attempt_number=$11
                      AND a.id=$13 AND a.status IN ('ERROR','SUCCESS') AND a.finished_at IS NOT NULL
                      AND a.phase='DISPATCH' AND a.worker_id=$7))
              AND NOT EXISTS (SELECT FROM public.work_attempts a WHERE a.work_id=work.id
                   AND (a.attempt_number>$11 OR a.finished_at IS NULL))
              AND NOT EXISTS (SELECT FROM public.work_amendments m WHERE m.work_id=work.id)
         ) AS ready
         FROM public.work WHERE id=$1 AND parent_id=$2 AND requester_user_id=$3 AND agent_id=$4
           AND deleted_at IS NULL AND NOT cancel_requested AND plan IS NULL AND messages IS NULL
           AND data->'execution_scope'=$5 AND data->>'language'=$6
           AND data->'plan_step'=to_jsonb($8::integer)
           AND data @> '{\"plan_depth\":1}'::jsonb
           AND data->'organization'=$9 AND effort=$10 AND objective_media_type='text/html' AND objective IS NOT NULL
           AND source_work_id IS NULL AND goal_id IS NULL
           AND (topic_id IS NULL OR topic_id=(SELECT root.topic_id FROM public.work root WHERE root.id=$2))
           AND requester_agent_id IS NULL AND contact_memory_item_id IS NULL
           AND messenger_connection_id IS NULL AND messenger_message_id IS NULL
           AND message_platform IS NULL AND message_group_id IS NULL
           AND NOT EXISTS (SELECT FROM public.work nested
                           WHERE (nested.parent_id=work.id OR nested.source_work_id=work.id)
                           AND NOT COALESCE(NOT nested.ai AND nested.parent_id=nested.source_work_id
                               AND NOT nested.data ? 'plan_step' AND nested.data#>>'{awaiting_reply,kind}'='process',false))",
    )
    .bind(current)
    .bind(evidence.work_id)
    .bind(source.requester)
    .bind(source.agent_id)
    .bind(scope)
    .bind(source.data["language"].as_str())
    .bind(WORKER)
    .bind(ordinal)
    .bind(json!(expected.organization))
    .bind(native_text::effort_code(expected.effort))
    .bind(admission.number - 1)
    .bind(admission.base)
    .bind(admission.previous)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(PlanPublishError::Forbidden)?;
    if leaf.label != expected.label
        || !super::validate::policy_matches(&leaf.data, expected)
        || leaf.data["tool_catalog_version"] != plan.plan["tool_catalog_version"]
        || leaf
            .data
            .get("plan_tools")
            .cloned()
            .unwrap_or_else(|| json!([]))
            != json!(expected.tools)
        || leaf.objective != expected.objective
        || leaf.data["_original_demand"] != expected.objective
    {
        return Err(PlanPublishError::Forbidden);
    }
    let mut parent_proof = json!(evidence);
    parent_proof["plan_step"] = json!(cursor);
    parent_proof["parent_revision"] = json!(source.revision);
    if let Some(inference_id) =
        native_text::previous_planned_leaf(tx, current, &parent_proof).await?
    {
        return Ok(inference_id);
    }
    if !leaf.ready {
        return Err(PlanPublishError::Forbidden);
    }
    let language = leaf.data["language"]
        .as_str()
        .filter(|language| matches!(*language, "en" | "fr" | "zh"))
        .ok_or(PlanPublishError::Unsupported)?;
    let objective = native_text::plain_objective(&leaf.objective, "text/html")
        .ok_or(PlanPublishError::Unsupported)?;
    let default_language = if language == "zh" && cursor > 0 {
        crate::core::params::stored_value_in(&mut **tx, "DEFAULT_LANGUAGE")
            .await?
            .unwrap_or_else(|| "en".into())
    } else {
        "en".into()
    };
    let mut context = leaf_context(
        &plan.plan,
        cursor,
        completed,
        closing,
        language,
        &default_language,
        &crate::app::orchestration::prompts::render(tx, source.agent_id, "step", &[crate::app::orchestration::prompts::WORK]).await?,
    )?;
    super::collection::append_context(
        &mut context.plan_context,
        &plan.plan,
        evidence.work_id,
        cursor,
    )?;
    let mut metadata = json!({
        "plan_tools": expected.tools,
        "plan_root_steps":if plan.plan.get("collection").is_some() || plan.plan.get("collection_series").is_some(){json!([expected])}
            else{plan.plan.get("step_tree").unwrap_or(&plan.plan["steps"]).clone()},
        "plan_path":plan.plan.get("leaf_paths").map_or_else(||json!([cursor]),|paths| paths[cursor].clone()),
        "plan_context":context.plan_context,
        "execution_scope":scope,
    });
    if !context.mission.is_empty() {
        metadata["plan_mission"] = json!(context.mission);
    }
    if !context.results.is_empty() {
        metadata["plan_results"] = json!(context.results);
    }
    native_text::reserve_planned_leaf_in(
        store,
        tx,
        PlannedLeaf {
            driver,
            number: admission.number,
            base_cost: admission.base,
            id: current,
            tracked: expected.organization == crate::app::dispatch::plan::StepOrganization::Tracked,
            effort: expected.effort,
            agent_id: source.agent_id,
            owner: source.owner,
            requester: source.requester,
            objective,
            language,
            parent_proof: &parent_proof,
            metadata,
        },
        encryption,
    )
    .await
    .map_err(PlanPublishError::from)
}
