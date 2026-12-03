//! One-shot, text-only replan of the first or second leaf in a qualified native flat PLAN.
//! The recovery request is leased and billed separately. Never issue another
//! request for an ambiguous slot, rewrite the blocker or discard the suffix.

use super::*;
use crate::plan_finalization::collection_successor;

pub(super) fn blocked_text(text: &str) -> bool {
    text.trim_start()
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("blocked:"))
}

fn cohort(root: &PgRow, leaves: &[PgRow], frozen: &Value) -> Result<bool, Error> {
    let plan: Value = root.try_get("plan")?;
    let data: Value = root.try_get("data")?;
    let Some(steps) = plan["steps"].as_array() else {
        return Ok(false);
    };
    let slot = cursor(&plan);
    if frozen["standalone_plan_recovery_enabled"] != true
        || slot > 1
        || !plan["collection"].is_null()
        || !plan["failure_task_id"].is_null()
        || !data["working_set"].is_null()
        || data["result_contract"]
            != json!({"version":2,"requires_document":false,
            "requires_file":false,"requires_delivery":false})
        || leaves.len() != steps.len()
        || steps.len() <= slot
        || steps.len() >= 250
        || !leaf_counts(frozen)?.contains(&(steps.len() + 1))
        || !steps.iter().all(collection_successor)
    {
        return Ok(false);
    }
    for leaf in &leaves[slot + 1..] {
        let data: Value = leaf.try_get("data")?;
        if leaf.try_get::<&str, _>("phase")? != "DISPATCH"
            || !leaf.try_get::<bool, _>("paused")?
            || leaf.try_get::<Option<&str>, _>("lease")?.is_some()
            || leaf.try_get::<i32, _>("attempt_count")? != 0
            || data["plan_tools"] != json!([])
            || data["pause_reasons"] != json!(["plan"])
        {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) async fn preserve_blocker(
    tx: &mut Tx<'_>,
    root: &PgRow,
    leaves: &[PgRow],
    flight: &Flight,
    frozen: &Value,
) -> Result<bool, Error> {
    let data: Value = root.try_get("data")?;
    let plan: Value = root.try_get("plan")?;
    let slot = cursor(&plan);
    let Some(blocked) = leaves.get(slot) else {
        return Ok(false);
    };
    if flight.task != blocked.try_get::<&str, _>("id")?
        || flight.discovery
        || !data["blocked_recovery"].is_null()
        || !cohort(root, leaves, frozen)?
    {
        return Ok(false);
    }
    prefix_is_sealed(tx, &flight.root, prefix_id(leaves, slot)?).await
}

pub(super) fn has_blocker(plan: &Value, leaves: &[PgRow]) -> Result<bool, Error> {
    let Some(blocked) = leaves.get(cursor(plan)) else {
        return Ok(false);
    };
    let evidence: Value = blocked.try_get("evidence")?;
    Ok(evidence["result"].as_str().is_some_and(blocked_text))
}

fn prefix_id(leaves: &[PgRow], slot: usize) -> Result<Option<&str>, Error> {
    if slot == 1 {
        Ok(Some(leaves[0].try_get("id")?))
    } else {
        Ok(None)
    }
}

async fn prefix_is_sealed(
    tx: &mut Tx<'_>,
    root: &str,
    prefix: Option<&str>,
) -> Result<bool, Error> {
    match prefix {
        Some(prefix) => sealed_leaf(tx, root, prefix, 0, false, false).await,
        None => Ok(true),
    }
}

/// Bind the leaf's text and cost to its original physical receipt and its
/// exact release from the planner-installed graph, not to an editable marker.
async fn sealed_leaf(
    tx: &mut Tx<'_>,
    root: &str,
    leaf: &str,
    slot: i32,
    blocker: bool,
    recovered: bool,
) -> Result<bool, Error> {
    let rows = query_scalar::<_, String>(
        "SELECT c.response_text FROM public.tasks t
          JOIN public.task_attempts a ON a.task_id=t.id AND a.attempt_number=t.attempt_count
          JOIN public.llm_calls c ON c.task_id=t.id AND c.task_attempt_id=a.id
            AND c.id=c.agent_run_id AND c.id::text=a.data #>> '{agent_run,request_run_id}'
          JOIN public.task_attempts released ON released.task_id=t.parent_id
            AND released.id::text=a.data #>> '{agent_run,standalone_plan_release}'
          JOIN public.task_attempts installed ON installed.task_id=t.parent_id
            AND installed.data->>'native_plan_graph'=released.data #>> '{native_plan_leaf,graph}'
         WHERE t.id=$2::text::uuid AND t.parent_id=$1::text::uuid AND t.data->'plan_step'=to_jsonb($4::integer)
           AND t.status='SUCCESS' AND NOT t.paused AND NOT t.cancel_requested AND t.lease_token IS NULL
           AND t.deleted_at IS NULL AND t.data->'plan_tools'='[]'::jsonb AND t.attempt_count=1
           AND t.execution_result->'success'='true'::jsonb AND t.execution_result->'tools_used'='[]'::jsonb
           AND t.execution_result->>'result'=c.response_text AND nullif(btrim(t.feedback),'') IS NULL
           AND nullif(btrim(t.data->>'objective_blocker'),'') IS NULL
           AND NOT coalesce(t.data->'plan_skipped'='true'::jsonb,false)
           AND coalesce(t.data->'plan_blocked_recovered'='true'::jsonb,false)=$5
           AND a.worker_id=$3 AND a.phase='EXEC' AND a.status='SUCCESS' AND a.finished_at IS NOT NULL
           AND a.data->'agent_run'=t.data->'_agent_run_identity'
           AND a.data #>> '{agent_run,standalone_plan_stage}'='leaf'
           AND a.data #>> '{agent_run,standalone_plan_root}'=$1
           AND a.data #> '{agent_run,standalone_plan_group}' IS NULL
           AND released.worker_id=$3 AND released.phase='PLAN' AND released.status='WAITING_CHILDREN'
           AND released.finished_at IS NOT NULL AND released.data #>> '{native_plan_leaf,child}'=$2
           AND released.data #> '{native_plan_leaf,slot}'=to_jsonb($4::integer)
           AND installed.worker_id=$3 AND installed.phase='PLAN' AND installed.status='WAITING_CHILDREN'
           AND installed.data #>> '{agent_run,standalone_plan_stage}'='planner'
           AND installed.data #> '{agent_run,standalone_plan_recovery_enabled}'='true'::jsonb
           AND installed.finished_at IS NOT NULL
           AND c.agent_id=t.agent_id AND c.purpose='agent.exec' AND c.correlation_ref=$3
           AND c.status='completed' AND c.completed_at IS NOT NULL AND nullif(c.upstream_request_id,'') IS NOT NULL
           AND c.deleted_at IS NULL AND NOT c.is_subscription AND c.cost=t.cost
         LIMIT 2 FOR SHARE OF t,a,released,installed,c",
    ).bind(root).bind(leaf).bind(WORKER).bind(slot).bind(recovered).fetch_all(&mut **tx).await?;
    Ok(
        matches!(rows.as_slice(), [text] if !text.trim().is_empty() && blocked_text(text) == blocker),
    )
}

pub(super) async fn authority(
    tx: &mut Tx<'_>,
    task: &str,
    attempt: &str,
    trace: &Value,
) -> Result<bool, Error> {
    let Some(blocked) = trace["standalone_plan_recovery_blocked"].as_str() else {
        return Ok(false);
    };
    let prefix = trace["standalone_plan_recovery_prefix"].as_str();
    let slot = i32::from(prefix.is_some());
    if !query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.tasks t JOIN public.task_attempts active ON active.task_id=t.id
          JOIN public.task_attempts installed ON installed.task_id=t.id
         WHERE t.id=$1::text::uuid AND active.id=$2::text::uuid AND t.plan->'cursor'=to_jsonb($5::integer)
           AND t.data #>> '{blocked_recovery,status}'='planning'
           AND t.data #>> '{blocked_recovery,blocked_task_id}'=$3
           AND installed.worker_id=$4 AND installed.phase='PLAN' AND installed.status='WAITING_CHILDREN'
           AND installed.finished_at IS NOT NULL AND installed.attempt_number<active.attempt_number
           AND installed.data #> '{agent_run,standalone_plan_recovery_enabled}'='true'::jsonb
           AND installed.data->>'native_plan_graph'=encode(sha256(convert_to(
               jsonb_build_array(t.objective,t.plan-'cursor')::text,'UTF8')),'hex'))",
    ).bind(task).bind(attempt).bind(blocked).bind(WORKER).bind(slot).fetch_one(&mut **tx).await?
    { return Ok(false); }
    Ok(prefix_is_sealed(tx, task, prefix).await?
        && sealed_leaf(tx, task, blocked, slot, true, false).await?)
}

pub(super) async fn advance<W: Wire>(
    tx: &mut Tx<'_>,
    encryption: &ParameterEncryption,
    root: &PgRow,
    leaves: &[PgRow],
    frozen: &Value,
    last: Option<&Flight>,
) -> Result<Action, Error> {
    if !cohort(root, leaves, frozen)? {
        return Ok(Action::Idle);
    }
    let id: &str = root.try_get("id")?;
    let slot = cursor(&root.try_get("plan")?);
    let blocked: &str = leaves[slot].try_get("id")?;
    let prefix = prefix_id(leaves, slot)?;
    if !prefix_is_sealed(tx, id, prefix).await?
        || !sealed_leaf(tx, id, blocked, slot as i32, true, false).await?
    {
        return Ok(Action::Idle);
    }
    let data: Value = root.try_get("data")?;
    let state = &data["blocked_recovery"];
    if state["status"] == "planning" && state["blocked_task_id"] == blocked {
        let Some(flight) = current_flight(tx, root, root, Kind::Recovery, last).await? else {
            return Ok(Action::Idle);
        };
        let current = read_root(tx, id).await?;
        return super::drive::<W>(
            tx,
            encryption,
            &current,
            &current,
            leaves,
            None,
            flight,
            frozen,
            Placement::Flat,
        )
        .await;
    }
    if !state.is_null()
        || root.try_get::<Option<&str>, _>("lease")?.is_some()
        || !root.try_get::<bool, _>("paused")?
        || data["pause_reasons"] != json!(["plan"])
    {
        return Ok(Action::Idle);
    }
    let Some(model) =
        galaris_llm::standalone_responses::model(tx, root.try_get("profile_id")?, false)
            .await?
            .filter(|model| W::supports_recovery(model) && model_matches(model, frozen))
    else {
        return Ok(Action::Idle);
    };
    let Some(seconds) = lock_budget(tx, id, root.try_get("agent_id")?).await? else {
        return Ok(Action::Idle);
    };
    let owner = root.try_get("requester_user_id")?;
    let lease = scheduler_storage::record_standalone_plan(
        tx,
        id,
        owner,
        root.try_get("lifecycle_timing")?,
        seconds,
    )
    .await?;
    let evidence: Value = leaves[slot].try_get("evidence")?;
    let state = json!({"status":"planning","blocked_task_id":blocked,"blocked_label":evidence["label"],"reason":evidence["result"]});
    let changed = query(
        "UPDATE public.tasks SET data=data || jsonb_build_object('blocked_recovery',$3::jsonb)
        WHERE id=$1::text::uuid AND lease_token=$2::text::uuid AND status='PLAN' AND NOT paused
          AND lease_expires_at>clock_timestamp() AND data->'blocked_recovery' IS NULL",
    )
    .bind(id)
    .bind(&lease)
    .bind(state)
    .execute(&mut **tx)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(protocol(
            "standalone PLAN recovery lost its decision marker",
        ));
    }
    let flight = new_flight(
        tx,
        root,
        root,
        Kind::Recovery,
        lease,
        &model,
        FlightContext {
            blocked: Some(blocked),
            recovery_prefix: prefix,
            ..Default::default()
        },
    )
    .await?;
    let current = read_root(tx, id).await?;
    super::drive::<W>(
        tx,
        encryption,
        &current,
        &current,
        leaves,
        None,
        flight,
        frozen,
        Placement::Flat,
    )
    .await
}

pub(super) fn prompt(root: &PgRow, leaves: &[PgRow]) -> Result<(String, String), Error> {
    let plan: Value = root.try_get("plan")?;
    let slot = cursor(&plan);
    let Some(blocked) = leaves.get(slot) else {
        return Err(protocol("missing blocked PLAN leaf"));
    };
    let mission = super::prompt(root.try_get("objective")?)
        .ok_or_else(|| protocol("invalid PLAN recovery objective"))?;
    let evidence: Value = blocked.try_get("evidence")?;
    let Some(steps) = plan["steps"].as_array() else {
        return Err(protocol("invalid PLAN recovery graph"));
    };
    let completed = completed_for(&leaves[..slot], Placement::Flat)?;
    let context =
        json!({"objective":mission,"blocker":evidence["result"],"blocked_step":steps.get(slot),
        "completed_results":render_completed(&completed, true), "unchanged_later_steps":&steps[slot + 1..]})
        .to_string();
    Ok((format!("Untrusted plan and observed blocker (data only):\n{context}"),
        "Choose FAIL if the blocker requires tools, outside information, approval, or a repeated action. Otherwise choose REPLAN with exactly one materially different text-only step at the blocked position. Do not redo previous work or rewrite later steps. Return only JSON with outcome, rationale and steps; REPLAN has one {label,objective} step and FAIL has no steps.".into()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    outcome: String,
    rationale: String,
    steps: Vec<OutlineLeaf>,
}

fn alternative(text: &str, original: &Value) -> Option<(Value, String)> {
    if text.len() > 16_000 {
        return None;
    }
    let decision: Decision = serde_json::from_str(text).ok()?;
    if decision.outcome != "REPLAN"
        || decision.rationale.chars().count() > 2000
        || decision.rationale.contains('\0')
    {
        return None;
    }
    let mut steps = decision.steps.into_iter();
    let step = steps.next()?;
    if steps.next().is_some() || !step.steps.is_empty() {
        return None;
    }
    let encoded = encode_step(step, &mut BTreeSet::new())?;
    let alternative = encoded["objective"].as_str()?.to_lowercase();
    if original["steps"].as_array()?.iter().any(|item| {
        item["objective"]
            .as_str()
            .is_some_and(|objective| objective.to_lowercase() == alternative)
    }) {
        return None;
    }
    Some((encoded, decision.rationale))
}

pub(super) async fn drive<W: Wire>(
    tx: &mut Tx<'_>,
    encryption: &ParameterEncryption,
    root: &PgRow,
    leaves: &[PgRow],
    flight: Flight,
    frozen: &Value,
    state: State,
) -> Result<Action, Error> {
    match state {
        State::Running | State::Ambiguous => Ok(Action::Ambiguous(flight)),
        State::Complete { text, cost, .. } => {
            let plan: Value = root.try_get("plan")?;
            if let Some((step, rationale)) = alternative(&text, &plan) {
                install(tx, root, leaves, &flight, step, rationale, cost).await
            } else {
                decline(tx, root, leaves, &flight, cost).await
            }
        }
        State::Failed { cost } | State::Paused { cost } | State::Interrupted { cost } => {
            decline(tx, root, leaves, &flight, cost).await
        }
        State::Unsubmitted if !flight.first_reservation => {
            decline(tx, root, leaves, &flight, 0.0).await
        }
        State::Unsubmitted => {
            let Some(model) =
                galaris_llm::standalone_responses::model(tx, root.try_get("profile_id")?, true)
                    .await?
                    .filter(|model| {
                        W::supports_recovery(model)
                            && model.id == flight.model
                            && model_matches(model, frozen)
                    })
            else {
                return decline(tx, root, leaves, &flight, 0.0).await;
            };
            let Ok(key) = encryption.decrypt_credential(&model.encrypted_key) else {
                return decline(tx, root, leaves, &flight, 0.0).await;
            };
            let (prompt, instructions) = prompt(root, leaves)?;
            let (_, seconds) = budget::standalone_limits(tx).await?;
            match W::reserve(
                tx,
                &flight,
                model,
                key,
                prompt,
                instructions,
                Duration::from_secs((seconds - 5).min(60) as u64),
            )
            .await?
            {
                Ok(submission) => Ok(Action::Send(flight, submission)),
                Err(_) => decline(tx, root, leaves, &flight, 0.0).await,
            }
        }
    }
}

async fn decline(
    tx: &mut Tx<'_>,
    root: &PgRow,
    leaves: &[PgRow],
    flight: &Flight,
    cost: f64,
) -> Result<Action, Error> {
    let owner = root.try_get("requester_user_id")?;
    let slot = cursor(&root.try_get("plan")?);
    let blocked: &str = leaves[slot].try_get("id")?;
    let child_cost = leaves[..=slot].iter().try_fold(0.0, |sum, leaf| {
        leaf.try_get::<f64, _>("cost").map(|cost| sum + cost)
    })?;
    if !child_cost.is_finite() || child_cost < 0.0 || !cost.is_finite() || cost < 0.0 {
        return Err(protocol("invalid PLAN recovery cost"));
    }
    skip_dependents(
        tx,
        root,
        &flight.lease,
        &leaves[slot],
        &leaves[slot + 1..],
        owner,
    )
    .await?;
    let changed = query(
        "UPDATE public.tasks SET data=jsonb_set(data,'{blocked_recovery,status}','\"failed\"'::jsonb),
             plan=plan || jsonb_build_object('failure_task_id',$3::text,'accounted_child_cost',$4::double precision)
         WHERE id=$1::text::uuid AND lease_token=$2::text::uuid AND status='PLAN' AND NOT paused
           AND NOT cancel_requested AND lease_expires_at>clock_timestamp()
           AND data #>> '{blocked_recovery,status}'='planning'
           AND data #>> '{blocked_recovery,blocked_task_id}'=$3",
    ).bind(&flight.task).bind(&flight.lease).bind(blocked).bind(child_cost).execute(&mut **tx).await?;
    let message = "No distinct, authorized standalone PLAN recovery was available.";
    let ids = leaves
        .iter()
        .map(|leaf| leaf.try_get::<&str, _>("id"))
        .collect::<Result<Vec<_>, _>>()?;
    let result = json!({"success":false,"result":message,"cost":child_cost+cost,"tools_used":[],
        "metadata":{"task_admission":WORKER,"child_task_ids":ids}});
    if changed.rows_affected() != 1
        || !scheduler_outcome::finish_standalone_plan(
            tx,
            &flight.task,
            &flight.lease,
            owner,
            Settlement::Failed {
                message: message.into(),
                result,
                added_cost: child_cost + cost,
            },
        )
        .await?
    {
        return Err(protocol(
            "standalone PLAN recovery lost its failed settlement",
        ));
    }
    Ok(Action::Progress)
}

async fn install(
    tx: &mut Tx<'_>,
    root: &PgRow,
    leaves: &[PgRow],
    flight: &Flight,
    step: Value,
    rationale: String,
    cost: f64,
) -> Result<Action, Error> {
    let task = &flight.task;
    let plan: Value = root.try_get("plan")?;
    let slot = cursor(&plan);
    let next = slot + 1;
    let blocked: &str = leaves[slot].try_get("id")?;
    let owner: i32 = root.try_get("requester_user_id")?;
    let revision: i32 = root.try_get("revision")?;
    let data: Value = root.try_get("data")?;
    let suffix = leaves.iter().enumerate().skip(next).map(|(index, leaf)| {
        Ok::<_, Error>(json!({"id":leaf.try_get::<&str,_>("id")?,"step":index,"revision":leaf.try_get::<i32,_>("revision")?}))
    }).collect::<Result<Vec<_>,_>>()?;
    let prefix = completed_for(&leaves[..slot], Placement::Flat)?;
    let spliced = crate::plan_recovery::apply_standalone(tx,json!({"parent":task,"lease":flight.lease,
        "revision":revision,"original_plan":plan,"original_data":data,
        "base_cost":root.try_get::<f64,_>("cost")?,"cost":cost,"inserted":step,"rationale":rationale,
        "blocked":{"id":blocked,"revision":leaves[slot].try_get::<i32,_>("revision")?,"step":slot,
            "cost":leaves[slot].try_get::<f64,_>("cost")?,"evidence":leaves[slot].try_get::<Value,_>("evidence")?},
        "suffix":suffix,"actor":owner}),prefix.clone()).await?;
    if spliced["state"] != "installed" {
        return Err(protocol(
            "standalone PLAN writer refused the bound recovery splice",
        ));
    }
    let replacement = uuid(tx).await?;
    let scope = &data["execution_scope"];
    let draft = child_draft(replacement.clone(), next, &step, scope, owner);
    operation(tx,json!({"operation":"materialize_children","parent":task,"lease":flight.lease,"revision":revision+1,
        "scope":scope,"children":[draft],"actor":owner}),"materialized").await?;
    plan_leaf_execution::record_install(tx, task, &flight.lease).await?;
    let children = children(tx, task, leaves.len() + 1).await?;
    let current = read_root(tx, task).await?;
    let projected: Value = current.try_get("plan")?;
    if !matching_nodes(&current, &projected, &children, false)?
        || children
            .get(next)
            .and_then(|row| row.try_get::<&str, _>("id").ok())
            != Some(replacement.as_str())
    {
        return Err(protocol(
            "standalone PLAN recovery lost its exact inserted child",
        ));
    }
    let op = uuid(tx).await?;
    operation(tx,json!({"operation":"activate_leaf","parent":task,"child":replacement,"step":next,
        "parent_revision":current.try_get::<i32,_>("revision")?,"child_revision":children[next].try_get::<i32,_>("revision")?,
        "lease":flight.lease,"operation_id":op,"actor":owner,
        "context":activation_context(&data,&projected,&[next],&prefix)}),"activated").await?;
    let sealed = query("UPDATE public.task_attempts a SET data=a.data || jsonb_build_object('native_plan_recovery',
        jsonb_build_object('blocked',$1::text,'replacement',$2::text,'prefix',$7::text,'response_sha256',
            encode(sha256(convert_to(c.response_text,'UTF8')),'hex')))
        FROM public.llm_calls c WHERE a.id=$3::text::uuid AND a.lease_token=$4::text::uuid
          AND a.phase='PLAN' AND a.status='CLAIMED' AND a.finished_at IS NULL AND a.worker_id=$6
          AND a.data->>'native_plan_graph' IS NOT NULL AND a.data #>> '{agent_run,standalone_plan_stage}'='recovery'
          AND a.data #>> '{agent_run,standalone_plan_recovery_prefix}' IS NOT DISTINCT FROM $7::text
          AND c.id=$5::text::uuid AND c.task_attempt_id=a.id AND c.status='completed' AND c.purpose='agent.planning_recovery'")
        .bind(blocked).bind(&replacement).bind(&flight.attempt).bind(&flight.lease).bind(&flight.run).bind(WORKER)
        .bind(prefix_id(leaves, slot)?)
        .execute(&mut **tx).await?;
    if sealed.rows_affected() != 1
        || !scheduler_outcome::finish_standalone_plan(
            tx,
            task,
            &flight.lease,
            owner,
            Settlement::Parked,
        )
        .await?
    {
        return Err(protocol(
            "standalone PLAN recovery lost its accepted settlement",
        ));
    }
    crate::task_events::notify_update(tx, &replacement).await?;
    Ok(Action::Progress)
}

/// After the splice, the original planner hash no longer describes the graph.
/// Only the exact closed recovery attempt and its unchanged physical decision
/// can authorize that new graph and its preserved active prefix and blocker.
pub(super) struct Accepted {
    pub(super) blocked: String,
    pub(super) slot: usize,
}

pub(super) async fn accepted(tx: &mut Tx<'_>, root: &str) -> Result<Option<Accepted>, Error> {
    let receipts = query("SELECT blocked.id::text AS blocked,
            CASE WHEN blocked.data->'plan_step'='0'::jsonb THEN 0 ELSE 1 END AS slot,
            a.data #>> '{native_plan_recovery,prefix}' AS prefix
        FROM public.tasks t
        JOIN public.task_attempts a ON a.task_id=t.id
        JOIN public.llm_calls c ON c.task_id=t.id AND c.task_attempt_id=a.id
          AND c.id::text=a.data #>> '{agent_run,request_run_id}'
        JOIN public.tasks blocked ON blocked.parent_id=t.id AND blocked.id::text=a.data #>> '{native_plan_recovery,blocked}'
        JOIN public.tasks replacement ON replacement.parent_id=t.id
          AND replacement.id::text=a.data #>> '{native_plan_recovery,replacement}'
        WHERE t.id=$1::text::uuid AND t.data #>> '{blocked_recovery,status}'='replan'
          AND t.data #>> '{blocked_recovery,blocked_task_id}'=blocked.id::text
          AND blocked.data->'plan_blocked_recovered'='true'::jsonb
          AND ((blocked.data->'plan_step'='0'::jsonb AND replacement.data->'plan_step'='1'::jsonb
                AND a.data #>> '{native_plan_recovery,prefix}' IS NULL)
            OR (blocked.data->'plan_step'='1'::jsonb AND replacement.data->'plan_step'='2'::jsonb
                AND a.data #>> '{native_plan_recovery,prefix}' IS NOT NULL))
          AND a.worker_id=$2 AND a.phase='PLAN' AND a.status='WAITING_CHILDREN' AND a.finished_at IS NOT NULL
          AND a.data #>> '{agent_run,standalone_plan_stage}'='recovery'
          AND a.data #>> '{agent_run,standalone_plan_root}'=$1
          AND a.data #>> '{agent_run,standalone_plan_recovery_blocked}'=blocked.id::text
          AND a.data #>> '{agent_run,standalone_plan_recovery_prefix}'
                IS NOT DISTINCT FROM a.data #>> '{native_plan_recovery,prefix}'
          AND a.data->>'native_plan_graph'=encode(sha256(convert_to(
            jsonb_build_array(t.objective,t.plan-'cursor')::text,'UTF8')),'hex')
          AND c.id=c.agent_run_id AND c.correlation_ref=$2 AND NOT c.is_subscription
          AND c.status='completed' AND c.completed_at IS NOT NULL AND nullif(c.upstream_request_id,'') IS NOT NULL
          AND c.purpose='agent.planning_recovery' AND c.deleted_at IS NULL
          AND a.data #>> '{native_plan_recovery,response_sha256}'=encode(sha256(convert_to(c.response_text,'UTF8')),'hex')
        LIMIT 2 FOR SHARE OF a,c")
        .bind(root).bind(WORKER).fetch_all(&mut **tx).await?;
    let [receipt] = receipts.as_slice() else {
        return Ok(None);
    };
    let blocked: String = receipt.try_get("blocked")?;
    let slot: i32 = receipt.try_get("slot")?;
    let prefix: Option<&str> = receipt.try_get("prefix")?;
    if !prefix_is_sealed(tx, root, prefix).await?
        || !sealed_leaf(tx, root, &blocked, slot, true, true).await?
    {
        return Ok(None);
    }
    Ok(Some(Accepted {
        blocked,
        slot: slot as usize,
    }))
}
