//! A model may decide only the current occurrence of a frozen conditional.
use super::{
    execution_plan::Plan,
    scheduled_admission::{PROFILE, visible_definition},
};
use crate::app::inference::process::Decision;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;

// Model attempts keep a digest of their frozen prompt, which includes
// the typed inputs. Other attempt types and historical rows retain their
// original payloads. A typed process variable cannot be a bare digest.
fn input_marker(prompt: &str) -> Value {
    json!({"process_model_prompt_sha256":hex::encode(Sha256::digest(prompt.as_bytes()))})
}

/// Both HTTP and MCP call this after the run and occurrence access checks.
/// The immutable node output is also the successful model activity receipt.
pub(super) async fn restore_occurrence(
    db: &mut PgConnection,
    run: Uuid,
    node: Uuid,
    occurrence: &mut Value,
) -> Result<(), sqlx::Error> {
    let invalid = || sqlx::Error::Protocol("Invalid Process model input".into());
    let mut attempts = occurrence["attempts"].take();
    for row in attempts.as_array_mut().ok_or_else(invalid)? {
        if !row["prompt"].is_null() || !row["input"]["process_model_prompt_sha256"].is_string() {
            continue;
        }
        let attempt = serde_json::from_value(row["id"].clone()).map_err(|_| invalid())?;
        let (prompt, inputs) =
            crate::app::inference::process::occurrence_input(db, run, node, attempt).await?;
        if row["input"] != input_marker(&prompt) {
            return Err(invalid());
        }
        row["prompt"] = Value::String(prompt);
        row["input"] = inputs;
        if row["status"] == "success" && row["receipt"]["llm_inference_id"].is_string() {
            row["receipt"]["output"] = occurrence["output"].clone();
        }
    }
    occurrence["attempts"] = attempts;
    Ok(())
}

/// Called once under the run and frontier locks. The accepted patch, the
/// variable journal and the successor all commit in the same transaction.
pub(super) async fn apply(
    db: &mut PgConnection,
    run: uuid::Uuid,
    node: uuid::Uuid,
    baseline: &Value,
    patch: &serde_json::Map<String, Value>,
) -> Result<(), sqlx::Error> {
    // Compare using the same Rust semantics as the frozen node result. The
    // locked row supplies the previous values and all writers, including
    // unchanged outputs, are recorded with this revision.
    let changed: Vec<&str> = patch.iter()
        .filter(|(name, value)| baseline.get(*name) != Some(*value))
        .map(|(name, _)| name.as_str())
        .collect();
    sqlx::query(
        "WITH history AS (
             INSERT INTO public.process_variable_changes(run_id,occurrence_id,name,origin,previous,value)
             SELECT r.id,$2,key,'run',r.data->key,($3::jsonb)->key
             FROM public.process_runs r CROSS JOIN unnest($4::text[]) AS names(key)
             WHERE r.id=$1 ORDER BY key COLLATE \"C\"
         )
         UPDATE public.process_runs SET data=data||$3::jsonb,data_revision=data_revision+1,
             execution_state=jsonb_set(execution_state,'{data_writers}',
                 COALESCE(execution_state->'data_writers','{}') || COALESCE(
                     (SELECT jsonb_object_agg(key,$2::uuid) FROM jsonb_object_keys($3::jsonb) AS names(key)),
                     '{}'))
         WHERE id=$1",
    )
    .bind(run)
    .bind(node)
    .bind(sqlx::types::Json(patch))
    .bind(changed)
    .execute(db)
    .await?;
    Ok(())
}

pub(super) enum Outcome {
    Waiting,
    Deferred,
    Failed,
    Decided(Value),
}

async fn defer(db: &mut PgConnection, run: uuid::Uuid) -> Result<Outcome, sqlx::Error> {
    sqlx::query("UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,
        '{native,decision_poll_after}',to_jsonb(clock_timestamp()+interval '1 second')),updated_at=clock_timestamp()
        WHERE id=$1").bind(run).execute(db).await?;
    Ok(Outcome::Deferred)
}

pub(super) async fn advance(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    pool: &sqlx::PgPool,
    run: uuid::Uuid,
    node: uuid::Uuid,
    agent: i32,
    spec: &super::execution_plan::ModelPrompt,
    context: &Value,
    started: bool,
) -> Result<Outcome, sqlx::Error> {
    use crate::app::inference::process::ResultState;
    let prompt = spec.prompt.as_str();
    let Some((model, tier)) = spec.selector.resolve(tx).await? else {
        return Ok(Outcome::Failed);
    };
    let Some(requester) = crate::app::agent::lock_active_manager(tx, agent).await? else {
        return Ok(Outcome::Failed);
    };
    let backup = spec.selector.backup(tx, model).await?;
    if !started {
        let d = Decision {
            run,
            node,
            attempt: uuid::Uuid::new_v4(),
            agent,
            requester,
            model,
            tier,
            backup,
            task: spec.task,
        };
        if !d.can_admit(tx).await? {
            return Ok(Outcome::Failed);
        }
        if d.budget_blocked(tx).await? {
            return defer(tx, run).await;
        }
        sqlx::query(
            "INSERT INTO public.process_node_attempts(id,node_run_id,number,status,input)
            VALUES($1,$2,1,'llm_waiting',$3)",
        )
        .bind(d.attempt)
        .bind(node)
        .bind(input_marker(prompt))
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "UPDATE public.process_node_runs SET started_at=clock_timestamp(),
            context=context||jsonb_build_object('llm_inference_id',$2::uuid) WHERE id=$1",
        )
        .bind(node)
        .bind(d.identity())
        .execute(&mut **tx)
        .await?;
        if !authorize_decision(tx, &d, prompt).await?
            || !d.enqueue(tx, pool, prompt, &spec.inputs).await?
        {
            // No private input was committed. Do not retain a dangling
            // reference or permit the failed attempt to enter the queue.
            sqlx::query("UPDATE public.process_node_attempts SET input='{}' WHERE id=$1")
                .bind(d.attempt)
                .execute(&mut **tx)
                .await?;
            return Ok(Outcome::Failed);
        }
        sqlx::query("UPDATE public.process_runs SET updated_at=clock_timestamp() WHERE id=$1")
            .bind(run)
            .execute(&mut **tx)
            .await?;
        return Ok(Outcome::Waiting);
    }
    let Some(attempt) = sqlx::query_scalar(
        "SELECT id FROM public.process_node_attempts
        WHERE node_run_id=$1 AND number=1 AND status='llm_waiting'",
    )
    .bind(node)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(Outcome::Failed);
    };
    let d = Decision {
        run,
        node,
        attempt,
        agent,
        requester,
        model,
        tier,
        backup,
        task: spec.task,
    };
    if context["llm_inference_id"] != serde_json::json!(d.identity()) {
        return Ok(Outcome::Failed);
    }
    let result = d.observe(tx, pool).await?;
    match result {
        ResultState::Pending => defer(tx, run).await,
        ResultState::Complete(value) if authorize_decision(tx, &d, prompt).await? => {
            Ok(Outcome::Decided(value))
        }
        _ => Ok(Outcome::Failed),
    }
}

pub(crate) async fn authorize_decision(
    db: &mut PgConnection,
    d: &Decision,
    prompt: &str,
) -> Result<bool, sqlx::Error> {
    // Send only the bounded digest to PostgreSQL. Historical attempts
    // return their original text for the same exact comparison in Rust.
    let active: Option<(i32, Value, Value, String, Option<String>)> = sqlx::query_as(
        "SELECT r.process_id,r.launch_snapshot,r.data || coalesce(r.engine_metadata->'native'->'iteration_inputs',jsonb_build_object()) AS data,n.node_key,a.prompt
         FROM public.process_runs r JOIN public.process_node_runs n ON n.run_id=r.id
         JOIN public.process_node_attempts a ON a.node_run_id=n.id
         JOIN public.agents g ON g.id=r.launcher_agent_id
         JOIN public.users u ON u.id=g.user_id
         WHERE r.id=$1 AND n.id=$2 AND a.id=$3 AND g.id=$4 AND u.id=$5 AND u.is_active
           AND r.deleted_at IS NULL AND g.deleted_at IS NULL AND r.engine_code='galaris'
           AND r.status='running' AND n.status='ready' AND a.status='llm_waiting'
           AND (a.prompt IS NOT NULL OR a.input=$6)
           AND n.context->>'llm_inference_id'=$7 AND (r.launch_snapshot->>'calendar_dispatch_runtime'='rust'
                  OR (r.launch_snapshot->>'http_dispatch_runtime'='rust' AND r.requester_user_id=$5)
                  OR ((r.launch_snapshot->>'event_dispatch_runtime'='rust' OR r.launch_snapshot->>'calendar_dispatch_runtime'='rust')
                      AND r.launch_snapshot->'native_scheduled_requester'=to_jsonb(r.requester_user_id)
                      AND r.launch_snapshot->'native_work_requester'=to_jsonb(r.requester_user_id))
               OR (r.launch_snapshot->>'mcp_dispatch_runtime'='rust' AND r.launch_snapshot ? 'mcp_request'
                      AND r.launch_snapshot->'native_mcp_requester'=to_jsonb(r.requester_user_id)
                      AND r.launch_snapshot->'native_work_requester'=to_jsonb(r.requester_user_id))
               OR (r.launch_snapshot->>'mcp_dispatch_runtime'='rust' AND r.launch_snapshot ? 'native_dossier'
                      AND r.requester_user_id=$5 AND r.launch_snapshot->'native_participant'=to_jsonb(r.requester_user_id)))
           AND r.engine_metadata#>>'{native,execution_profile}'=$8
           AND (r.engine_metadata#>'{native,cancel_requested}') IS DISTINCT FROM 'true'::jsonb
         FOR SHARE OF r,n,a,g,u"
    ).bind(d.run).bind(d.node).bind(d.attempt).bind(d.agent).bind(d.requester).bind(input_marker(prompt))
     .bind(d.identity().to_string()).bind(PROFILE)
     .fetch_optional(&mut *db).await?;
    let Some((definition, snapshot, data, node, legacy)) = active else {
        return Ok(false);
    };
    if legacy.as_deref().is_some_and(|text| text != prompt) {
        return Ok(false);
    }
    let interactive = super::native_launch::interactive(&snapshot);
    let Some(plan) = Plan::in_run(&snapshot, d.run, d.agent)
        .filter(|plan| plan.is_scheduled() || interactive && plan.is_interactive())
    else {
        return Ok(false);
    };
    let Some(spec) = plan.model_prompt(&node, &data) else {
        return Ok(false);
    };
    if spec.task != d.task
        || spec.prompt != prompt
        || spec.selector.resolve(db).await? != Some((d.model, d.tier.clone()))
        || spec.selector.backup(db, d.model).await? != d.backup
    {
        return Ok(false);
    }
    if interactive {
        return super::native_launch::still_allowed(db, d.run, &snapshot, true).await;
    }
    let by_agent = snapshot["scheduled_by_agent"].as_bool().unwrap_or(false);
    Ok(visible_definition(db, d.agent, definition, by_agent)
        .await?
        .is_some_and(|current| {
            current.engine == "galaris" && snapshot["workflow_id"] == current.workflow
        }))
}
