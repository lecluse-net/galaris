//! A model may decide only the current occurrence of a frozen conditional.
use crate::app::process::persistence::decisions as statements;
use super::{
    execution_plan::Plan,
    scheduled_admission::{PROFILE, visible_definition},
};
use super::capabilities::{INFERENCE, MODEL_INPUT, ModelRequest, Occurrence, Selector, unavailable};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;

// Model attempts keep a digest of their frozen prompt, which includes
// the typed inputs. A typed process variable cannot be a bare digest.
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
            MODEL_INPUT.emit((&mut *db, run, node, attempt)).await.map_err(unavailable)??;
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
        statements::APPLY_INSERT_VARIABLE_CHANGES,
    )
    .bind(run)
    .bind(node)
    .bind(sqlx::types::Json(patch))
    .bind(changed)
    .execute(db)
    .await?;
    Ok(())
}

pub(super) use super::capabilities::ModelReply as Outcome;

async fn defer(db: &mut PgConnection, run: uuid::Uuid) -> Result<Outcome, sqlx::Error> {
    sqlx::query(statements::DEFER_UPDATE_RUNS).bind(run).execute(db).await?;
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
    let (attempt, pending) = if started {
        let Some(attempt) = sqlx::query_scalar(
            statements::ADVANCE_SELECT_NODE_ATTEMPTS,
        ).bind(node).fetch_optional(&mut **tx).await? else {
            return Ok(Outcome::Failed);
        };
        let Ok(id) = serde_json::from_value(context["llm_inference_id"].clone()) else {
            return Ok(Outcome::Failed);
        };
        (attempt, Some(id))
    } else {
        (Uuid::new_v4(), None)
    };
    let request = ModelRequest {
        pool, run, node, agent, attempt, pending,
        selector: &spec.selector, prompt: &spec.prompt, inputs: &spec.inputs, task: spec.task,
    };
    let reply = INFERENCE.emit((&mut *tx, request)).await.map_err(unavailable)??;
    match reply {
        Outcome::Deferred => defer(tx, run).await,
        Outcome::Failed if !started => {
            // Do not retain a digest for inputs that were never submitted.
            sqlx::query(statements::ADVANCE_UPDATE_NODE_ATTEMPTS)
                .bind(attempt).execute(&mut **tx).await?;
            Ok(Outcome::Failed)
        }
        Outcome::Waiting => {
            sqlx::query(statements::ADVANCE_UPDATE_RUNS)
                .bind(run).execute(&mut **tx).await?;
            Ok(Outcome::Waiting)
        }
        other => Ok(other),
    }
}

pub async fn record_attempt(
    db: &mut PgConnection, node: Uuid, attempt: Uuid, identity: Uuid, prompt: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        statements::RECORD_ATTEMPT_INSERT_NODE_ATTEMPTS,
    )
    .bind(attempt)
    .bind(node)
    .bind(input_marker(prompt))
    .execute(&mut *db)
    .await?;
    sqlx::query(
        statements::RECORD_ATTEMPT_UPDATE_NODE_RUNS,
    )
    .bind(node)
    .bind(identity)
    .execute(&mut *db)
    .await?;
    Ok(())
}

pub async fn authorize_decision(
    db: &mut PgConnection,
    d: &Occurrence,
    prompt: &str,
) -> Result<Option<Selector>, sqlx::Error> {
    let active: Option<(i32, Value, Value, String)> = sqlx::query_as(
        statements::AUTHORIZE_DECISION_SELECT_RUNS
    ).bind(d.run).bind(d.node).bind(d.attempt).bind(d.agent).bind(d.requester).bind(input_marker(prompt))
     .bind(d.identity.to_string()).bind(PROFILE)
     .fetch_optional(&mut *db).await?;
    let Some((definition, snapshot, data, node)) = active else {
        return Ok(None);
    };
    let interactive = super::native_launch::interactive(&snapshot);
    let Some(plan) = Plan::in_run(&snapshot, d.run, d.agent)
        .filter(|plan| plan.is_scheduled() || interactive && plan.is_interactive())
    else {
        return Ok(None);
    };
    let Some(spec) = plan.model_prompt(&node, &data) else {
        return Ok(None);
    };
    if spec.task != d.task
        || spec.prompt != prompt
    {
        return Ok(None);
    }
    if interactive {
        return Ok(super::native_launch::still_allowed(db, d.run, &snapshot, true)
            .await?.then_some(spec.selector));
    }
    let by_agent = snapshot["scheduled_by_agent"].as_bool().unwrap_or(false);
    Ok(visible_definition(db, d.agent, definition, by_agent)
        .await?
        .is_some_and(|current| {
            current.engine == "galaris" && snapshot["workflow_id"] == current.workflow
        }).then_some(spec.selector))
}
