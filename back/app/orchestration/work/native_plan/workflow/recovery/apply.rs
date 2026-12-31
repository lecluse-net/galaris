use super::*;

/// Check both the replacement and the recomposed plan. The recovery may
/// cover the blocked requirements only, and may not enlarge their grants.
fn insert(
    plan: &PreparedPlan,
    source: &Source,
    root: Uuid,
    cursor: usize,
    output: Value,
) -> Result<PreparedPlan, PlanPublishError> {
    let limits = frozen_plan_limits(&source.attempt_data["agent_run"])?;
    let blocked = plan.leaves.get(cursor).ok_or(PlanPublishError::Conflict)?;
    let empty = BTreeSet::new();
    let decision =
        Recovery::from_output(output, limits, &empty).map_err(|_| PlanPublishError::Unsupported)?;
    if decision.outcome != RecoveryOutcome::Replan
        || decision.steps.iter().any(|s| s.run_after_failure)
    {
        return Err(PlanPublishError::Unsupported);
    }
    let mut required = blocked
        .requirement_ids
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>();
    if required.is_empty() {
        required = validate::validate_scope(root, &source.data["execution_scope"])?;
    }
    PlanScope {
        known_requirements: &required,
        granted_targets: &empty,
    }
    .validate(&decision.steps, None)
    .map_err(|_| PlanPublishError::Unsupported)?;
    // Keep the blocked leaf and its receipt in place. Insert the alternative
    // inside its group so the original requirement boundary still applies.
    // Only the reconstructed planner output supplies the path and siblings.
    let mut steps = plan
        .plan
        .get("step_tree")
        .unwrap_or(&plan.plan["steps"])
        .clone();
    let path: Vec<usize> = if plan.plan.get("step_tree").is_some() {
        serde_json::from_value(plan.plan["leaf_paths"][cursor].clone())
            .map_err(|_| PlanPublishError::Conflict)?
    } else {
        vec![cursor]
    };
    let (&position, parents) = path.split_last().ok_or(PlanPublishError::Conflict)?;
    let mut siblings = &mut steps;
    for &parent in parents {
        siblings = siblings
            .get_mut(parent)
            .and_then(|step| step.get_mut("steps"))
            .ok_or(PlanPublishError::Conflict)?;
    }
    let siblings = siblings.as_array_mut().ok_or(PlanPublishError::Conflict)?;
    if siblings.get(position) != Some(&plan.plan["steps"][cursor]) {
        return Err(PlanPublishError::Conflict);
    }
    siblings.splice(
        position + 1..position + 1,
        decision.steps.iter().map(|s| json!(s)),
    );
    let amended = validate::prepare_with_catalogue(
        json!({"brief":plan.plan["brief"],"steps":steps}),
        root,
        &source.data["execution_scope"],
        limits,
        &crate::app::orchestration::work::native_plan::reads::names(&source.attempt_data)?,
    )?;
    let normalized = |s: &str| {
        s.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    // A replacement may itself be a group. Check every new leaf, including
    // the last descendant, even when there is only one top-level step.
    let count = amended
        .leaves
        .len()
        .checked_sub(plan.leaves.len())
        .filter(|&n| n > 0)
        .ok_or(PlanPublishError::Unsupported)?;
    let blocked_objective = normalized(&blocked.objective);
    if amended.leaves[cursor + 1..cursor + 1 + count]
        .iter()
        .any(|s| s.run_after_failure || normalized(&s.objective) == blocked_objective)
    {
        return Err(PlanPublishError::Unsupported);
    }
    Ok(amended)
}

/// Recreate the authorized plan from both immutable inference results. A
/// current parent JSON field cannot authorize a different recovery action.
pub(in crate::app::orchestration::work::native_plan) async fn restore(
    store: &InferenceStore,
    tx: &mut Tx<'_>,
    source: &Source,
    evidence: PlanningEvidence,
    plan: PreparedPlan,
) -> Result<PreparedPlan, PlanPublishError> {
    let state = &source.data[STATE];
    if state["status"] != "replan" {
        return Ok(plan);
    }
    if state != &source.attempt_data[KEY] || state["publication"] != json!(evidence.attempt_id) {
        return Err(PlanPublishError::Conflict);
    }
    let inference = read_uuid(&state["inference_id"])?;
    let attempt = read_uuid(&state["attempt_id"])?;
    let cursor = progress::cursor(state)?;
    let (request, authority, status, result) = store
        .terminal_in(tx, inference)
        .await?
        .ok_or(PlanPublishError::Conflict)?;
    let proof = FrozenProof::deserialize(authority.origin_claim.as_ref().unwrap_or(&Value::Null))
        .map_err(|_| PlanPublishError::Forbidden)?;
    let request =
        InferenceRequest::deserialize(request).map_err(|_| PlanPublishError::Forbidden)?;
    if status != InferenceState::Completed
        || !result.success
        || proof.step != "planning_recovery"
        || proof.claim.work_id != evidence.work_id
        || proof.claim.attempt_id != attempt
        || proof.inference_id != inference
        || proof.claim.agent_id != source.agent_id
        || authority.requester_user_id != Some(source.requester)
        || !proof
            .claim
            .permits_step(&request, WorkStep::PlanningRecovery)
    {
        return Err(PlanPublishError::Forbidden);
    }
    let valid=sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM public.work_attempts a
        JOIN public.work b ON b.parent_id=a.work_id AND b.id=$4
        WHERE a.work_id=$1 AND a.id=$2 AND a.lease_token=$3 AND a.phase='PLAN' AND a.status='SUCCESS'
          AND a.finished_at IS NOT NULL AND a.worker_id=$5 AND b.status='SUCCESS' AND b.data->'plan_blocked_recovered'='true'
          AND b.data->'plan_step'=$6 AND a.data#>'{native_plan_recovery,inference_id}'=to_jsonb($7::uuid)
          AND a.data#>'{native_plan_recovery,blocked_work_id}'=to_jsonb(b.id))")
        .bind(evidence.work_id).bind(attempt).bind(proof.lease_token).bind(read_uuid(&state["blocked_work_id"])?)
        .bind(WORKER).bind(json!(cursor)).bind(inference).fetch_one(&mut **tx).await?;
    if !valid {
        return Err(PlanPublishError::Conflict);
    }
    insert(
        &plan,
        source,
        evidence.work_id,
        cursor,
        result.structured_output.ok_or(PlanPublishError::Conflict)?,
    )
}

pub(super) async fn publish(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    parked: VerifiedParked,
    mut state: Value,
    output: Value,
) -> Result<(), PlanPublishError> {
    let VerifiedParked {
        source,
        mut publication,
        plan,
        cursor,
        ..
    } = parked;
    let root = publication.evidence.work_id;
    let amended = match insert(&plan, &source, root, cursor, output) {
        Ok(plan) => plan,
        Err(PlanPublishError::Unsupported) => return Ok(()),
        Err(error) => return Err(error),
    };
    let blocked = advance::terminal_leaf_in(
        store,
        tx,
        &source,
        &publication,
        &plan.leaves[cursor],
        cursor,
        LeafOutcome::Succeeded,
    )
    .await?
    .ok_or(PlanPublishError::Conflict)?;
    if state["cursor"] != json!(cursor)
        || state["blocked_inference_id"] != json!(blocked.inference_id)
        || state["blocked_work_id"] != json!(blocked.work_id)
        || !advance::reported_blocker(&blocked.result)
    {
        return Err(PlanPublishError::Conflict);
    }
    let count = amended.leaves.len() - plan.leaves.len();
    let suffix = publication.children.get(cursor + 1..).ok_or(PlanPublishError::Conflict)?;
    if !suffix.is_empty() {
        let update = sqlx::query(
            "UPDATE public.work w
             SET data=w.data||jsonb_build_object('plan_step',child.ordinal+$3::integer+$4::integer)
             FROM unnest($1::uuid[]) WITH ORDINALITY AS child(id,ordinal)
             WHERE w.id=child.id AND w.parent_id=$2 AND w.data->'plan_step'=to_jsonb(child.ordinal+$3::integer)
               AND w.status='DISPATCH' AND w.paused AND w.attempt_count=0 AND w.lease_token IS NULL
               AND w.deleted_at IS NULL AND NOT w.cancel_requested",
        )
        .bind(suffix)
        .bind(root)
        .bind(cursor as i32)
        .bind(count as i32)
        .execute(&mut **tx)
        .await?;
        if update.rows_affected() != suffix.len() as u64 {
            return Err(PlanPublishError::Conflict);
        }
    }
    let additions = amended.leaves.get(cursor + 1..cursor + 1 + count)
        .ok_or(PlanPublishError::Conflict)?;
    let ids = materialize_leaves(tx, &source, root, cursor + 1, additions).await?;
    publication.children.splice(cursor + 1..cursor + 1, ids);
    state["status"] = json!("replan");
    state
        .as_object_mut()
        .ok_or(PlanPublishError::Conflict)?
        .remove("error");
    state["inserted_steps"] = json!(count);
    sqlx::query("UPDATE public.work SET data=data||jsonb_build_object('plan_blocked_recovered',true) WHERE id=$1")
        .bind(blocked.work_id).execute(&mut **tx).await?;
    let mut amended = amended.plan;
    if let Some(version) = plan.plan.get("tool_catalog_version") {
        amended["tool_catalog_version"] = version.clone();
    }
    amended["cursor"] = json!(cursor);
    sqlx::query(
        "UPDATE public.work SET plan=$2,data=data||jsonb_build_object('blocked_recovery',$3::jsonb)
        WHERE id=$1",
    )
    .bind(root)
    .bind(amended)
    .bind(&state)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE public.work_attempts SET data=data||jsonb_build_object(
        'native_plan_recovery',$2::jsonb,'native_plan_publication',$3::jsonb) WHERE id=$1",
    )
    .bind(publication.evidence.attempt_id)
    .bind(state)
    .bind(json!(publication))
    .execute(&mut **tx)
    .await?;
    Ok(())
}
