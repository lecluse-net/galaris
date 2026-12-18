use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Acquire, FromRow, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        harness::contracts::{InferenceRequest, ModelParameters},
        llm::store::InferenceStore,
        work::{
            execution,
            inference::{
                WorkClaim, WorkDriver, WorkStep, authorize_work_step, valid_chat_work_source_in,
            },
            native_text::{
                WORKER, catalog, chat_admission::verified_plan_objective_in, plain_objective,
                text_metadata,
            },
        },
    },
    core::params::crypto::Encryption,
};

use super::{
    PURPOSE, PlanPublishError, PlanningEvidence, REQUEST_LIMIT,
    planner_prompt::{PlannerPrompt, planner_prompts},
    planning_output, text_result_contract,
    validate::validate_scope,
};

#[derive(Clone, Copy)]
pub(in crate::app::work) struct PlanningLease {
    pub work_id: Uuid,
    pub attempt_id: Uuid,
    pub lease_token: Uuid,
}

#[derive(FromRow)]
struct PendingPlan {
    related: Option<Value>,
    agent_id: i32,
    requester: i32,
    label: String,
    objective: String,
    media_type: String,
    reasoning_override: Option<String>,
    data: Value,
    attempt_identity: Option<Value>,
    chat_linked: bool,
}

/// Verify how a locked PLAN attempt was selected. A forced decision has no
/// dispatch inference. An inferred decision must match its archived receipt.
pub(in crate::app::work) async fn valid_dispatch_source_in(
    tx: &mut Transaction<'_, Postgres>,
    work_id: Uuid,
    attempt_id: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
            SELECT FROM public.work t JOIN public.work_attempts a ON a.work_id=t.id
            JOIN public.work_attempts dispatch ON dispatch.work_id=t.id
                AND dispatch.attempt_number=a.attempt_number-CASE WHEN a.data ? 'native_planner_resume' THEN 2 ELSE 1 END
            WHERE t.id=$1 AND a.id=$2
              AND dispatch.worker_id=$3 AND dispatch.phase='CREATE'
              AND (NOT (a.data ? 'native_planner_resume') OR (a.phase='PLAN' AND a.attempt_number=3
                  AND t.data->'native_planner_resume'=a.data->'native_planner_resume' AND EXISTS (
                    SELECT FROM public.work_attempts earlier JOIN public.messenger_interactions i
                    ON earlier.data->'native_planner_question'=to_jsonb(i.id)
                    WHERE earlier.work_id=t.id AND earlier.attempt_number=2 AND earlier.worker_id=$3
                      AND earlier.phase='PLAN' AND earlier.status='SUCCESS' AND earlier.finished_at IS NOT NULL
                      AND to_jsonb(earlier.id)=a.data->'native_planner_resume'
                      AND earlier.data->'native_chat_work_link'=a.data->'native_chat_work_link'
                      AND earlier.data->'native_chat_work_role_id'=a.data->'native_chat_work_role_id'
                      AND earlier.data#>ARRAY['agent_inference_receipts',earlier.data#>>'{agent_run,planning_inference_id}','status']='"completed"'::jsonb
                      AND i.metadata->'work_id'=to_jsonb(t.id) AND i.status IN ('RESOLVED','EXPIRED')
                      AND i.metadata->'native_dispatch_attempt'=to_jsonb(earlier.id)
                      AND t.data#>'{clarifications,0,interaction_id}'=to_jsonb(i.id)
                      AND ((i.status='RESOLVED' AND t.data#>'{clarifications,0,message_id}'=i.resolution->'message_id'
                            AND t.data#>>'{clarifications,0,answer}'=btrim(i.resolution->>'text'))
                           OR (i.status='EXPIRED' AND t.data#>'{clarifications,0,answer}'='null'::jsonb))
                  )))
              AND dispatch.status='SUCCESS' AND dispatch.finished_at IS NOT NULL
              AND t.dispatch_result @> '{"success":true,"driver_code":"internal",
                    "decision":{"route":"PLAN","effort":"high"}}'::jsonb
              AND (t.dispatch_result#>>'{decision,organization}'='direct' OR (t.forced_route IS NULL
                    AND t.data->>'organization'='tracked' AND t.dispatch_result#>>'{decision,organization}'='tracked'))
              AND t.dispatch_result#>'{decision,clarification_questions}'='[]'::jsonb
              AND ((dispatch.attempt_number=1 AND t.forced_route='PLAN'
                    AND (t.forced_effort IS NULL OR t.forced_effort='high')
                    AND a.data->'native_plan_forced'='true'::jsonb
                    AND a.data->'native_plan_workflow'='true'::jsonb
                    AND dispatch.data->'native_plan_forced'='true'::jsonb
                    AND NOT (dispatch.data ?| ARRAY['agent_run','native_text'])
                    AND NOT dispatch.retryable AND dispatch.cost=0
                    AND t.dispatch_result->'cost'='0'::jsonb
                    AND t.dispatch_result->'decision_inference'='null'::jsonb)
                   OR (NOT COALESCE(a.data ? 'native_plan_forced',false)
                       AND t.forced_route IS NULL AND (t.forced_effort IS NULL OR t.forced_effort='high')
                       AND NOT COALESCE(dispatch.data ? 'native_plan_forced',false)
                       AND dispatch.data#>>'{agent_run,work_step}'='dispatch'
                       AND t.dispatch_result#>'{decision_inference,inference_id}'=dispatch.data#>'{native_text,inference_id}'
                       AND t.dispatch_result#>'{decision_inference,run_id}'=dispatch.data#>'{agent_run,request_run_id}'))
            FOR SHARE OF dispatch
        )"#,
    )
    .bind(work_id)
    .bind(attempt_id)
    .bind(WORKER)
    .fetch_one(&mut **tx)
    .await
}

/// Bind planner inference to the Work's already held PLAN lease. The caller
/// owns the transition to PLAN, lease renewal and settlement.
pub(in crate::app::work) async fn reserve_planning_in(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    lease: PlanningLease,
    encryption: Option<&Encryption>,
) -> Result<PlanningEvidence, PlanPublishError> {
    let mut savepoint = tx.begin().await?;
    let result = reserve_locked(store, &mut savepoint, lease, encryption).await;
    if result.is_ok() {
        savepoint.commit().await?;
    } else {
        savepoint.rollback().await?;
    }
    result
}

async fn reserve_locked(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    lease: PlanningLease,
    encryption: Option<&Encryption>,
) -> Result<PlanningEvidence, PlanPublishError> {
    let pending = sqlx::query_as::<_, PendingPlan>(
        "SELECT t.agent_id,t.requester_user_id AS requester,t.label,t.objective,t.dispatch_result->'related' AS related,
                t.objective_media_type AS media_type,t.reasoning_effort_override AS reasoning_override,
                t.data,a.data->'agent_run' AS attempt_identity,
                COALESCE(a.data ?| ARRAY['native_chat_work_link','native_chat_work_role_id'],false) AS chat_linked
         FROM public.work t JOIN public.work_attempts a ON a.work_id=t.id
         JOIN public.agents g ON g.id=t.agent_id AND g.deleted_at IS NULL
         JOIN public.users u ON u.id=t.requester_user_id AND u.is_active
         WHERE t.id=$1 AND a.id=$2 AND a.lease_token=$3 AND t.lease_token=$3
           AND a.worker_id=$4 AND t.lease_owner=$4 AND t.lease_expires_at>clock_timestamp()
           AND t.status='PLAN' AND t.effort='high' AND t.plan IS NULL AND t.execution_result IS NULL
           AND NOT t.paused AND NOT t.cancel_requested AND t.deleted_at IS NULL
           AND a.phase='PLAN' AND a.status='CLAIMED' AND a.finished_at IS NULL
           AND a.attempt_number=t.attempt_count AND NOT EXISTS (
               SELECT FROM public.work_attempts newer WHERE newer.work_id=t.id
               AND newer.attempt_number>a.attempt_number)
           AND t.objective IS NOT NULL AND t.data IS NOT NULL
           AND t.parent_id IS NULL AND t.goal_id IS NULL
           AND (t.source_work_id IS NULL OR (t.data->'_replacement'->>'state'='confirmed'
             AND EXISTS (SELECT FROM public.conversation_work_links replacement
               WHERE replacement.work_id=t.id AND starts_with(replacement.action_key,'replace:')
               AND t.data->'_replacement'->>'action_key'=replacement.action_key)))
           AND ((t.topic_id IS NULL AND t.contact_memory_item_id IS NULL) OR a.data ? 'native_chat_work_link') AND t.requester_agent_id IS NULL
           AND ((t.ai AND t.message_platform='openai' AND t.data ? 'native_openai')
                OR (NOT t.ai AND t.messages IS NULL AND
                ((COALESCE(a.data ?| ARRAY['native_chat_work_link','native_chat_work_role_id'],false))
                OR (t.messenger_connection_id IS NULL AND t.messenger_message_id IS NULL
                    AND t.message_platform IS NULL AND t.message_group_id IS NULL
                    AND t.data->>'origin' IS DISTINCT FROM 'conversation'
                    AND NOT EXISTS (SELECT FROM public.conversation_work_links l WHERE l.work_id=t.id))))) AND NOT t.auto_approve
         FOR UPDATE OF t,a",
    )
    .bind(lease.work_id)
    .bind(lease.attempt_id)
    .bind(lease.lease_token)
    .bind(WORKER)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(PlanPublishError::Forbidden)?;
    if !valid_dispatch_source_in(tx, lease.work_id, lease.attempt_id).await?
        || pending.chat_linked
            && !valid_chat_work_source_in(tx, lease.work_id, lease.attempt_id).await?
    {
        return Err(PlanPublishError::Forbidden);
    }

    if let Some(identity) = &pending.attempt_identity {
        if pending.data["_agent_run_identity"] != *identity {
            return Err(PlanPublishError::Conflict);
        }
        return replay(store, tx, lease, identity, pending.agent_id).await;
    }
    let planning_objective = if pending.chat_linked {
        verified_plan_objective_in(
            tx,
            lease.work_id,
            lease.attempt_id,
            &pending.objective,
            &pending.data,
        )
        .await?
    } else {
        // A model-routed root already has its validated organization. This is
        // dispatch evidence, not a field accepted on an unstarted Work draft.
        let mut draft = pending.data.clone();
        if let Some(organization) = draft.as_object_mut().and_then(|d| d.remove("organization"))
            && !matches!(organization.as_str(), Some("direct" | "tracked"))
        {
            return Err(PlanPublishError::Unsupported);
        }
        let api = draft.get("native_openai").is_some();
        if api {
            super::super::native_text::openai::remove_metadata(&mut draft);
        }
        if !text_metadata(&draft)
            || plain_objective(&pending.objective, &pending.media_type).is_none()
        {
            return Err(PlanPublishError::Unsupported);
        }
        if api {
            super::super::native_text::openai::context(tx, lease.work_id, pending.objective.clone())
                .await?
        } else {
            pending.objective.clone()
        }
    };
    if !has_text_result_contract(&planning_objective) {
        return Err(PlanPublishError::Unsupported);
    }
    let scope = &pending.data["execution_scope"];
    validate_scope(lease.work_id, scope)?;
    let language = pending.data["language"]
        .as_str()
        .filter(|language| matches!(*language, "en" | "fr" | "zh"))
        .ok_or(PlanPublishError::Unsupported)?;
    let target = catalog::resolve_planner(
        tx,
        pending.agent_id,
        pending.requester,
        pending.reasoning_override.as_deref(),
        encryption,
    )
    .await?;
    let editable = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name='ai.planner-system-prompt' FOR SHARE",
    )
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    let base = editable
        .as_deref()
        .map(str::trim)
        .filter(|base| !base.is_empty())
        .unwrap_or(include_str!("planner-default.md"));
    let (prompt, mut system_prompt) = planner_prompts(PlannerPrompt {
        label: &pending.label,
        objective: &planning_objective,
        language,
        scope,
        limits: target.limits,
        base,
    })?;
    let catalogue = crate::app::mcp::native::plan_catalogue(tx, pending.agent_id).await?;
    crate::app::work::native_text::context::append_live(
        tx, pending.agent_id, pending.requester, lease.work_id, &planning_objective,
        pending.related.as_ref(), &mut system_prompt,
    ).await?;
    if !catalogue.is_empty() {
        let names = catalogue
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        system_prompt.push_str(&format!(
            "\n\nAvailable tools: {names}. Select only the exact names needed in each leaf's tools array. Leave tools empty on groups. Access is checked again on execution. Reserve file_create exclusively for inventory_tools on a collection."
        ));
    }
    if pending.chat_linked {
        system_prompt.push_str(if pending.data.get("clarifications").is_some() {
            "\n\nThe requester has already been asked for clarification. Produce the plan now using the recorded answers. If an answer is missing, state assumptions in the brief's constraints. Do not ask again or infer permission."
        } else {
            "\n\nIf essential information cannot be inferred from the conversation, ask up to three concise questions in clarification_questions and leave brief and steps empty. Ask only when needed to proceed."
        });
    }
    let evidence = PlanningEvidence {
        work_id: lease.work_id,
        attempt_id: lease.attempt_id,
        lease_token: lease.lease_token,
        run_id: Uuid::new_v4(),
        inference_id: Uuid::new_v4(),
    };
    let claim = WorkClaim {
        work_id: evidence.work_id,
        attempt_id: evidence.attempt_id,
        run_id: evidence.run_id,
        agent_id: pending.agent_id,
        model_id: target.model_id,
        model_code: target.model_code,
        reasoning_effort: target.reasoning_effort,
        executor_profile_effort: Some("high".into()),
        request_limit: Some(REQUEST_LIMIT),
        driver: WorkDriver::Internal,
    };
    let identity = json!({
        "schema_version":"galaris.agent-run-identity/v1",
        "work_id":claim.work_id,
        "attempt_id":claim.attempt_id,
        "request_run_id":claim.run_id,
        "work_step":"planning",
        "planning_inference_id":evidence.inference_id,
        "driver_code":claim.driver,
        "model_id":claim.model_id,
        "model_code":claim.model_code,
        "executor_profile_effort":claim.executor_profile_effort,
        "reasoning_effort":claim.reasoning_effort,
        "request_limit":claim.request_limit,
        "effort":"high",
        "planning_limits": {"max_depth":target.limits.max_depth,"max_leaves":target.limits.max_leaves},
        "planning_result_contract":text_result_contract(),
        "execution_scope":scope,
    });
    sqlx::query(
        "UPDATE public.work_attempts SET data=COALESCE(data,'{}')||jsonb_build_object('agent_run',$2::jsonb,'native_plan_catalogue',$3::jsonb)
         WHERE id=$1",
    )
    .bind(lease.attempt_id).bind(&identity).bind(json!(catalogue)).execute(&mut **tx).await?;
    sqlx::query(
        "UPDATE public.work SET data=data||jsonb_build_object('_agent_run_identity',$2::jsonb),
             updated_at=clock_timestamp(),revision=revision+1 WHERE id=$1",
    )
    .bind(lease.work_id)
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
            temperature: Some(0.0),
            additional: claim
                .reasoning_effort
                .iter()
                .map(|effort| ("reasoning_effort".into(), json!(effort)))
                .collect(),
            ..ModelParameters::default()
        },
        output: planning_output(),
        purpose: PURPOSE.into(),
        deadline_seconds: target.deadline_seconds,
    };
    execution::submit_planning_in(
        store,
        tx,
        evidence.inference_id,
        &request,
        &claim,
        lease.lease_token,
    )
    .await?;
    Ok(evidence)
}

async fn replay(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    lease: PlanningLease,
    identity: &Value,
    agent_id: i32,
) -> Result<PlanningEvidence, PlanPublishError> {
    let inference_id = Uuid::deserialize(&identity["planning_inference_id"])
        .map_err(|_| PlanPublishError::Conflict)?;
    let snapshot = store.read_in(tx, inference_id).await?;
    let request =
        InferenceRequest::deserialize(snapshot.request).map_err(|_| PlanPublishError::Conflict)?;
    let claim = WorkClaim {
        work_id: lease.work_id,
        attempt_id: lease.attempt_id,
        run_id: request.run_id,
        agent_id,
        model_id: request.llm_id,
        model_code: identity["model_code"]
            .as_str()
            .ok_or(PlanPublishError::Conflict)?
            .into(),
        reasoning_effort: Option::deserialize(&identity["reasoning_effort"])
            .map_err(|_| PlanPublishError::Conflict)?,
        executor_profile_effort: Some("high".into()),
        request_limit: Some(REQUEST_LIMIT),
        driver: WorkDriver::Internal,
    };
    let authority = authorize_work_step(tx, &claim, WorkStep::Planning).await?;
    if authority.lease_token != lease.lease_token
        || authority.phase_inference_id != Some(inference_id)
        || !claim.permits_step(&request, WorkStep::Planning)
    {
        return Err(PlanPublishError::Forbidden);
    }
    Ok(PlanningEvidence {
        work_id: lease.work_id,
        attempt_id: lease.attempt_id,
        lease_token: lease.lease_token,
        run_id: claim.run_id,
        inference_id,
    })
}

/// Match the Python root's artifact postconditions before admitting a text plan.
pub(in crate::app::work) fn has_text_result_contract(objective: &str) -> bool {
    // Inline formatting can split a requested deliverable across text nodes.
    allows_text_result(objective)
        && plain_objective(objective, "text/html").is_none_or(|text| allows_text_result(&text))
}

fn allows_text_result(objective: &str) -> bool {
    let objective = objective.to_lowercase();
    let document = [
        "créer un document",
        "crée un document",
        "rédiger un document",
        "rédige un document",
        "document de travail",
        "create a document",
        "write a document",
        "draft a document",
        "working document",
        "document://",
    ];
    let file = [
        ".html",
        ".pdf",
        ".docx",
        ".xlsx",
        "fichier final",
        "final file",
        "page html",
    ];
    let production = [
        "génér", "generat", "cré", "create", "produ", "build", "écri", "write", "assembl",
    ];
    !document.iter().any(|marker| objective.contains(marker))
        && !(file.iter().any(|marker| objective.contains(marker))
            && production.iter().any(|marker| objective.contains(marker)))
}

#[cfg(test)]
mod tests;
