//! Task-owned boundary for a revisioned browser retry.

use galaris_checkpoint::policy::Retry as Checkpoint;
use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use serde_json::Value;

use crate::{
    manual_run,
    recent_read::{PUBLIC_FIELDS, project_row},
    retry_control, standalone_execution, standalone_retry,
    task_events::notify_update,
    tree_control::Scope,
};

pub enum ResultState {
    Applied { requester: i32, task: Value },
    NotFound,
    SchedulerDisabled,
    Unsupported,
    Revision(i32),
    Busy,
    Terminal(String),
    DeliveryIdentity,
    DeliveryUnavailable,
    DeliveryContract,
    InvalidPlan,
    InvalidCheckpoint,
}

/// This transaction is owned by the authenticated HTTP caller. Reuse the
/// same closed-plan/receipt solver as the legacy Task command, under the exact
/// current Agent management lock. Don't enter Python for an opaque checkpoint.
pub async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    global: bool,
    id: &str,
    revision: i32,
    scheduler: bool,
) -> Result<ResultState, Error> {
    let Some(row) = query(
        "SELECT t.agent_id
           FROM public.tasks t
          WHERE t.id=$1::text::uuid AND t.deleted_at IS NULL AND t.agent_id IS NOT NULL
            AND ($3 OR EXISTS (
               SELECT FROM public.agents a WHERE a.id=t.agent_id AND a.user_id=$2 AND a.deleted_at IS NULL
            )) FOR UPDATE OF t NOWAIT",
    ).bind(id).bind(actor).bind(global).fetch_optional(&mut **tx).await? else {
        return Ok(ResultState::NotFound);
    };
    let agent: i32 = row.try_get("agent_id")?;
    if !global && query_scalar::<_, i32>(
        "SELECT id FROM public.agents WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL FOR SHARE",
    ).bind(agent).bind(actor).fetch_optional(&mut **tx).await?.is_none() {
        return Ok(ResultState::NotFound);
    }
    let scope = Scope::Observed { agent: Some(agent) };
    if let Some(result) = retry_control::standalone_rejection(tx, id, &scope, revision).await? {
        return if result["state"] == "not_found" {
            Ok(ResultState::NotFound)
        } else {
            rejection(&result)
        };
    }
    let Some(witness) = standalone_retry::proof(tx, id).await? else {
        return Ok(ResultState::Unsupported);
    };
    if !scheduler {
        return Ok(ResultState::SchedulerDisabled);
    }
    let result =
        retry_control::locked_with(tx, id, &scope, Some(revision), Some(actor), &mut |_| {
            Ok(Checkpoint::Invalid)
        })
        .await?;
    match result["state"].as_str() {
        Some("retried") => (),
        Some("not_found") => return Ok(ResultState::NotFound),
        Some("retry_conflict") => return rejection(&result),
        _ => return Err(Error::Protocol("invalid Task retry outcome".into())),
    }
    let changed = result["changed"].as_array().ok_or_else(invalid)?;
    let ids = changed
        .iter()
        .map(|value| value.as_str().ok_or_else(invalid))
        .collect::<Result<Vec<_>, _>>()?;
    if ids != [id] {
        return Err(invalid());
    }
    let sql =
        format!("SELECT {PUBLIC_FIELDS} FROM public.tasks AS task WHERE task.id=$1::text::uuid");
    let snapshot = project_row(query(&sql).bind(id).fetch_one(&mut **tx).await?)?;
    standalone_retry::stage(tx, id, &witness).await?;
    let Some(requester) = standalone_execution::retry_ready(tx, id).await? else {
        return Ok(ResultState::Unsupported);
    };
    // NOTIFY becomes visible at commit. Render the committed transition from
    // under our lock so the worker may not overwrite the HTTP result.
    notify_update(tx, id).await?;
    manual_run::wake(tx, id).await?;
    Ok(ResultState::Applied {
        requester,
        task: snapshot,
    })
}

fn invalid() -> Error {
    Error::Protocol("invalid Task retry outcome".into())
}

fn rejection(result: &Value) -> Result<ResultState, Error> {
    Ok(match result["problem"].as_str() {
        Some("revision") => ResultState::Revision(
            result["current"]
                .as_i64()
                .and_then(|current| i32::try_from(current).ok())
                .ok_or_else(invalid)?,
        ),
        Some("action_running") => ResultState::Busy,
        Some("terminal_required") => {
            ResultState::Terminal(result["phase"].as_str().ok_or_else(invalid)?.to_owned())
        }
        Some("delivery_identity") => ResultState::DeliveryIdentity,
        Some("delivery_unavailable") => ResultState::DeliveryUnavailable,
        Some("delivery_contract") => ResultState::DeliveryContract,
        Some("invalid_plan") => ResultState::InvalidPlan,
        Some("invalid_checkpoint") => ResultState::InvalidCheckpoint,
        _ => return Err(invalid()),
    })
}
