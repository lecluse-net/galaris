//! Recheck the live Lab grant when claiming work, and bill the original
//! requester independently of the agent's current manager or dataset owner.
use crate::app::{
    connection::capabilities::{self, Capability, Kind, State},
    inference::model_admission::contact_budget_blocked,
};
use sqlx::PgConnection;
use uuid::Uuid;

#[cfg(test)]
#[path = "../tests/worker/access/mod.rs"]
mod tests;

/// The enclosing claim transaction retains the policy and account locks
/// until the lease has been recorded. No interactive approval is in scope.
pub(super) async fn authorized(
    db: &mut PgConnection,
    agent: Option<i32>,
    action: &str,
) -> Result<bool, sqlx::Error> {
    let Some(agent) = agent else {
        return Ok(false);
    };
    let name = match action {
        "" => "lab_run_start",
        "lab_run_start" | "lab_run_resume" | "lab_run_rejudge" => action,
        _ => return Ok(false),
    };
    let capability = Capability {
        name,
        kind: Kind::Tool,
        native: true,
        default: State::Ask,
    };
    // Storage failures must abort the claim rather than revoke the benchmark.
    match capabilities::lock_agent_enabled(db, agent, "lab", capability).await {
        Ok(enabled) => Ok(enabled),
        Err(capabilities::Error::Storage(error)) => Err(error),
        Err(_) => Ok(false),
    }
}

/// Live lab_run attribution from llm.user_attribution. Include historical
/// provenance, even if a work item has since been archived.
pub(super) async fn budget_user(
    db: &mut PgConnection,
    run: Uuid,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(include_str!("access/budget_user.sql"))
        .bind(run)
        .fetch_optional(db)
        .await
}

pub(super) async fn budget_blocked(db: &mut PgConnection, run: Uuid) -> Result<bool, sqlx::Error> {
    let Some(user) = budget_user(db, run).await? else {
        return Ok(false);
    };
    contact_budget_blocked(db, user)
        .await
        .map_err(|error| sqlx::Error::Protocol(format!("Lab budget check failed: {error}")))
}
