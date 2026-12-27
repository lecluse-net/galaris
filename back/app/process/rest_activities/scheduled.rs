//! A scheduled occurrence owns its continuation. The shared dispatcher
//! owns only the durable transition from rest_ready to a returned receipt.
pub(in crate::app::process) use super::request::select;
use super::*;
use crate::app::process::{
    execution_plan::Plan, native_launch, simulation::expressions::valid_template,
};
use serde_json::Map;

pub(in crate::app::process) fn valid_config(config: &Value, outputs: &[String]) -> bool {
    config["service_code"]
        .as_str()
        .is_some_and(|s| !s.trim().is_empty())
        && config["request"].is_object()
        && valid_template(&config["request"])
        && config.get("input_mapping").is_none_or(valid_template)
        && config.get("actor").is_none_or(Value::is_string)
        && ["preprocess", "postprocess"]
            .iter()
            .all(|key| config.get(*key).is_none_or(Value::is_string))
        && config
            .get("external_output_typed")
            .is_none_or(Value::is_boolean)
        && config.get("external_output").is_none_or(|template| {
            valid_template(template)
                && template.as_object().is_some_and(|map| {
                    (map.len() == 1 && template["$expr"].is_string())
                        || map.keys().all(|key| outputs.contains(key))
                })
        })
        && config.as_object().is_some_and(|fields| {
            fields.keys().all(|name| {
                matches!(
                    name.as_str(),
                    "service_code"
                        | "request"
                        | "input_mapping"
                        | "external_output"
                        | "external_output_typed"
                        | "actor"
                        | "prompt"
                        | "prompt_media_type"
                        | "dataset_code"
                        | "code"
                        | "preprocess"
                        | "postprocess"
                )
            })
        })
}

pub(super) fn scheduled(row: &Activity) -> bool {
    row.context["native_rest"] == json!(row.attempt)
}

/// The executor and the task are taken from the frozen graph again at
/// dispatch. An imported receipt is never an authorization by itself.
pub(super) async fn executor(tx: &mut Tx<'_>, row: &Activity) -> Result<Option<i32>, sqlx::Error> {
    let Some(plan) = Plan::in_run(&row.snapshot, row.run, row.agent) else {
        return Ok(None);
    };
    let Some(user) = row.requester else {
        return Ok(None);
    };
    let agent = plan.executor(&row.node_key, row.agent);
    if !native_launch::interactive(&row.snapshot)
        || !scheduled(row)
        || plan.rest_continuation(&row.node_key).is_none()
        || !native_launch::still_allowed(tx, row.run, &row.snapshot, true).await?
        || crate::app::agent::lock_active_manager(tx, agent).await? != Some(user)
    {
        return Ok(None);
    }
    Ok(Some(agent))
}

pub(in crate::app::process) async fn launch(
    db: &mut PgConnection,
    run: Uuid,
    node: Uuid,
    task: &Value,
    data: &Value,
    context: &mut Value,
    native: &Value,
) -> Result<bool, sqlx::Error> {
    let intent = if task["config"]["preprocess"].is_string() {
        context["rest_inputs"]
            .as_object()
            .and_then(|ports| Some((ports.clone(), request::build(task, ports)?)))
    } else {
        data.as_object().and_then(|d| request::intent(task, d))
    };
    let Some((ports, prepared)) = intent else {
        return Ok(false);
    };
    let attempt = Uuid::new_v4();
    context["native_rest"] = json!(attempt);
    context["integration_baseline"] = data.clone();
    context["values"] = json!({"data":data,"results":{}});
    sqlx::query(
        "UPDATE public.process_node_runs SET status='waiting',
        started_at=coalesce(started_at,clock_timestamp()),context=$2 WHERE id=$1",
    )
    .bind(node)
    .bind(&*context)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,'{native}',$2),
        updated_at=clock_timestamp() WHERE id=$1",
    )
    .bind(run)
    .bind(native)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO public.process_node_attempts(id,node_run_id,number,status,input,receipt)
        VALUES($1,$2,1,'rest_ready',$3,$4)",
    )
    .bind(attempt)
    .bind(node)
    .bind(Value::Object(ports))
    .bind(json!({"request":prepared}))
    .execute(&mut *db)
    .await?;
    super::wake(db).await?;
    crate::app::process::realtime::updated(db, run, crate::app::process::realtime::Status::Running)
        .await?;
    Ok(true)
}

pub(super) async fn notify(db: &mut PgConnection, run: Uuid) -> Result<(), sqlx::Error> {
    crate::core::websocket::notify(db, "process.wake", None, json!({"id":run})).await
}

pub(in crate::app::process) async fn result(
    db: &mut PgConnection,
    node: Uuid,
    graph: &Value,
    task: &Value,
    context: &Value,
) -> Result<Result<Map<String, Value>, &'static str>, sqlx::Error> {
    let Ok(id) = serde_json::from_value::<Uuid>(context["native_rest"].clone()) else {
        return Ok(Err("invalid_rest_transition"));
    };
    let attempt: Option<(String, Value)> = sqlx::query_as(
        "SELECT status,coalesce(receipt,'null'::jsonb)
        FROM public.process_node_attempts WHERE id=$1 AND node_run_id=$2 FOR UPDATE",
    )
    .bind(id)
    .bind(node)
    .fetch_optional(&mut *db)
    .await?;
    let Some((status, receipt)) = attempt else {
        return Ok(Err("invalid_rest_transition"));
    };
    if status == "started" {
        return Ok(Err("effect_outcome_unknown"));
    }
    if status != "returned" {
        return Ok(Err("node_failed"));
    }
    let output = &receipt["output"];
    Ok(integration::returned(graph, task, output))
}

pub(in crate::app::process) async fn complete(
    db: &mut PgConnection,
    node: Uuid,
    patch: &Map<String, Value>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.process_node_attempts SET status='completed',receipt=$2,
        finished_at=clock_timestamp() WHERE node_run_id=$1 AND status='returned'",
    )
    .bind(node)
    .bind(json!(patch))
    .execute(db)
    .await?;
    Ok(())
}
