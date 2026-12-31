//! An explicit retry reopens a failed effect-free step and its dependent
//! suffix. A successful blocker remains authoritative for a closing report.
//! The original planning and inventory receipts stay attached to their
//! attempts. All checks and the return to PLAN happen in one transaction.
use super::*;
use crate::app::orchestration::work::native_read::Scope;

const KEY: &str = "native_plan_retries";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Retry {
    ordinal: usize,
    work_id: Uuid,
    attempt_id: Uuid,
    requested_by: i32,
    cost: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revision_shift: Option<i32>,
}

pub(super) struct Admission {
    pub revision: i32,
    pub number: i32,
    pub base: f64,
    pub previous: Option<Uuid>,
}

pub(super) fn admission(
    source: &Source,
    publication: &Receipt,
    ordinal: usize,
) -> Result<Admission, PlanPublishError> {
    let mut entry = Admission {
        revision: progress::revision(publication.parent_revision, ordinal)?,
        number: 1,
        base: 0.0,
        previous: None,
    };
    if let Some(value) = source.attempt_data.get(KEY) {
        let retries = value.as_array().ok_or(PlanPublishError::Conflict)?;
        for raw in retries {
            let retry = Retry::deserialize(raw).map_err(|_| PlanPublishError::Conflict)?;
            if publication.children.get(retry.ordinal) != Some(&retry.work_id)
                || retry.attempt_id.is_nil()
                || !retry.cost.is_finite()
                || retry.cost < 0.0
            {
                return Err(PlanPublishError::Conflict);
            }
            if ordinal < retry.ordinal {
                // A rewind preserves the revision under which the prefix
                // ran. Only the first reopened leaf carries the shift, even
                // when the report at the end needs another attempt too.
                let shift = retry.revision_shift.unwrap_or(2);
                if shift < 0 || shift as usize > publication.children.len() + 1 {
                    return Err(PlanPublishError::Conflict);
                }
                entry.revision = entry
                    .revision
                    .checked_sub(shift)
                    .filter(|n| *n > 0)
                    .ok_or(PlanPublishError::Conflict)?;
            } else if ordinal == retry.ordinal {
                entry.number = entry
                    .number
                    .checked_add(1)
                    .ok_or(PlanPublishError::Conflict)?;
                entry.previous = Some(retry.attempt_id);
                entry.base = retry.cost;
            }
        }
    }
    Ok(entry)
}

#[derive(FromRow)]
struct Failed {
    plan: Value,
    revision: i32,
    publication: Value,
    cost: f64,
    previous: Uuid,
    leaf_cost: f64,
    outcome: String,
}

pub(in crate::app::orchestration::work) async fn enqueue(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    scope: Scope,
    root: Uuid,
    expected: i32,
) -> Result<bool, LaunchError> {
    let Some(failed) = sqlx::query_as::<_, Failed>(
        "SELECT t.plan,t.revision,p.data->'native_plan_publication' AS publication,t.cost,
                a.id AS previous,c.cost AS leaf_cost,c.status::text AS outcome
         FROM public.work t
         JOIN public.agents g ON g.id=t.agent_id AND g.deleted_at IS NULL
         JOIN public.work_attempts p ON p.work_id=t.id AND p.attempt_number+
             CASE WHEN p.data->'native_plan_recovery'=t.data->'blocked_recovery' THEN 1 ELSE 0 END=t.attempt_count
         JOIN public.work c ON c.parent_id=t.id AND c.data->'plan_step'=t.plan->'cursor'
         JOIN public.work_attempts a ON a.work_id=c.id AND a.attempt_number=c.attempt_count
         WHERE t.id=$1 AND t.deleted_at IS NULL AND (g.user_id=$2 OR $3)
           AND t.status='ERROR' AND NOT t.paused AND NOT t.cancel_requested
           AND t.parent_id IS NULL AND t.lease_token IS NULL AND t.lease_expires_at IS NULL
           AND t.message_platform IS NULL AND t.requester_user_id=$2
           AND t.plan ? 'failure_work_id' AND t.plan ? 'accounted_child_cost'
           AND p.phase='PLAN' AND p.worker_id=$4 AND p.status='SUCCESS'
           AND p.data ? 'native_plan_publication' AND c.status IN ('ERROR','SUCCESS')
           AND NOT c.data ? 'work_plan'
           -- Compact failures omit tools_used. Reopen verifies the journal
           -- against the original direct, tool-free step before any retry.
           AND (c.execution_result->'tools_used'='[]'::jsonb OR
                (c.status='ERROR' AND c.execution_result ? 'native_failure'
                 AND c.execution_result#>>'{failure,effects}'='none'
                 AND NOT a.data ? 'native_mutations'))
           AND a.phase='DISPATCH' AND a.worker_id=$4 AND a.finished_at IS NOT NULL
           AND NOT EXISTS (SELECT FROM public.conversation_work_links l WHERE l.work_id=t.id)
         FOR UPDATE OF t,p,c,a FOR SHARE OF g",
    )
    .bind(root)
    .bind(scope.user)
    .bind(scope.global)
    .bind(WORKER)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(false);
    };
    if failed.revision != expected {
        return Err(LaunchError::Conflict);
    }
    reopen(store, tx, scope.user, root, failed)
        .await
        .map_err(|error| match error {
            PlanPublishError::Database(e) => LaunchError::Storage(e),
            PlanPublishError::Journal(_) => LaunchError::Inference(InferenceError::Storage),
            PlanPublishError::Launch(e) => e,
            PlanPublishError::Forbidden => LaunchError::Forbidden,
            _ => LaunchError::Conflict,
        })?;
    Ok(true)
}

async fn reopen(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    user: i32,
    root: Uuid,
    failed: Failed,
) -> Result<(), PlanPublishError> {
    let mut publication =
        Receipt::deserialize(&failed.publication).map_err(|_| PlanPublishError::Conflict)?;
    let evidence = publication.evidence;
    let cursor = progress::cursor(&failed.plan)?;
    let child = *publication
        .children
        .get(cursor)
        .ok_or(PlanPublishError::Conflict)?;
    let charged = failed.plan["accounted_child_cost"]
        .as_f64()
        .ok_or(PlanPublishError::Conflict)?;
    let report = failed.plan["steps"][cursor]["run_after_failure"] == true
        && failed.plan["failure_work_id"] != json!(child);
    let item = failed.plan["steps"][cursor]["collection_key"].is_string();
    if evidence.work_id != root
        || (!report && failed.outcome != "ERROR" && !item)
        || (!report && failed.plan["failure_work_id"] != json!(child))
        || (report && cursor + 1 != publication.children.len())
        || progress::revision(publication.parent_revision, cursor + 1)? != failed.revision
        || !charged.is_finite()
        || charged < 0.0
        || charged > failed.cost
    {
        return Err(PlanPublishError::Conflict);
    }
    let retry = Retry {
        ordinal: cursor,
        work_id: child,
        attempt_id: failed.previous,
        requested_by: user,
        cost: failed.leaf_cost,
        revision_shift: None,
    };
    let old = publication.clone();
    publication.parent_revision = publication
        .parent_revision
        .checked_add(2)
        .ok_or(PlanPublishError::Conflict)?;
    sqlx::query("UPDATE public.work_attempts SET data=data||jsonb_build_object(
        'native_plan_publication',$2::jsonb,'native_plan_retries',COALESCE(data->'native_plan_retries','[]'::jsonb)||$3::jsonb)
        WHERE id=$1 AND work_id=$4")
        .bind(evidence.attempt_id).bind(json!(publication)).bind(json!([retry])).bind(root)
        .execute(&mut **tx).await?;
    sqlx::query("UPDATE public.work SET status='PLAN',paused=true,revision=revision+1,
         execution_result=NULL,feedback=NULL,last_error=NULL,cost=$2,
         plan=(CASE WHEN $5 THEN plan ELSE plan-'failure_work_id' END)-'accounted_child_cost',
         data=data||jsonb_build_object('pause_reasons',$3::jsonb),updated_by=$4,updated_at=clock_timestamp()
         WHERE id=$1")
        .bind(root).bind(failed.cost-charged).bind(json!([HOLD])).bind(user).bind(report)
        .execute(&mut **tx).await?;
    // Replay the immutable plan, the installed inventory and every completed
    // item before permitting the failed Work to leave its terminal state.
    let mut parked = progress::verified_parked_in(store, tx, evidence).await?;
    if report {
        if parked.closing.is_empty()
            || parked
                .plan
                .leaves
                .iter()
                .filter(|s| s.run_after_failure)
                .count()
                != 1
        {
            return Err(PlanPublishError::Conflict);
        }
    } else if !parked.closing.is_empty() || parked.completed.len() != cursor {
        return Err(PlanPublishError::Conflict);
    }
    let step = parked
        .plan
        .leaves
        .get(cursor)
        .ok_or(PlanPublishError::Conflict)?;
    if !step.tools.is_empty()
        || step.organization != crate::app::dispatch::plan::StepOrganization::Direct
    {
        return Err(PlanPublishError::Unsupported);
    }
    let events = parked.source.attempt_data[KEY]
        .as_array_mut()
        .ok_or(PlanPublishError::Conflict)?;
    if events.pop() != Some(json!(retry)) {
        return Err(PlanPublishError::Conflict);
    }
    let outcome = if failed.outcome == "ERROR" {
        advance::LeafOutcome::Failed
    } else {
        advance::LeafOutcome::Succeeded
    };
    let leaf = advance::terminal_leaf_in(store, tx, &parked.source, &old, step, cursor, outcome)
        .await?
        .ok_or(PlanPublishError::Conflict)?;
    let cost = parked.completed.iter().map(|leaf| leaf.cost).sum::<f64>()
        + parked
            .closing
            .iter()
            .map(|r| r.cost())
            .chain([leaf.cost])
            .sum::<f64>();
    if leaf.attempt_id != failed.previous
        || (item && failed.outcome == "SUCCESS" && !advance::reported_blocker(&leaf.result))
        || cost != charged
    {
        return Err(PlanPublishError::Conflict);
    }
    // An early report deliberately ends a partial inventory. Its ordinal
    // is sealed and cannot become the first item of a later wave on retry.
    let resume = if report && !parked.closing[0].blocked() && publication.early_reports.is_none() {
        rewind_after_error(tx, &parked, publication, retry).await?
    } else {
        cursor
    };
    let updated = sqlx::query(
        "UPDATE public.work w SET status='DISPATCH',paused=true,feedback=NULL,execution_result=NULL,last_error=NULL,
           consecutive_failures=0,revision=revision+1,updated_by=$4,updated_at=clock_timestamp(),
           data=(data-ARRAY['plan_skipped','plan_skipped_after_work_id','objective_blocker','plan_context',
                     'plan_mission','plan_root_steps','plan_path','plan_results'])||jsonb_build_object('pause_reasons','[\"plan\"]'::jsonb)
         WHERE parent_id=$1 AND id=ANY($2) AND deleted_at IS NULL AND lease_token IS NULL
           AND lease_expires_at IS NULL AND lease_owner=$5 AND NOT paused AND NOT cancel_requested
           AND (id IN ($3,$6) OR (status='ERROR' AND attempt_count=0 AND cost=0 AND data->'plan_skipped'='true'::jsonb
                AND data->'plan_skipped_after_work_id'=to_jsonb($3::uuid)))
           AND NOT EXISTS (SELECT FROM public.work_attempts a WHERE a.work_id=w.id AND a.finished_at IS NULL)
           AND NOT EXISTS (SELECT FROM public.work nested WHERE (nested.parent_id=w.id OR nested.source_work_id=w.id)
                           AND NOT COALESCE(NOT nested.ai AND nested.parent_id=nested.source_work_id
                               AND NOT nested.data ? 'plan_step' AND nested.data#>>'{awaiting_reply,kind}'='process',false))")
        .bind(root).bind(&old.children[resume..]).bind(old.children[resume]).bind(user).bind(WORKER).bind(child)
        .execute(&mut **tx).await?;
    if updated.rows_affected() != (old.children.len() - resume) as u64 {
        return Err(PlanPublishError::Conflict);
    }
    Ok(())
}

/// The failure and skipped suffix were already verified against the journal
/// at their original ordinals. Keep the report's attempt as a second receipt
/// and rewind only to the failure. No successful prefix is unsealed.
async fn rewind_after_error(
    tx: &mut Transaction<'_, Postgres>,
    parked: &progress::VerifiedParked,
    mut publication: Receipt,
    mut report: Retry,
) -> Result<usize, PlanPublishError> {
    let resume = parked.completed.len();
    let step = parked
        .plan
        .leaves
        .get(resume)
        .ok_or(PlanPublishError::Conflict)?;
    if !step.tools.is_empty()
        || step.organization != crate::app::dispatch::plan::StepOrganization::Direct
    {
        return Err(PlanPublishError::Conflict);
    }
    let attempt = parked.closing[0]
        .failed_attempt()
        .ok_or(PlanPublishError::Conflict)?;
    let rewind = i32::try_from(
        report
            .ordinal
            .checked_sub(resume)
            .ok_or(PlanPublishError::Conflict)?,
    )
    .map_err(|_| PlanPublishError::Conflict)?;
    publication.parent_revision = publication
        .parent_revision
        .checked_add(rewind)
        .ok_or(PlanPublishError::Conflict)?;
    let failed = Retry {
        ordinal: resume,
        work_id: publication.children[resume],
        attempt_id: attempt,
        cost: parked.closing[0].cost(),
        requested_by: report.requested_by,
        revision_shift: Some(rewind + 2),
    };
    report.revision_shift = Some(0);
    let evidence = publication.evidence;
    sqlx::query("UPDATE public.work_attempts SET data=
        (CASE WHEN $2=0 THEN data-'native_plan_progress' ELSE data#-'{native_plan_progress,closing}' END)
        ||jsonb_build_object('native_plan_publication',$3::jsonb,
           'native_plan_retries',((data->'native_plan_retries') - (-1))||$4::jsonb)
        WHERE id=$1")
        .bind(evidence.attempt_id).bind(resume as i32).bind(json!(publication)).bind(json!([failed,report]))
        .execute(&mut **tx).await?;
    sqlx::query("UPDATE public.work SET plan=(plan-'failure_work_id')||jsonb_build_object('cursor',$2::integer)
         WHERE id=$1").bind(evidence.work_id).bind(resume as i32).execute(&mut **tx).await?;
    Ok(resume)
}
