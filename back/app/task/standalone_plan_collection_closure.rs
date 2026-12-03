//! Close an exhausted collection through the ordinary leased PLAN synthesis.

use super::*;

pub(super) struct Context<'a> {
    pub root: &'a PgRow,
    pub holder: &'a PgRow,
    pub plan: &'a Value,
    pub frozen: &'a Value,
    pub leaves: &'a [PgRow],
    pub root_children: &'a [PgRow],
    pub discovery: &'a str,
    pub last: Option<&'a Flight>,
    pub root_held: bool,
    pub group_held: bool,
}

fn text_result(root_data: &Value, inventory_uri: &str) -> bool {
    root_data["result_contract"] == json!({"version":2,"requires_document":false,"requires_file":false,"requires_delivery":false})
        && root_data["origin"] != "conversation"
        // The intermediate inventory is exempt from the usual final artifact
        // obligations. No other produced artifact qualifies for this text lane.
        && root_data["working_set"]["resources"].as_array().is_some_and(|resources| resources.iter().all(|resource| {
            resource["state"] != "active" || resource["metadata"]["produced"] != true
                || resource["reference"] == inventory_uri
        }))
}

fn known_cost(plan: &Value) -> bool {
    plan.get("accounted_child_cost")
        .is_none_or(|value| value.as_f64() == Some(0.0))
        && plan.get("failure_task_id").is_none_or(Value::is_null)
}

pub(super) async fn advance<W: Wire>(
    tx: &mut Tx<'_>,
    encryption: &ParameterEncryption,
    context: Context<'_>,
) -> Result<Action, Error> {
    let Context {
        root,
        holder,
        plan,
        frozen,
        leaves,
        root_children,
        discovery,
        last,
        root_held,
        group_held,
    } = context;
    let root_id: &str = root.try_get("id")?;
    let group: &str = holder.try_get("id")?;
    let root_data: Value = root.try_get("data")?;
    let root_plan: Value = root.try_get("plan")?;
    let group_done = holder.try_get::<&str, _>("phase")? == "SUCCESS";
    let Some(uri) = frozen["inventory_uri"].as_str() else {
        return Ok(Action::Idle);
    };
    if !plan_finalization::exhausted_collection(plan)
        || !known_cost(&root_plan)
        || (!group_done && !known_cost(plan))
        || !text_result(&root_data, uri)
        || holder
            .try_get::<Option<&str>, _>("objective")?
            .and_then(prompt)
            .is_none()
    {
        return Ok(Action::Idle);
    }
    let placement = Placement::Collection {
        root: root_id,
        discovery,
    };
    let Ok(evidence) = completed_for(leaves, placement) else {
        return Ok(Action::Idle);
    };
    if !evidence
        .iter()
        .all(|leaf| crate::plan_collection::completed_without_blocker(&leaf["evidence"]))
        || !evidence[0]["evidence"]["tools_used"]
            .as_array()
            .is_some_and(|tools| {
                tools
                    .iter()
                    .all(|tool| matches!(tool.as_str(), Some("file_create" | "file_read")))
            })
    {
        return Ok(Action::Idle);
    }
    let Some(current) = verified_inventory(tx, root, &leaves[0], group).await? else {
        return Ok(Action::Idle);
    };
    if current.uri != uri
        || plan["inventory_uri"] != uri
        || current.document.sha256 != frozen["inventory_sha256"]
        || current.document.operation != frozen["file_operation"]
        || plan["inventory_revision"] != current.document.revision
        || frozen["inventory_revision"] != current.document.revision
        || plan["inventory"] != json!(current.manifest)
    {
        return Ok(Action::Idle);
    }

    if group_done {
        if completed_group(tx, root_id, group).await?.is_none() {
            return Ok(Action::Idle);
        }
        return advance_node::<W>(
            tx,
            encryption,
            root,
            root,
            root_children,
            Placement::AfterCollection { group, plan },
            frozen,
            last,
        )
        .await;
    }
    if !root_held || wave_boundary(tx, root_id, group).await?.is_none() {
        return Ok(Action::Idle);
    }
    if !group_held {
        return advance_node::<W>(
            tx, encryption, root, holder, leaves, placement, frozen, last,
        )
        .await;
    }
    if holder.try_get::<Option<&str>, _>("lease")?.is_some() {
        return Ok(Action::Idle);
    }
    let Some(model) =
        galaris_llm::standalone_responses::model(tx, root.try_get("profile_id")?, false)
            .await?
            .filter(|model| supports_model::<W>(model, frozen) && model_matches(model, frozen))
    else {
        return Ok(Action::Idle);
    };
    let agent = root.try_get("agent_id")?;
    let owner = root.try_get("requester_user_id")?;
    let Some(seconds) = lock_budget(tx, group, agent).await? else {
        return Ok(Action::Idle);
    };
    let lease = scheduler_storage::record_standalone_plan(
        tx,
        group,
        owner,
        holder.try_get("lifecycle_timing")?,
        seconds,
    )
    .await?;
    let current = read_group(tx, root_id, group).await?;
    let flight = new_flight(
        tx,
        root,
        &current,
        Kind::Summary,
        lease,
        &model,
        FlightContext {
            group: Some(group),
            collection: true,
            ..Default::default()
        },
    )
    .await?;
    let current = read_group(tx, root_id, group).await?;
    drive::<W>(
        tx, encryption, root, &current, leaves, None, flight, frozen, placement,
    )
    .await
}

/// A root may reference only the exact terminal Group publication backed by
/// the same PLAN synthesis attempt, never an edited report or another run.
pub(super) async fn completed_group(
    tx: &mut Tx<'_>,
    root: &str,
    group: &str,
) -> Result<Option<String>, Error> {
    query_scalar("SELECT a.id::text FROM public.tasks g JOIN public.task_attempts a ON a.task_id=g.id
      WHERE g.id=$2::text::uuid AND g.parent_id=$1::text::uuid AND g.status='SUCCESS' AND NOT g.paused
        AND g.lease_token IS NULL AND g.deleted_at IS NULL AND NOT g.cancel_requested AND g.execution_result->'success'='true'::jsonb
        AND a.worker_id=$3 AND a.phase='PLAN' AND a.status='SUCCESS' AND a.finished_at IS NOT NULL
        AND a.data->'agent_run'=g.data->'_agent_run_identity'
        AND a.data #>> '{agent_run,standalone_plan_root}'=$1 AND a.data #>> '{agent_run,standalone_plan_group}'=$2
        AND a.data #>> '{agent_run,standalone_plan_stage}'='summary' AND a.data #> '{agent_run,standalone_plan_collection}'='true'::jsonb
        AND a.data->>'native_collection_terminal'=encode(sha256(convert_to(jsonb_build_array(
          g.plan,g.execution_result,g.cost)::text,'UTF8')),'hex')")
        .bind(root).bind(group).bind(WORKER).fetch_optional(&mut **tx).await
}

pub(in super::super) async fn seal_summary(tx: &mut Tx<'_>, flight: &Flight) -> Result<(), Error> {
    let result=query("UPDATE public.task_attempts a SET data=a.data || jsonb_build_object('native_collection_terminal',
      encode(sha256(convert_to(jsonb_build_array(g.plan,g.execution_result,g.cost)::text,'UTF8')),'hex'))
      FROM public.tasks g WHERE g.id=$1::text::uuid AND g.parent_id=$5::text::uuid AND g.status='SUCCESS'
        AND g.lease_token=$2::text::uuid AND g.lease_owner=$4 AND g.lease_expires_at>clock_timestamp()
        AND a.id=$3::text::uuid AND a.task_id=g.id AND a.lease_token=g.lease_token AND a.worker_id=$4
        AND a.phase='PLAN' AND a.status='CLAIMED' AND a.finished_at IS NULL AND a.data->'agent_run'=g.data->'_agent_run_identity'
        AND a.data #> '{agent_run,standalone_plan_collection}'='true'::jsonb
        AND a.data #>> '{agent_run,standalone_plan_stage}'='summary'")
        .bind(&flight.task).bind(&flight.lease).bind(&flight.attempt).bind(WORKER).bind(&flight.root).execute(&mut **tx).await?;
    if result.rows_affected() != 1 {
        return Err(protocol(
            "collection synthesis lost its terminal publication",
        ));
    }
    Ok(())
}

pub(super) async fn summary_proof(
    tx: &mut Tx<'_>,
    root: &str,
    group: &str,
    task: &str,
    lease: &str,
    expected: Option<&str>,
) -> Result<Option<String>, Error> {
    // The target fixes which already-existing Task PLAN proof may authorize
    // the same wire stage. Never submit the Group proof as the root's proof.
    let receipt = if task == group {
        wave_boundary(tx, root, group).await?
    } else if task == root {
        completed_group(tx, root, group).await?
    } else {
        return Ok(None);
    };
    let Some(receipt) =
        receipt.filter(|receipt| expected.is_none_or(|expected| expected == receipt))
    else {
        return Ok(None);
    };
    let live: bool = query_scalar("SELECT EXISTS (SELECT FROM public.tasks r JOIN public.tasks g ON g.parent_id=r.id
      JOIN public.tasks t ON t.id=$3::text::uuid WHERE r.id=$1::text::uuid AND g.id=$2::text::uuid
        AND r.parent_id IS NULL AND r.forced_route='PLAN' AND r.status='PLAN' AND r.deleted_at IS NULL AND NOT r.cancel_requested
        AND g.deleted_at IS NULL AND NOT g.cancel_requested AND g.data->'plan_step'='0'::jsonb
        AND g.plan->'collection'=r.plan #> '{steps,0,collection}' AND g.objective=r.plan #>> '{steps,0,objective}'
        AND g.agent_id=r.agent_id AND g.requester_user_id=r.requester_user_id
        AND g.data->'execution_scope'=r.data->'execution_scope' AND r.data #> '{execution_scope,grants}'='[]'::jsonb
        AND t.status='PLAN' AND NOT t.paused AND t.lease_token=$4::text::uuid AND t.lease_owner=$5
        AND t.lease_expires_at>clock_timestamp()
        AND (CASE WHEN t.id=g.id THEN r.paused AND r.plan->'cursor'='0'::jsonb AND r.lease_token IS NULL
                AND r.data->'pause_reasons'='[\"plan\"]'::jsonb AND (CASE WHEN jsonb_typeof(g.plan->'steps')='array'
                  THEN g.plan #> '{inventory,item_count}'=to_jsonb(jsonb_array_length(g.plan->'steps')-1) ELSE false END)
             ELSE t.id=r.id AND g.status='SUCCESS'
               AND (CASE WHEN jsonb_typeof(r.plan->'steps')='array'
                    THEN r.plan->'cursor'=to_jsonb(jsonb_array_length(r.plan->'steps'))
                       AND (jsonb_array_length(r.plan->'steps')=1 OR (jsonb_array_length(r.plan->'steps')=2
                            AND r.plan->'_native_collection_successor'='true'::jsonb))
                    ELSE false END) END))")
        .bind(root).bind(group).bind(task).bind(lease).bind(WORKER).fetch_one(&mut **tx).await?;
    Ok(live.then_some(receipt))
}
