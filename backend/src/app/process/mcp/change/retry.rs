//! A retry launches the latest saved local definition. Only explicit start
//! variables from the old frozen graph are eligible as caller inputs.
use super::*;
use crate::app::process::{execution_plan::Plan, scheduled_admission};
use sha2::{Digest, Sha256};

async fn resolve(
    tx: &mut Tx<'_>,
    agent: i32,
    level: &str,
    op: Change,
    args: &Value,
    operation: Uuid,
) -> Result<(Value, Value), InferenceError> {
    let id = run_id(&args["run_id"])?;
    let admin = op == Change::AdminRetry;
    let (definition,launcher,workflow,status,input,frozen):(i32,i32,String,String,Value,Value)=sqlx::query_as(
        "SELECT r.process_id,r.launcher_agent_id,d.engine_process_id,r.status,r.input,r.launch_snapshot
          FROM public.process_runs r JOIN public.process_definitions d ON d.id=r.process_id
          WHERE r.id=$1 AND r.deleted_at IS NULL AND r.engine_code='galaris' AND r.parent_run_id IS NULL
          AND r.await_work_id IS NULL AND (NOT $2 OR r.work_id IS NULL)
          AND (r.status IN ('error','cancelled') OR (NOT $2 AND r.status='success'))
          AND d.deleted_at IS NULL AND d.agent_id=r.launcher_agent_id AND NOT d.archived
          AND (r.launch_snapshot->>'mcp_dispatch_runtime'='rust' OR r.launch_snapshot->>'calendar_dispatch_runtime'='rust')
          AND r.engine_metadata#>>'{native,execution_profile}'=$3 FOR UPDATE OF r NOWAIT")
        .bind(id).bind(admin).bind(scheduled_admission::PROFILE).fetch_optional(&mut **tx).await.map_err(database)?.ok_or(DENIED)?;
    if (!admin && agent != launcher)
        || frozen["input"] != input
        || frozen["workflow_id"] != workflow
        || frozen["files"] != json!([])
        || [
            "called_process",
            "compensation_source",
            "start_message",
            "start_signal",
            "actor_assignments",
            "parallel_start_receipts",
            "bpmn_participant",
            "start_message_route",
        ]
        .iter()
        .any(|key| !frozen[*key].is_null())
    {
        return Err(DENIED);
    }
    let previous = Plan::from_frozen(&frozen["definition"]["graph"])
        .filter(Plan::is_local)
        .ok_or(DENIED)?;
    let mut launch_input = Map::new();
    for key in previous.selected_inputs() {
        launch_input.insert(key.clone(), input.get(key).ok_or(DENIED)?.clone());
    }
    let key = if admin {
        format!("retry:{id}:{}", operation.simple())
    } else {
        args["idempotency_key"].as_str().ok_or(INVALID)?.to_owned()
    };
    let launch = json!({"agent_id":launcher,"workflow_id":workflow,"input":launch_input,"typed_values":true,
         "start_event_id":frozen["start_event_id"],"idempotency_key":key});
    let mut state = start::snapshot(
        tx,
        agent,
        level,
        if admin {
            Change::AdminStart
        } else {
            Change::Start
        },
        &launch,
    )
    .await?;
    if state["definition"] != definition {
        return Err(DENIED);
    }
    state["retry"] = json!({"id":id,"status":status,"level":level,"snapshot":format!("{:x}",Sha256::digest(frozen.to_string()))});
    Ok((launch, state))
}

pub(super) async fn snapshot(
    tx: &mut Tx<'_>,
    agent: i32,
    level: &str,
    op: Change,
    args: &Value,
    operation: Uuid,
) -> Result<Value, InferenceError> {
    Ok(resolve(tx, agent, level, op, args, operation).await?.1)
}

pub(super) async fn apply(
    tx: &mut Tx<'_>,
    op: Change,
    args: &Value,
    before: &Value,
    work: Option<Uuid>,
    operation: Uuid,
) -> Result<Value, InferenceError> {
    let (launch, current) = resolve(
        tx,
        integer(&before["agent"])?,
        before["retry"]["level"].as_str().ok_or(DENIED)?,
        op,
        args,
        operation,
    )
    .await?;
    if &current != before {
        return Err(DENIED);
    }
    let admin = op == Change::AdminRetry;
    let result = start::apply(tx, &launch, before, if admin { None } else { work }).await?;
    if admin {
        let id = run_id(&args["run_id"])?;
        let new_id = run_id(&result["run_id"])?;
        scheduled_admission::event(
            tx,
            id,
            &format!("retry:{new_id}"),
            "galaris",
            "run.retried",
            json!({"new_run_id":new_id}),
        )
        .await
        .map_err(database)?;
    }
    Ok(result)
}
