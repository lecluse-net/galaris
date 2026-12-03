//! Private authority for the first ordinary group of the standalone PLAN.

use super::*;
use crate::plan_finalization::Placement;

pub(super) fn initial_group(plan: &Value) -> Option<&Value> {
    let steps = plan["steps"].as_array()?;
    let (first, suffix) = steps.split_first()?;
    let nested = first["steps"].as_array()?;
    (!nested.is_empty()
        && !suffix.is_empty()
        && nested.iter().all(crate::plan_finalization::ordinary_leaf)
        && suffix.iter().all(crate::plan_finalization::ordinary_leaf))
    .then_some(first)
}

pub(super) fn own_plan(step: &Value) -> Value {
    json!({"steps":step["steps"],"cursor":0,"tool_catalog_version":""})
}

pub(super) async fn bootstrap(
    tx: &mut Tx<'_>,
    flight: &Flight,
    root: &PgRow,
    group: &PgRow,
    root_plan: &Value,
    scope: &Value,
    owner: i32,
) -> Result<(), Error> {
    let group_id: &str = group.try_get("id")?;
    let group_step =
        initial_group(root_plan).ok_or_else(|| protocol("missing ordinary PLAN group"))?;
    let group_steps = group_step["steps"]
        .as_array()
        .expect("checked ordinary group");
    let mut drafts = Vec::with_capacity(group_steps.len());
    for (index, step) in group_steps.iter().enumerate() {
        drafts.push(child_draft(uuid(tx).await?, index, step, scope, owner));
    }
    operation(tx, json!({"operation":"materialize_initial_descendants","parent":group_id,"lease":flight.lease,
        "revision":group.try_get::<i32,_>("revision")?,"scope":scope,"children":drafts,"actor":owner,
        "anchor":{"id":flight.root,"revision":root.try_get::<i32,_>("revision")?,"step":0,
                  "scope":scope,"step_snapshot":group_step}}), "materialized").await?;
    let nested = children(tx, group_id, group_steps.len()).await?;
    if nested.len() != group_steps.len() {
        return Err(protocol("ordinary PLAN group lost its exact children"));
    }
    let first = &nested[0];
    let first_id: &str = first.try_get("id")?;
    let op = uuid(tx).await?;
    let root_data: Value = root.try_get("data")?;
    operation(tx, json!({"operation":"activate_initial_group","parent":flight.root,
        "parent_revision":root.try_get::<i32,_>("revision")?,"step":0,"root_step":group_step,
        "group":group_id,"group_revision":group.try_get::<i32,_>("revision")?,"first_step":group_steps[0],
        "leaf":first_id,"leaf_revision":first.try_get::<i32,_>("revision")?,
        "lease":flight.lease,"operation_id":op,"actor":owner,
        "group_context":activation_context(&root_data,root_plan,&[0],&[]),
        "leaf_context":activation_context(&root_data,root_plan,&[0,0],&[])}), "activated").await?;
    seal(tx, &flight.root, &flight.lease, &op).await?;
    if !scheduler_outcome::finish_standalone_plan(
        tx,
        &flight.root,
        &flight.lease,
        owner,
        Settlement::Parked,
    )
    .await?
    {
        return Err(protocol("ordinary PLAN failed to park its initial branch"));
    }
    crate::task_events::notify_update(tx, group_id).await?;
    crate::task_events::notify_update(tx, first_id).await
}

/// Save the existing writer's activation receipt on its private owning
/// attempt, in the same commit, rather than trusting editable Task data.
pub(super) async fn seal(
    tx: &mut Tx<'_>,
    holder: &str,
    lease: &str,
    activation: &str,
) -> Result<(), Error> {
    let written = query("UPDATE public.task_attempts a
        SET data=a.data || jsonb_build_object('native_plan_group_activation', t.data->'_plan_leaf_activation')
        FROM public.tasks t WHERE t.id=$1::text::uuid AND t.lease_token=$2::text::uuid
        AND t.lease_owner=$4 AND t.lease_expires_at>clock_timestamp() AND t.status='PLAN'
        AND t.paused AND NOT t.cancel_requested AND t.data->'pause_reasons'='[\"plan\"]'::jsonb
        AND t.data #>> '{_plan_leaf_activation,id}'=$3 AND a.task_id=t.id AND a.lease_token=t.lease_token
        AND a.phase='PLAN' AND a.status='CLAIMED' AND a.finished_at IS NULL AND a.worker_id=$4")
        .bind(holder).bind(lease).bind(activation).bind(WORKER).execute(&mut **tx).await?;
    if written.rows_affected() != 1 {
        return Err(protocol(
            "ordinary PLAN activation has no exact owning attempt",
        ));
    }
    Ok(())
}

/// Verify the current root → group → slot chain. The coordinator locks it
/// in that order before it ever uses this proof or reserves external I/O.
pub(super) async fn proof(
    tx: &mut Tx<'_>,
    root: &str,
    group: &str,
    task: &str,
    lease: &str,
    kind: Kind,
    expected: Option<&str>,
) -> Result<Option<String>, Error> {
    let stage = match kind {
        Kind::Leaf => "leaf",
        Kind::Summary => "summary",
        Kind::Planner | Kind::Recovery => return Ok(None),
    };
    query_scalar("SELECT proof.id FROM public.tasks r
        JOIN public.tasks g ON g.parent_id=r.id
        JOIN public.tasks t ON t.id=$3::text::uuid
        JOIN public.task_attempts outer_attempt ON outer_attempt.task_id=r.id
          AND outer_attempt.phase='PLAN' AND outer_attempt.status='WAITING_CHILDREN'
          AND outer_attempt.worker_id=$5 AND outer_attempt.finished_at IS NOT NULL
          AND outer_attempt.data #>> '{agent_run,standalone_plan_stage}'='planner'
          AND outer_attempt.data->'native_plan_group_activation'=r.data->'_plan_leaf_activation'
          AND outer_attempt.data->>'native_plan_graph'=encode(sha256(convert_to(jsonb_build_array(r.objective,r.plan-'cursor')::text,'UTF8')),'hex')
        LEFT JOIN public.task_attempts inner_attempt ON inner_attempt.task_id=g.id
          AND inner_attempt.phase='PLAN' AND inner_attempt.status='WAITING_CHILDREN'
          AND inner_attempt.worker_id=$5 AND inner_attempt.finished_at IS NOT NULL
          AND inner_attempt.data->'native_plan_group_activation'=g.data->'_plan_leaf_activation'
        CROSS JOIN LATERAL (
          SELECT CASE WHEN g.plan->>'cursor' ~ '^(0|[1-9][0-9]{0,2})$'
                      THEN (g.plan->>'cursor')::integer END AS slot
        ) cursor
        CROSS JOIN LATERAL (
          SELECT CASE WHEN $6='summary' OR cursor.slot=0 THEN outer_attempt.id::text ELSE inner_attempt.id::text END AS id
        ) proof
        WHERE r.id=$1::text::uuid AND r.parent_id IS NULL AND r.forced_route='PLAN' AND r.status='PLAN'
          AND r.plan->'cursor'='0'::jsonb AND r.lease_token IS NULL AND r.paused
          AND NOT r.cancel_requested AND r.deleted_at IS NULL AND r.data->'pause_reasons'='[\"plan\"]'::jsonb
          AND g.id=$2::text::uuid AND g.status='PLAN' AND g.deleted_at IS NULL AND NOT g.cancel_requested
          AND g.agent_id=r.agent_id AND g.requester_user_id=r.requester_user_id
          AND g.data->'plan_step'='0'::jsonb AND g.data->'execution_scope'=r.data->'execution_scope'
          AND g.objective=r.plan #>> '{steps,0,objective}' AND g.plan->'steps'=r.plan #> '{steps,0,steps}'
          AND r.data #>> '{_plan_leaf_activation,kind}'='initial_group'
          AND r.data #>> '{_plan_leaf_activation,group}'=$2
          AND t.lease_token=$4::text::uuid AND t.lease_expires_at>clock_timestamp() AND t.lease_owner=$5
          AND t.deleted_at IS NULL AND NOT t.paused AND NOT t.cancel_requested AND t.ai
          AND t.agent_id=r.agent_id AND t.requester_user_id=r.requester_user_id
          AND t.data->'execution_scope'=r.data->'execution_scope' AND t.data #> '{execution_scope,grants}'='[]'
          AND (CASE WHEN $6='summary' THEN t.id=g.id AND cursor.slot=jsonb_array_length(g.plan->'steps')
                    ELSE t.parent_id=g.id AND t.status='EXEC' AND t.data->'plan_step'=to_jsonb(cursor.slot)
                      AND g.lease_token IS NULL AND g.paused AND g.data->'pause_reasons'='[\"plan\"]'::jsonb
                      AND t.objective=g.plan->'steps'->cursor.slot->>'objective'
                      AND t.data->'plan_tools'='[]' AND g.plan->'steps'->cursor.slot->'tools'='[]'
                      AND (CASE WHEN cursor.slot=0 THEN r.data #>> '{_plan_leaf_activation,leaf}'=$3
                                ELSE g.data #>> '{_plan_leaf_activation,child}'=$3
                                  AND g.data->'_plan_leaf_activation'->'step'=to_jsonb(cursor.slot) END)
               END)
          AND proof.id IS NOT NULL AND ($7::text IS NULL OR proof.id=$7) LIMIT 1")
        .bind(root).bind(group).bind(task).bind(lease).bind(WORKER).bind(stage).bind(expected)
        .fetch_optional(&mut **tx).await
}

async fn inside_current_branch(tx: &mut Tx<'_>, root: &str, group: &str) -> Result<bool, Error> {
    query_scalar("SELECT EXISTS(SELECT FROM public.tasks r JOIN public.tasks g ON g.parent_id=r.id
        JOIN public.task_attempts a ON a.task_id=r.id
        WHERE r.id=$1::text::uuid AND g.id=$2::text::uuid AND r.status='PLAN' AND r.plan->'cursor'='0'::jsonb
          AND r.lease_token IS NULL AND r.paused AND r.data->'pause_reasons'='[\"plan\"]'::jsonb
          AND NOT r.cancel_requested AND r.deleted_at IS NULL AND g.status='PLAN' AND NOT g.cancel_requested
          AND g.deleted_at IS NULL AND g.data->'plan_step'='0'::jsonb
          AND r.data #>> '{_plan_leaf_activation,kind}'='initial_group'
          AND r.data #>> '{_plan_leaf_activation,group}'=$2
          AND a.phase='PLAN' AND a.status='WAITING_CHILDREN' AND a.finished_at IS NOT NULL AND a.worker_id=$3
          AND a.data->'native_plan_group_activation'=r.data->'_plan_leaf_activation'
          AND a.data->>'native_plan_graph'=encode(sha256(convert_to(jsonb_build_array(r.objective,r.plan-'cursor')::text,'UTF8')),'hex'))")
        .bind(root).bind(group).bind(WORKER).fetch_one(&mut **tx).await
}

pub(super) async fn completed_group_is_bound(
    tx: &mut Tx<'_>,
    root: &str,
    group: &str,
) -> Result<bool, Error> {
    query_scalar(
        "SELECT EXISTS(SELECT FROM public.tasks t JOIN public.task_attempts a ON a.task_id=t.id
        WHERE t.id=$1::text::uuid AND t.parent_id=$2::text::uuid AND t.status='SUCCESS'
          AND t.lease_token IS NULL AND NOT t.cancel_requested AND t.deleted_at IS NULL
          AND t.execution_result->'success'='true' AND a.phase='PLAN' AND a.status='SUCCESS'
          AND a.worker_id=$3 AND a.finished_at IS NOT NULL
          AND t.data->'_agent_run_identity'=a.data->'agent_run'
          AND a.data #>> '{agent_run,standalone_plan_root}'=$2
          AND a.data #>> '{agent_run,standalone_plan_group}'=$1
          AND a.data #>> '{agent_run,standalone_plan_stage}'='summary')",
    )
    .bind(group)
    .bind(root)
    .bind(WORKER)
    .fetch_one(&mut **tx)
    .await
}

pub(super) async fn advance_inside<W: Wire>(
    tx: &mut Tx<'_>,
    encryption: &ParameterEncryption,
    root: &PgRow,
    group_row: &PgRow,
    outer_step: &Value,
    frozen: &Value,
    last: Option<&Flight>,
) -> Result<Action, Error> {
    let root_id: &str = root.try_get("id")?;
    let group_id: &str = group_row.try_get("id")?;
    let plan: Value = group_row.try_get("plan")?;
    let count = outer_step["steps"]
        .as_array()
        .expect("proved ordinary group")
        .len();
    if plan["steps"] != outer_step["steps"] || !inside_current_branch(tx, root_id, group_id).await?
    {
        return Ok(Action::Idle);
    }
    let descendants = children(tx, group_id, count).await?;
    if !matching_nodes(root, &plan, &descendants, false)? {
        return Ok(Action::Idle);
    }
    advance_node::<W>(
        tx,
        encryption,
        root,
        group_row,
        &descendants,
        Placement::InsideGroup(root_id),
        frozen,
        last,
    )
    .await
}
