//! Durable execution for local and model-backed processes.
//! Each transition commits the marking and its journal together.

mod activities;
mod broker;
mod imports;
mod python;
mod rest;
mod schedule;
mod wait;
mod timer_cycle;

pub use schedule::wakeup;
use crate::core::crypto::Encryption;
use std::time::Duration;

use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, PgPool};
#[cfg(test)]
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    execution_plan::{Plan, Transition, branch_receipt},
    realtime::{self, Status},
    scheduled_admission::{PROFILE, event, visible_definition},
};

#[derive(FromRow)]
struct Run {
    id: Uuid,
    process_id: i32,
    launcher_agent_id: i32,
    status: String,
    launch_snapshot: Value,
    engine_metadata: Value,
    input: Value,
    data: Value,
}

#[derive(FromRow)]
struct Node {
    id: Uuid,
    node_key: String,
    admission_order: i64,
    context: Value,
    started: bool,
    waiting: bool,
}

#[cfg(test)]
pub async fn serve(pool: PgPool, shutdown: CancellationToken) {
    serve_with_key(pool, shutdown, None).await
}
pub use schedule::serve_with_key;

// Returned only after committing the transaction. A released run is either
// terminal or waiting for a durable event (Work, model, human, debugger, REST).
enum Next {
    Import(Box<Run>, usize),
    Ready,
    After(Duration),
    Release,
}

const ELIGIBLE: &str = "FROM public.process_runs r WHERE r.status IN ('queued','running') AND r.deleted_at IS NULL
           AND r.engine_code='galaris' AND (r.launch_snapshot->>'calendar_dispatch_runtime'='rust'
                OR r.launch_snapshot->>'event_dispatch_runtime'='rust'
                OR r.launch_snapshot->>'mcp_dispatch_runtime'='rust' OR r.launch_snapshot->>'http_dispatch_runtime'='rust')
           AND (r.engine_metadata#>>'{native,execution_profile}'=$1
             OR CASE WHEN r.launch_snapshot->'native_import'='true'::jsonb
                     THEN jsonb_array_length(r.launch_snapshot->'files') >
                        coalesce((r.engine_metadata#>>'{native,imported}')::bigint,0)
                     ELSE false END)
           AND r.engine_metadata#>>'{native,wait_refresh_at}' IS DISTINCT FROM 'infinity'
           AND (r.engine_metadata#>'{native,cancel_requested}') IS DISTINCT FROM 'true'::jsonb
           AND ((r.engine_metadata#>'{native,paused}') IS DISTINCT FROM 'true'::jsonb
               OR (r.engine_metadata#>'{native,step_pending}') IS NOT DISTINCT FROM 'true'::jsonb)
           AND NOT EXISTS (
               SELECT FROM public.process_node_runs n
               JOIN public.process_node_attempts a ON a.node_run_id=n.id
               WHERE n.run_id=r.id AND (
                 (n.status='waiting' AND n.context->'native_rest'=to_jsonb(a.id)
                  AND a.status IN ('rest_ready','started') AND n.context->>'rest_uncertain' IS DISTINCT FROM 'true')
               ))";

async fn waiting(db: &mut PgConnection, runs: &[Uuid]) -> Result<std::collections::HashSet<Uuid>, sqlx::Error> {
    use super::capabilities::{WAITING_MODELS, WAITING_WORK, unavailable};
    let mut waiting = std::collections::HashSet::new();
    if runs.is_empty() { return Ok(waiting); }
    let links: Vec<(Uuid, Option<Uuid>, bool, Option<Uuid>)> = sqlx::query_as(
        "SELECT n.run_id, CASE WHEN a.status='accepted' THEN a.work_id END,
                coalesce(n.context#>>'{activity_question,status}'='answered',false),
                CASE WHEN a.status='llm_waiting' AND pg_input_is_valid(n.context->>'llm_inference_id','uuid')
                     THEN (n.context->>'llm_inference_id')::uuid END
         FROM public.process_node_runs n JOIN public.process_node_attempts a ON a.node_run_id=n.id
         WHERE n.run_id=ANY($1) AND ((n.status='waiting' AND a.status='accepted' AND n.context ? 'native_work')
             OR (n.status='ready' AND a.status='llm_waiting'))"
    ).bind(runs).fetch_all(&mut *db).await?;
    let works: Vec<_> = links.iter().filter_map(|row| row.1).collect();
    if !works.is_empty() {
        let answers: Vec<_> = links.iter().filter(|row| row.2).filter_map(|row| row.1).collect();
        let pending = WAITING_WORK.emit((&mut *db, works.as_slice(), answers.as_slice())).await.map_err(unavailable)??;
        waiting.extend(links.iter().filter(|row| row.1.is_some_and(|id| pending.contains(&id))).map(|row| row.0));
    }
    let calls: Vec<_> = links.iter().filter_map(|row| row.3).collect();
    if !calls.is_empty() {
        let pending = WAITING_MODELS.emit((db, calls.as_slice())).await.map_err(unavailable)??;
        waiting.extend(links.iter().filter(|row| row.3.is_some_and(|id| pending.contains(&id))).map(|row| row.0));
    }
    Ok(waiting)
}

#[cfg(test)]
pub async fn step_with_wait(pool: &PgPool, id: Uuid) -> Result<bool, sqlx::Error> {
    let progressed = step_selected(pool, None, Some(id)).await?;
    let mut tx = pool.begin().await?;
    super::external_callback::resolve(&mut tx, id).await?;
    tx.commit().await?;
    Ok(progressed)
}

#[cfg(all(test, galaris_server))]
pub(super) async fn step(pool: &PgPool) -> Result<bool, sqlx::Error> {
    step_with_key(pool, None).await
}
#[cfg(all(test, galaris_server))]
pub(super) async fn step_with_key(
    pool: &PgPool,
    key: Option<&Encryption>,
) -> Result<bool, sqlx::Error> {
    step_selected(pool, key, None).await
}

#[cfg(test)]
pub(super) async fn step_selected(
    pool: &PgPool,
    key: Option<&Encryption>,
    selected: Option<Uuid>,
) -> Result<bool, sqlx::Error> {
    match transition(pool, key, selected).await? {
        Some(Next::Import(run, position)) => {
            Box::pin(imports::import(pool, key, run, position, CancellationToken::new())).await?;
            Ok(true)
        }
        next => Ok(next.is_some()),
    }
}

async fn transition(
    pool: &PgPool,
    key: Option<&Encryption>,
    selected: Option<Uuid>,
) -> Result<Option<Next>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let mut offset = 0i64;
    let run = loop {
    let candidate: Option<Run> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT r.id,r.process_id,r.launcher_agent_id,r.status,r.launch_snapshot,r.engine_metadata,r.input,
          r.data || coalesce(r.engine_metadata->'native'->'iteration_inputs',jsonb_build_object()) AS data
         {ELIGIBLE} AND ($2::uuid IS NULL OR r.id=$2)
           AND (r.engine_metadata#>>'{{native,lease_until}}' IS NULL
                OR (r.engine_metadata#>>'{{native,lease_until}}')::timestamptz <= now())
           AND COALESCE((r.engine_metadata#>>'{{native,decision_poll_after}}')::timestamptz<=now(),true)
           AND COALESCE((r.engine_metadata#>>'{{native,loop_after}}')::timestamptz<=now(),true)
           AND COALESCE((r.engine_metadata#>>'{{native,timer_after}}')::timestamptz<=now(),true)
           AND (r.status='running' OR EXISTS(
               SELECT FROM public.process_start_jobs j WHERE j.run_id=r.id AND j.status='pending' AND j.available_at<=now()))
         ORDER BY r.updated_at NULLS FIRST,r.created_at,r.id LIMIT 1 OFFSET $3 FOR UPDATE OF r SKIP LOCKED"
    ))).bind(PROFILE).bind(selected).bind(offset).fetch_optional(&mut *tx).await?;
        let Some(candidate) = candidate else { break None; };
        if !waiting(&mut tx, &[candidate.id]).await?.contains(&candidate.id) { break Some(candidate); }
        if selected.is_some() { break None; }
        offset += 1;
    };
    if let Some(run) = run {
        if let Some(position) = imports::pending(&run) {
            tx.commit().await?;
            return Ok(Some(Next::Import(Box::new(run), position)));
        }
        let job = &run.engine_metadata["native"]["python"];
        if job.is_object() && job["stopped"] != true {
            return Box::pin(python::poll(tx, pool, run, key)).await.map(Some);
        }
        if job["uncertain"] == true {
            sqlx::query("UPDATE public.process_runs SET engine_metadata=engine_metadata || '{\"remote_may_continue\":true}' WHERE id=$1")
                .bind(run.id).execute(&mut *tx).await?;
            if job["stop"] != "cancelled" {
                let next = fail(&mut tx, run.id, "effect_outcome_unknown").await?;
                tx.commit().await?;
                return Ok(Some(next));
            }
        }
        if job["stop"] == "cancelled" {
            super::scheduled_control::finish_python_cancel(&mut tx, run.id).await?;
            tx.commit().await?;
            return Ok(Some(Next::Release));
        }
        let next = Box::pin(advance(&mut tx, pool, run, key)).await?;
        tx.commit().await?;
        Ok(Some(next))
    } else {
        Ok(None)
    }
}

async fn advance(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    pool: &PgPool,
    mut run: Run,
    key: Option<&Encryption>,
) -> Result<Next, sqlx::Error> {
    let interactive = super::native_launch::interactive(&run.launch_snapshot);
    let Some(plan) = Plan::in_run(&run.launch_snapshot, run.id, run.launcher_agent_id)
        .filter(|p| p.is_scheduled() || interactive && p.is_interactive())
    else {
        return fail(tx, run.id, "invalid_launch_snapshot").await;
    };
    if interactive
        && (run.status == "queued" || plan.has_file_inputs())
        && !super::native_launch::still_allowed(tx, run.id, &run.launch_snapshot, !plan.is_local())
            .await?
    {
        return fail(tx, run.id, "process_unavailable").await;
    }
    if plan.has_file_inputs()
        && (!(interactive || run.launch_snapshot["native_import"] == true)
            || !plan.files_unchanged(&run.launch_snapshot["input"], &run.input)
            || !files_available(tx, &run).await?)
    {
        return fail(tx, run.id, "process_attachment_unavailable").await;
    }
    let db = &mut **tx;
    if run.status == "queued" {
        return initialize(db, &run, &plan).await;
    }
    let frontier: Vec<Node> = sqlx::query_as(
        "SELECT id,node_key,admission_order,context,started_at IS NOT NULL AS started,status='waiting' AS waiting
         FROM public.process_node_runs
         WHERE run_id=$1 AND (status='ready' OR (status='waiting' AND context ?| ARRAY['native_work','pending_waits','native_human','native_rest']))
         ORDER BY admission_order,id LIMIT 2 FOR UPDATE",
    )
    .bind(run.id)
    .fetch_all(&mut *db)
    .await?;
    let [node] = frontier.as_slice() else {
        return fail(db, run.id, "invalid_native_frontier").await;
    };
    let mut context = node.context.clone();
    if !context.is_object() {
        return fail(db, run.id, "invalid_native_frontier").await;
    }
    let mut receipt = json!({"node":node.node_key,"occurrence":node.id});
    let native = &mut run.engine_metadata["native"];
    let occurrence = node.id.to_string();
    let stepping = native["step_pending"].as_bool() == Some(true);
    if native["breakpoint_skip"].as_str() == Some(occurrence.as_str()) {
        if let Some(native) = native.as_object_mut() {
            native.remove("breakpoint_skip");
            native.remove("breakpoint_hit");
        }
    } else if !stepping
        && !node.started
        && native["breakpoints"].as_array().is_some_and(|keys| {
            keys.iter()
                .any(|key| key.as_str() == Some(node.node_key.as_str()))
        })
    {
        // Keep the occurrence ready. The pause and its exact identity are
        // committed before any node output or successor can be written.
        native["paused"] = json!(true);
        native["breakpoint_hit"] = json!(node.id);
        sqlx::query("UPDATE public.process_runs SET engine_metadata=$2,updated_at=clock_timestamp() WHERE id=$1")
            .bind(run.id).bind(run.engine_metadata).execute(&mut *db).await?;
        realtime::updated(db, run.id, Status::Running).await?;
        return Ok(Next::Release);
    }
    let mut node_output = None;
    let mut repeat_rest = false;
    let graph = &run.launch_snapshot["definition"]["graph"];
    let Some(mut next_order) = native["frontier_sequence"]
        .as_i64()
        .unwrap_or(node.admission_order)
        .max(node.admission_order)
        .checked_add(1)
    else {
        return fail(db, run.id, "invalid_native_frontier").await;
    };
    let mut transition = if plan.iterates(&node.node_key) {
        let Some((next, output)) = plan.step_iteration(&node.node_key, &run.data, native) else {
            return fail(db, run.id, "invalid_iteration_input").await;
        };
        context["iteration"] = output.clone();
        node_output = Some(output);
        Some(next)
    } else if let Some(schedule) = super::bpmn_linear_compiler::timer_cycle::parse(graph) {
        if node.node_key == schedule.scope {
            match timer_cycle::advance(db, run.id, node, &schedule, native, &mut context).await? {
                timer_cycle::Progress::Wait(next) => return Ok(next),
                timer_cycle::Progress::Done(order) => next_order = order,
                timer_cycle::Progress::Invalid => {
                    return fail(db, run.id, "invalid_timer_frontier").await;
                }
            }
        }
        timer_cycle::continuation(graph, &node.node_key, &schedule)
    } else if graph["nodes"][1]["multi_instance"]["notification"]["behavior"] == "Complex" {
        super::bpmn_linear_compiler::complex_error::transition(
            graph, &node.node_key, node.admission_order, &mut context,
        )
    } else {
        plan.transition(&node.node_key, &run.data)
    };
    let config = graph["nodes"].as_array().and_then(|nodes| nodes.iter()
        .find(|item| item["id"] == node.node_key)).map(|item| &item["config"]).unwrap_or(&Value::Null);
    if config["emit_signal"].is_object() || config["signal_ref"].is_object() {
        if !interactive
            || !super::native_launch::still_allowed(db, run.id, &run.launch_snapshot, true).await?
        {
            return fail(db, run.id, "process_unavailable").await;
        }
    }
    if config["emit_signal"].is_object() && matches!(transition, Some(Transition::Finish { .. })) {
        super::signal_deliveries::profile::emit(db, node.id, &config["emit_signal"]).await?;
    }
    if let Some(next) = plan.rest_continuation(&node.node_key) {
        let executor = plan.executor(&node.node_key, run.launcher_agent_id);
        if !interactive
            || !super::native_launch::still_allowed(db, run.id, &run.launch_snapshot, true).await?
            || crate::app::agent::lock_active_manager(db, executor)
                .await?
                .is_none_or(|manager| run.launch_snapshot["native_work_requester"] != manager)
        {
            return fail(db, run.id, "process_unavailable").await;
        }
        match Box::pin(rest::step(
            tx,
            run.id,
            executor,
            node,
            &run.launch_snapshot,
            &run.data,
            &mut context,
            native,
        ))
        .await?
        {
            rest::Progress::Waiting(next) => return Ok(next),
            rest::Progress::Applied(patch) => node_output = Some(Value::Object(patch)),
            rest::Progress::Failed(error) => return fail(tx, run.id, error).await,
        }
        repeat_rest = native["rest_loop"].is_object();
        transition = Some(next);
    } else if let Some(next) = plan.signal_transition(&node.node_key) {
        let mut pending = json!([{"node_key":node.node_key,"signal_ref":config["signal_ref"],
            "due_at":context["pending_waits"][0]["due_at"],"flow":null}]);
        if config["interrupt"]["interrupting"] == false {
            pending[0]["repeating"] = json!(true);
        }
        if !node.started && !node.waiting {
            wait::arm_signal(db, run.id, node, native, pending, &config["interrupt"]).await?;
            return Ok(Next::Release);
        }
        if pending[0]["repeating"] == true
            && context["signal_tail"]
                .as_i64()
                .is_some_and(|tail| tail > context["signal_cursor"].as_i64().unwrap_or_default())
        {
            return wait::repeat_signal(db, run.id, node, native, &pending, &config["interrupt"])
                .await;
        }
        if context["wake_receipt"].is_null() && pending[0]["due_at"].is_string() {
            if wait::preceding_signal(db, node.id).await? {
                return Ok(Next::After(Duration::from_secs(1)));
            }
        } else {
            let Some(output) = wait::consume(db, run.id, node, &pending).await? else {
                return fail(db, run.id, "invalid_event_receipt").await;
            };
            if config["interrupt"].is_object() {
                return wait::interrupt(db, run.id, node, native, &config["interrupt"], output).await;
            }
            node_output = Some(output);
        }
        native.as_object_mut().unwrap().remove("wait_refresh_at");
        context.as_object_mut().unwrap().remove("pending_waits");
        context.as_object_mut().unwrap().remove("wake_receipt");
        transition = Some(next);
    } else if let Some(branch) = graph["nodes"][1]["config"]["interrupt"].as_object()
        && let (Some(handler), Some(target), Some(flow)) = (
            branch.get("handler").and_then(Value::as_str), branch.get("target").and_then(Value::as_str),
            branch.get("flow").and_then(Value::as_str))
        && (node.node_key == handler || node.node_key == target)
    {
        transition = Some(if node.node_key == handler {
            Transition::Follow {
                target,
                flow,
                decision: None,
            }
        } else {
            Transition::Finish {
                values: Default::default(),
                names: &[],
            }
        });
    } else if let Some((config, next)) = plan.timer(&node.node_key) {
        match timer_cycle::single(db, run.id, node, config, &run.data, native, &mut context).await?
        {
            timer_cycle::Progress::Wait(next) => return Ok(next),
            timer_cycle::Progress::Done(order) => next_order = order,
            timer_cycle::Progress::Invalid => {
                return fail(db, run.id, "invalid_timer_deadline").await;
            }
        }
        transition = Some(next);
    } else if let Some((name, variable, next)) = plan.named_wait(&node.node_key) {
        let Some(pending) = wait::pending(node, name, &run.data[variable]) else {
            return fail(db, run.id, "invalid_event_correlation").await;
        };
        if !node.started
            && !node.waiting
            && context.get("pending_waits").is_none()
            && context.get("wake_receipt").is_none()
        {
            wait::arm(db, run.id, node, native, pending).await?;
            return Ok(Next::Release);
        }
        let Some(output) = wait::consume(db, run.id, node, &pending).await? else {
            return fail(db, run.id, "invalid_event_receipt").await;
        };
        if let Some(fields) = context.as_object_mut() {
            fields.remove("pending_waits");
            fields.remove("wake_receipt");
        }
        context["values"] = json!({"output":output,"data":run.data});
        node_output = Some(output);
        transition = Some(next);
    } else if context.get("pending_waits").is_some() || context.get("wake_receipt").is_some() {
        return fail(db, run.id, "invalid_event_receipt").await;
    } else if matches!(transition, Some(Transition::Python)) {
        let job = &native["python"];
        if job.is_null() {
            return python::arm(db, run.id, node, &plan, &run.data, &run.launch_snapshot, native).await;
        }
        if job["id"] != json!(node.id) || job["node"] != node.node_key || job["stopped"] != true
            || !super::native_launch::still_allowed(db, run.id, &run.launch_snapshot, true).await?
        {
            return fail(db, run.id, "process_unavailable").await;
        }
        let Some((patch, next)) = plan.python_output(&node.node_key, &job["result"], &run.data) else {
            return fail(db, run.id, "isolated_code_failed").await;
        };
        let executor = plan.executor(&node.node_key, run.launcher_agent_id);
        if !python::publish_files(tx, run.id, executor, native, &mut context).await? {
            return fail(tx, run.id, "process_attachment_unavailable").await;
        }
        if let Transition::Follow { decision: Some(decision), .. } = &next {
            node_output = Some(json!({"decision":{"type":"bool","value":decision}}));
        } else {
            if !resource_patch(tx, run.id, executor, graph, &patch, false).await? {
                return fail(tx, run.id, "process_attachment_unavailable").await;
            }
            super::decisions::apply(tx, run.id, node.id, &run.data, &patch).await?;
            node_output = Some(Value::Object(patch));
        }
        transition = Some(next);
        native.as_object_mut().unwrap().remove("python");
    } else if matches!(transition, Some(Transition::HumanDecision)) {
        let Some(spec) = plan.human_decision(&node.node_key,&run.data) else {
            return fail(db,run.id,"invalid_human_inputs").await;
        };
        if !super::native_launch::still_allowed(db,run.id,&run.launch_snapshot,true).await? {
            return fail(db,run.id,"process_unavailable").await;
        }
        if !node.started && !node.waiting {
            super::human_requests::arm(db, run.id, node.id, spec).await?;
            return Ok(Next::Release);
        }
        let Some(result) = super::human_requests::receipt(db, node.id, &spec).await? else {
            return fail(db, run.id, "invalid_human_receipt").await;
        };
        if !spec.binary {
            let Some(patch) = plan.activity_outputs(&node.node_key, &result, &run.data) else {
                return fail(db, run.id, "invalid_human_receipt").await;
            };
            if !resource_patch(tx, run.id, run.launcher_agent_id, graph, &patch, true).await? {
                return fail(tx, run.id, "process_attachment_unavailable").await;
            }
            super::decisions::apply(tx, run.id, node.id, &run.data, &patch).await?;
        }
        transition = plan.human_continuation(
            &node.node_key,
            result["decision"]["value"].as_bool().unwrap_or(false),
        );
        node_output = Some(result);
    } else if let Some(spec) = plan.agent_task(&node.node_key, &run.data) {
        let Some(requester) = run.launch_snapshot["native_work_requester"]
            .as_i64()
            .and_then(|id| i32::try_from(id).ok())
        else {
            return fail(db, run.id, "activity_owner_unavailable").await;
        };
        let executor = plan.executor(&node.node_key, run.launcher_agent_id);
        // Continue observing already admitted Work until it settles. A new
        // admission requires the original human's live grants.
        if !node.started && run.launch_snapshot["mcp_rest"].is_object() {
            if !super::native_launch::work_allowed(tx, executor, requester, None)
                .await?
            {
                return fail(tx, run.id, "activity_owner_unavailable").await;
            }
        } else if !node.started && interactive {
            if !super::native_launch::still_allowed(db, run.id, &run.launch_snapshot, true).await? {
                return fail(db, run.id, "process_unavailable").await;
            }
            let Ok(role) = serde_json::from_value(run.launch_snapshot["http_role_id"].clone())
            else {
                return fail(db, run.id, "process_unavailable").await;
            };
            if !super::native_launch::work_allowed(tx, executor, requester, role)
                .await?
            {
                return fail(tx, run.id, "process_unavailable").await;
            }
        }
        match Box::pin(activities::advance(
            tx,
            pool,
            key,
            run.id,
            executor,
            requester,
            &node,
            spec,
        ))
        .await?
        {
            activities::Outcome::Waiting => return Ok(Next::Release),
            activities::Outcome::Deferred => return Ok(Next::After(Duration::from_secs(2))),
            activities::Outcome::Failed => return fail(tx, run.id, "activity_work_failed").await,
            activities::Outcome::Result(value) => {
                let Some(patch) = plan.activity_outputs(&node.node_key, &value, &run.data) else {
                    return fail(tx, run.id, "activity_work_failed").await;
                };
                if !resource_patch(tx, run.id, executor, graph, &patch, false).await? {
                    return fail(tx, run.id, "process_attachment_unavailable").await;
                }
                super::decisions::apply(tx, run.id, node.id, &run.data, &patch).await?;
                sqlx::query("UPDATE public.process_node_attempts SET status='completed',finished_at=clock_timestamp(),receipt=$2 WHERE node_run_id=$1 AND status='accepted'").bind(node.id).bind(json!(patch)).execute(&mut **tx).await?;
                node_output = Some(Value::Object(patch));
                transition = plan.task_continuation(&node.node_key);
            }
        }
    } else if matches!(transition, Some(Transition::ModelDecision)) {
        let Some(spec) = plan.model_prompt(&node.node_key, &run.data) else {
            return fail(db, run.id, "invalid_native_model_inputs").await;
        };
        let answer = super::decisions::advance(
            tx,
            pool,
            run.id,
            node.id,
            run.launcher_agent_id,
            &spec,
            &context,
            node.started,
        )
        .await?;
        match answer {
            super::decisions::Outcome::Waiting => return Ok(Next::Release),
            super::decisions::Outcome::Deferred => return Ok(Next::After(Duration::from_secs(1))),
            super::decisions::Outcome::Failed => {
                return fail(
                    tx,
                    run.id,
                    if spec.task {
                        "llm_work_failed"
                    } else {
                        "llm_if_failed"
                    },
                )
                .await;
            }
            super::decisions::Outcome::Decided(value) => {
                if spec.task {
                    let Some(patch) = plan.model_outputs(&node.node_key, &value, &run.data) else {
                        return fail(tx, run.id, "llm_work_failed").await;
                    };
                    if !resource_patch(tx, run.id, run.launcher_agent_id, graph, &patch, false)
                        .await?
                    {
                        return fail(tx, run.id, "process_attachment_unavailable").await;
                    }
                    super::decisions::apply(tx, run.id, node.id, &run.data, &patch).await?;
                    node_output = Some(Value::Object(patch));
                    transition = plan.task_continuation(&node.node_key);
                } else {
                    transition = plan.model_continuation(&node.node_key, &value);
                    if transition.is_none() {
                        return fail(tx, run.id, "llm_if_failed").await;
                    }
                    let kind = if value.is_boolean() { "bool" } else { "string" };
                    node_output = Some(json!({"decision":{"type":kind,"value":value}}));
                }
                sqlx::query("UPDATE public.process_node_attempts SET status='success',finished_at=clock_timestamp(),
                    receipt=CASE WHEN prompt IS NULL AND input ? 'process_model_prompt_sha256'
                        THEN $2::jsonb ELSE $2::jsonb || jsonb_build_object('output',$3::jsonb) END
                    WHERE node_run_id=$1 AND status='llm_waiting'")
                    .bind(node.id).bind(json!({"llm_inference_id":context["llm_inference_id"]}))
                    .bind(node_output.as_ref()).execute(&mut **tx).await?;
            }
        }
    }
    let db = &mut **tx;
    if stepping {
        // Consume the command with the occurrence's completion
        // and leave any next occurrence ready, but do not admit it.
        native["step_pending"] = json!(false);
        native["paused"] = json!(true);
        if native["breakpoint_hit"].as_str() == Some(occurrence.as_str())
            && let Some(native) = native.as_object_mut()
        {
            native.remove("breakpoint_hit");
        }
    }
    let mut return_delay = None;
    native.as_object_mut().unwrap().remove("loop_after");
    let output = match transition {
        Some(Transition::Follow {
            target,
            flow,
            decision,
        }) => {
            // The input of the next test is read only after its durable
            // deadline. A restart can rediscover this occurrence by run ID.
            if let Some(pause) = plan.return_pause(&node.node_key) {
                let now: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
                    .fetch_one(&mut *db).await?;
                let Some(deadline) = pause.deadline(now) else {
                    return fail(db, run.id, "invalid_loop_deadline").await;
                };
                native["loop_after"] = json!(deadline);
                return_delay = (deadline - now).to_std().ok();
            }
            enqueue(
                db,
                run.id,
                if repeat_rest { &node.node_key } else { target },
                next_order,
                Some((node.id, if repeat_rest { "" } else { flow })),
            )
            .await?;
            native["frontier_sequence"] = json!(next_order);
            if let Some(decision) = decision {
                let branch = branch_receipt(flow, decision);
                context["branch_receipt"] = branch.clone();
                receipt["branch"] = branch;
            }
            None
        }
        Some(Transition::Finish { values, names }) => {
            let output = Value::Object(values);
            native["status"] = json!("success");
            native["output"] = output.clone();
            native["end_output_names"] = json!(names);
            native["end_results"] = json!({(node.id.to_string()): output});
            Some(output)
        }
        _ => return fail(db, run.id, "invalid_native_transition").await,
    };
    let status = if output.is_some() {
        Status::Success
    } else {
        Status::Running
    };
    let sequence = native["sequence"].as_i64().unwrap_or_default();
    native["sequence"] = json!(sequence + 1);
    if let Some(native) = native.as_object_mut() {
        native.remove("lease");
        native.remove("lease_until");
        native.remove("decision_poll_after");
    }
    sqlx::query(
        "UPDATE public.process_node_runs SET status='success',started_at=COALESCE(started_at,clock_timestamp()),
             finished_at=clock_timestamp(),output=$2,context=$3 WHERE id=$1",
    ).bind(node.id).bind(node_output.as_ref().or(output.as_ref())).bind(context).execute(&mut *db).await?;
    event(
        db,
        run.id,
        &format!("node:{}:success", node.id),
        "native",
        "node.completed",
        receipt,
    )
    .await?;
    if let Some(output) = output {
        sqlx::query(
            "UPDATE public.process_runs SET status='success',output=$2,finished_at=clock_timestamp(),
             updated_at=clock_timestamp(),engine_metadata=$3 WHERE id=$1",
        ).bind(run.id).bind(output).bind(run.engine_metadata).execute(&mut *db).await?;
        event(
            db,
            run.id,
            "engine:snapshot:success",
            "galaris",
            "engine.snapshot",
            json!({"from":"running","to":"success","accepted":true}),
        )
        .await?;
    } else {
        sqlx::query("UPDATE public.process_runs SET engine_metadata=$2,updated_at=clock_timestamp() WHERE id=$1")
            .bind(run.id).bind(run.engine_metadata).execute(&mut *db).await?;
    }
    realtime::updated(db, run.id, status).await?;
    Ok(if stepping || matches!(status, Status::Success) {
        Next::Release
    } else if let Some(delay) = return_delay {
        Next::After(delay)
    } else {
        Next::Ready
    })
}

async fn resource_patch(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    run: Uuid,
    agent: i32,
    graph: &Value,
    patch: &serde_json::Map<String, Value>,
    human: bool,
) -> Result<bool, sqlx::Error> {
    // Reply attachments are bound to their specific message and occurrence
    // by Messenger. Document links and agent results need both live ACLs.
    let fields = graph["variables"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|field| !human || field["type"] != "File")
        .filter(|field| {
            field["name"]
                .as_str()
                .is_some_and(|key| patch.contains_key(key))
        })
        .cloned()
        .collect::<Vec<_>>();
    super::run_inputs::verify_resources(tx, run, agent, &fields, patch).await
}

async fn files_available(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    run: &Run,
) -> Result<bool, sqlx::Error> {
    let snapshot = &run.launch_snapshot;
    if run.status != "queued" {
        for (name, original) in run.input.as_object().into_iter().flatten() {
            if matches!(original["type"].as_str(), Some("File" | "Document"))
                && run.data[name] != *original
            {
                // A replacement must have been published by a real completed
                // occurrence, with the recorded value and the latest writer.
                let published:bool=sqlx::query_scalar("SELECT EXISTS (
                    SELECT FROM public.process_runs r JOIN public.process_node_runs n ON n.run_id=r.id
                WHERE r.id=$1 AND n.output->$2::text=$3 AND n.status='success'
                    AND to_jsonb(n.id)=r.execution_state->'data_writers'->$2::text)")
                    .bind(run.id).bind(name).bind(&run.data[name]).fetch_one(&mut **tx).await?;
                if !published {
                    return Ok(false);
                }
            }
        }
    }
    if super::native_launch::with_dossier(snapshot) {
        return super::mcp::preparation::verify_sources(
            tx,
            run.launcher_agent_id,
            run.id,
            snapshot,
        )
        .await;
    }
    let (Some(fields), Some(values)) = (
        snapshot["definition"]["graph"]["variables"].as_array(),
        run.input.as_object(),
    ) else {
        return Ok(false);
    };
    super::run_inputs::verify_resources(tx, run.id, run.launcher_agent_id, fields, values).await
}

async fn initialize(db: &mut PgConnection, run: &Run, plan: &Plan) -> Result<Next, sqlx::Error> {
    if run.launch_snapshot["event_dispatch_runtime"] == "rust" {
        if !super::signal_starts::still_allowed(db, run.id).await? {
            return fail(db, run.id, "process_unavailable").await;
        }
    } else if !super::native_launch::interactive(&run.launch_snapshot) {
        let allowed = visible_definition(
            db,
            run.launcher_agent_id,
            run.process_id,
            run.launch_snapshot["scheduled_by_agent"]
                .as_bool()
                .unwrap_or(false),
        )
        .await?;
        if !allowed.is_some_and(|definition| {
            Some(definition.workflow.as_str()) == run.launch_snapshot["workflow_id"].as_str()
                && definition.engine == "galaris"
        }) {
            let code = if run.launch_snapshot["goal_cycle"] == true {
                "goal_process_unavailable"
            } else {
                "calendar_process_unavailable"
            };
            return fail(db, run.id, code).await;
        }
    }
    let checkpoint = &run.launch_snapshot["retry_checkpoint"];
    let (entry, data) = if checkpoint.is_object() {
        let Some(key) = checkpoint["node_key"].as_str().filter(|key| {
            super::native_launch::interactive(&run.launch_snapshot)
                && checkpoint["source_run"].is_string()
                && checkpoint["source_run"] == run.launch_snapshot["http_retry_source"]
                && checkpoint["revision"] == run.launch_snapshot["definition"]["revision"]
                && plan.accepts_checkpoint(key, &checkpoint["data"])
        }) else {
            return fail(db, run.id, "invalid_retry_checkpoint").await;
        };
        event(
            db,
            run.id,
            "run:resumed_from_failure",
            "galaris",
            "run.resumed_from_failure",
            json!({"source_run":checkpoint["source_run"],"node_key":key}),
        )
        .await?;
        (key, &checkpoint["data"])
    } else {
        (plan.start.as_str(), &run.input)
    };
    let Some(input) = data.as_object() else {
        return fail(db, run.id, "invalid_launch_snapshot").await;
    };
    enqueue(db, run.id, entry, 1, None).await?;
    if !input.is_empty() {
        sqlx::query(
            "INSERT INTO public.process_variable_changes (run_id,name,origin,value)
             SELECT $1,key,'initial',value FROM jsonb_each($2::jsonb) ORDER BY key COLLATE \"C\"",
        )
        .bind(run.id)
        .bind(data)
        .execute(&mut *db)
        .await?;
    }
    sqlx::query("UPDATE public.process_start_jobs SET status='done',locked_at=NULL WHERE run_id=$1 AND status='pending'")
        .bind(run.id).execute(&mut *db).await?;
    let mut initialized = json!({"execution_profile":PROFILE,"status":"running","initialized":true,
        "paused":false,"breakpoints":[],"sequence":1,"frontier_sequence":1});
    // Keep debugger configuration acknowledged while the run was queued.
    for key in [
        "debugger_revision",
        "breakpoints",
        "paused",
        "step_pending",
        "imported",
    ] {
        if let Some(value) = run.engine_metadata["native"].get(key) {
            initialized[key] = value.clone();
        }
    }
    sqlx::query(
        "UPDATE public.process_runs SET status='running',engine_run_id=id::text,started_at=clock_timestamp(),
         updated_at=clock_timestamp(),data=$3,
         execution_state=execution_state||'{\"data_initialized\":true,\"data_writers\":{}}',
         engine_metadata=jsonb_set(engine_metadata,'{native}',$2) WHERE id=$1",
    ).bind(run.id).bind(initialized).bind(data).execute(&mut *db).await?;
    event(
        db,
        run.id,
        "engine:start:accepted",
        "galaris",
        "engine.start.accepted",
        json!({"from":"queued","to":"running","accepted":true,"engine_run_id":run.id}),
    )
    .await?;
    realtime::updated(db, run.id, Status::Running).await?;
    Ok(Next::Ready)
}

async fn enqueue(
    db: &mut PgConnection,
    run: Uuid,
    node: &str,
    order: i64,
    previous: Option<(Uuid, &str)>,
) -> Result<(), sqlx::Error> {
    let context = match previous {
        Some((node, "")) => json!({"body_path":[],"token_predecessors":[node]}),
        Some((node, flow)) => {
            json!({"body_path":[],"token_predecessors":[node],"incoming_flow":flow})
        }
        None => json!({"body_path":[],"token_predecessors":[]}),
    };
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.process_node_runs (id,run_id,node_key,occurrence,admission_order,context)
         VALUES ($1,$2,$3,$4,$5,$6)",
    ).bind(id).bind(run).bind(node).bind(id.to_string()).bind(order).bind(context).execute(db).await?;
    Ok(())
}

async fn fail(db: &mut PgConnection, run: Uuid, code: &str) -> Result<Next, sqlx::Error> {
    sqlx::query("UPDATE public.process_node_attempts a SET status='error',finished_at=clock_timestamp(),error=$2
        FROM public.process_node_runs n WHERE n.run_id=$1 AND n.id=a.node_run_id AND (a.status IN ('llm_waiting','human_waiting') OR (a.status='accepted' AND n.context ? 'native_work'))")
        .bind(run).bind(code).execute(&mut *db).await?;
    sqlx::query(
        "UPDATE public.process_runs SET status='error',output=NULL,finished_at=clock_timestamp(),
         updated_at=clock_timestamp(),error_code=$2,
         error_message=CASE WHEN $2 IN ('calendar_process_unavailable','goal_process_unavailable') THEN 'The scheduled process is no longer available to its agent'
                            WHEN $2='process_unavailable' THEN 'The Process is no longer available to its requester'
                            WHEN $2='process_attachment_unavailable' THEN 'A Process input attachment is no longer available'
                            WHEN $2='remote_python_stop_unconfirmed' THEN 'The Python runner did not confirm sandbox removal'
                            WHEN $2='effect_outcome_unknown' THEN 'The remote operation may have completed. Reconcile before retrying.'
                            WHEN $2 IN ('remote_python_unavailable','invalid_python_inputs','isolated_code_failed',
                                        'invalid_python_invocation') THEN 'The isolated Python activity could not complete'
                            WHEN $2='invalid_timer_deadline' THEN 'The process timer has no valid deadline'
                            ELSE 'The saved process execution state is invalid' END,
         engine_metadata=jsonb_set(engine_metadata,'{native}',
             ((engine_metadata->'native')-'lease'-'lease_until'-'step_pending'-'wait_refresh_at')||'{\"status\":\"error\"}')
         WHERE id=$1",
    ).bind(run).bind(code).execute(&mut *db).await?;
    sqlx::query("UPDATE public.process_start_jobs SET status='failed',locked_at=NULL WHERE run_id=$1 AND status='pending'")
        .bind(run).execute(&mut *db).await?;
    sqlx::query("UPDATE public.process_node_runs SET status='error',finished_at=clock_timestamp() WHERE run_id=$1 AND (status='ready' OR (status='waiting' AND context ?| ARRAY['native_work','pending_waits','native_human','native_rest']))")
        .bind(run).execute(&mut *db).await?;
    event(
        db,
        run,
        "engine:snapshot:error",
        "galaris",
        "engine.snapshot",
        json!({"to":"error","accepted":true,"code":code}),
    )
    .await?;
    realtime::updated(db, run, Status::Error).await?;
    Ok(Next::Release)
}
