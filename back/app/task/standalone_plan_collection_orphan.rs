//! Close an outer PLAN left behind by an older native collection worker.
//! A terminal group by itself is not authority, and this repair never runs
//! the planner or an item again.

use super::*;

/// Older abort_node commits these exact two plan fields and its own terminal
/// attempt. The immutable wave receipt must agree with the rest of the graph.
const TERMINAL_WAVE: &str = "
    SELECT initial.data->'native_plan_collection' AS frozen, g.execution_result AS result
      FROM public.tasks g
      JOIN public.task_attempts initial ON initial.task_id=g.id
      JOIN public.task_attempts terminal ON terminal.task_id=g.id AND terminal.attempt_number=g.attempt_count
     WHERE g.id=$2::text::uuid AND g.parent_id=$1::text::uuid AND g.status='ERROR'
       AND NOT g.paused AND g.lease_token IS NULL AND NOT g.cancel_requested AND g.deleted_at IS NULL
       AND initial.worker_id=$3 AND initial.phase='PLAN' AND initial.status='WAITING_CHILDREN'
       AND initial.finished_at IS NOT NULL AND initial.attempt_number<terminal.attempt_number
       AND initial.data #>> '{native_plan_collection,standalone_plan_root}'=$1
       AND initial.data #>> '{native_plan_collection,group_graph}'=encode(sha256(convert_to(
           (g.plan-'cursor'-'failure_task_id'-'accounted_child_cost')::text,'UTF8')),'hex')
       AND terminal.worker_id=$3 AND terminal.phase='PLAN' AND terminal.status='ERROR'
       AND terminal.finished_at>=initial.finished_at AND NOT terminal.retryable AND terminal.cost=g.cost
       AND terminal.error='A standalone PLAN leaf did not complete successfully.'
       AND g.execution_result->>'result'=terminal.error AND g.execution_result->'success'='false'::jsonb
       AND g.execution_result #>> '{metadata,task_admission}'=$3
       AND NOT EXISTS(SELECT FROM public.llm_calls c WHERE c.task_attempt_id=terminal.id)
       LIMIT 2 FOR SHARE OF initial,terminal";

/// Only a known terminal BLOCKED presented by the exact item run is in this
/// historical cohort. An uncertain or missing provider outcome is not.
const BLOCKED_RECEIPT: &str = "
    SELECT c.id::text FROM public.tasks t
     JOIN public.tasks g ON g.id=t.parent_id
     JOIN public.task_attempts a ON a.task_id=t.id AND a.attempt_number=t.attempt_count
     JOIN public.task_attempts release ON release.task_id=g.id
       AND release.id::text=a.data #>> '{agent_run,standalone_plan_release}'
     JOIN public.llm_calls c ON c.task_id=t.id AND c.task_attempt_id=a.id
       AND c.id=c.agent_run_id AND c.agent_run_id::text=a.data #>> '{agent_run,request_run_id}'
     WHERE t.id=$3::text::uuid AND t.parent_id=$2::text::uuid AND g.parent_id=$1::text::uuid
       AND t.status='ERROR' AND NOT t.paused AND t.lease_token IS NULL AND t.deleted_at IS NULL
       AND NOT t.cancel_requested AND t.attempt_count=1 AND t.data->'plan_step'=to_jsonb($4::integer)
       AND t.execution_result->'success'='false'::jsonb
       AND t.execution_result->>'result'='The standalone PLAN provider result is outside its text cohort.'
       AND a.worker_id=$5 AND a.phase='EXEC' AND a.status='ERROR' AND a.finished_at IS NOT NULL AND NOT a.retryable
       AND a.data->'agent_run'=t.data->'_agent_run_identity'
       AND a.data #>> '{agent_run,standalone_plan_root}'=$1
       AND a.data #>> '{agent_run,standalone_plan_group}'=$2
       AND a.data #>> '{agent_run,standalone_plan_stage}'='leaf'
       AND a.data #>> '{agent_run,task_admission}'=$5
       AND a.data #> '{agent_run,standalone_plan_collection}'='true'::jsonb
       AND a.data #> '{agent_run,model_id}'=$6::jsonb
       AND release.worker_id=$5 AND release.phase='PLAN' AND release.status='WAITING_CHILDREN'
       AND release.finished_at IS NOT NULL AND release.data->'native_plan_group_activation'=g.data->'_plan_leaf_activation'
       AND g.data #>> '{_plan_leaf_activation,child}'=$3
       AND g.data #> '{_plan_leaf_activation,step}'=to_jsonb($4::integer)
       AND c.purpose='agent.exec' AND c.status='completed' AND c.completed_at<=a.finished_at AND c.deleted_at IS NULL
       AND c.correlation_ref=$5 AND NOT c.is_subscription AND nullif(c.upstream_request_id,'') IS NOT NULL
       AND c.agent_id=t.agent_id AND to_jsonb(c.llm_id)=$6::jsonb AND c.cost=a.cost AND c.cost=t.cost
       AND lower(left(c.response_text,8))='blocked:'
       LIMIT 2 FOR SHARE OF a,release,c";

pub(super) async fn settle(
    tx: &mut Tx<'_>,
    root: &PgRow,
    holder: &PgRow,
    plan: &Value,
    root_children: &[PgRow],
) -> Result<Action, Error> {
    let root_id: &str = root.try_get("id")?;
    let group: &str = holder.try_get("id")?;
    let Some(trace) = original_trace(tx, root_id).await? else {
        return Ok(Action::Idle);
    };
    if !belongs(&trace, root)? || inventory_account(&trace).is_none() {
        return Ok(Action::Idle);
    }
    let count = plan["steps"].as_array().map_or(0, Vec::len);
    let position = cursor(plan);
    if position == 0 || position >= count || count > crate::plan_collection::MAX_INVENTORY_ITEMS + 1
    {
        return Ok(Action::Idle);
    }
    let Some(failed) = plan["failure_task_id"].as_str() else {
        return Ok(Action::Idle);
    };
    let proofs = query(TERMINAL_WAVE)
        .bind(root_id)
        .bind(group)
        .bind(WORKER)
        .fetch_all(&mut **tx)
        .await?;
    let [proof] = proofs.as_slice() else {
        return Ok(Action::Idle);
    };
    let frozen: Value = proof.try_get("frozen")?;
    if !belongs(&frozen, root)? {
        return Ok(Action::Idle);
    }
    let Some(discovery) = frozen["discovery"].as_str() else {
        return Ok(Action::Idle);
    };
    let placement = Placement::Collection {
        root: root_id,
        discovery,
    };
    let leaves = read_children(tx, group, count, true).await?;
    if !matching_nodes(root, plan, &leaves, false)?
        || leaves[0].try_get::<&str, _>("id")? != discovery
        || leaves[position].try_get::<&str, _>("id")? != failed
        || completed_for(&leaves[..position], placement).is_err()
    {
        return Ok(Action::Idle);
    }
    let agent: i32 = root.try_get("agent_id")?;
    let mut ids = Vec::with_capacity(leaves.len());
    let mut accounted = 0.0;
    for (index, leaf) in leaves.iter().enumerate() {
        let id: &str = leaf.try_get("id")?;
        ids.push(id);
        if index != 0
            && plan["steps"][index]["collection_key"]
                .as_str()
                .is_none_or(|key| id != item_id(agent, group, key))
        {
            return Ok(Action::Idle);
        }
        let cost: f64 = leaf.try_get("cost")?;
        if index <= position {
            if !cost.is_finite() || cost < 0.0 {
                return Ok(Action::Idle);
            }
            accounted += cost;
        } else {
            let data: Value = leaf.try_get("data")?;
            if leaf.try_get::<&str, _>("phase")? != "ERROR"
                || leaf.try_get::<Option<&str>, _>("lease")?.is_some()
                || leaf.try_get::<bool, _>("paused")?
                || leaf.try_get::<i32, _>("attempt_count")? != 0
                || cost != 0.0
                || data["plan_skipped"] != true
                || data["plan_skipped_after_task_id"].as_str() != Some(failed)
            {
                return Ok(Action::Idle);
            }
        }
    }
    let result: Value = proof.try_get("result")?;
    if !accounted.is_finite()
        || plan["accounted_child_cost"].as_f64() != Some(accounted)
        || holder.try_get::<f64, _>("cost")? != accounted
        || result["cost"].as_f64() != Some(accounted)
        || result["metadata"]["child_task_ids"] != json!(ids)
    {
        return Ok(Action::Idle);
    }
    let blocked = query_scalar::<_, String>(BLOCKED_RECEIPT)
        .bind(root_id)
        .bind(group)
        .bind(failed)
        .bind(position as i32)
        .bind(WORKER)
        .bind(&frozen["model_id"])
        .fetch_all(&mut **tx)
        .await?;
    if blocked.len() != 1 {
        return Ok(Action::Idle);
    }
    let Some(evidence) = verified_inventory(tx, root, &leaves[0], group).await? else {
        return Ok(Action::Idle);
    };
    if plan["inventory_uri"] != evidence.uri
        || frozen["inventory_uri"] != evidence.uri
        || plan["inventory_revision"] != evidence.document.revision
        || frozen["inventory_revision"] != evidence.document.revision
        || frozen["inventory_sha256"] != evidence.document.sha256
        || frozen["file_operation"] != evidence.document.operation
        || plan["inventory"] != json!(evidence.manifest)
    {
        return Ok(Action::Idle);
    }
    abort_node(tx, root, root, root_children, 0, Placement::Flat).await
}
