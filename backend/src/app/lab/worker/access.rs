//! Recheck the live Lab grant when claiming work, and bill the original
//! requester independently of the agent's current manager or dataset owner.
use crate::app::{
    connection::capabilities::{self, Capability, Kind, State},
    llm::model_admission::contact_budget_blocked,
};
use sqlx::PgConnection;
use uuid::Uuid;

#[cfg(test)]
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
    let service = sqlx::query_scalar::<_, i32>("SELECT id FROM public.services WHERE code='lab'")
        .fetch_optional(&mut *db)
        .await?;
    let Some(service) = service else {
        return Ok(false);
    };
    capabilities::lock_service_policy_read(db, service).await?;
    let accounts = sqlx::query_scalar::<_, i32>(
        "SELECT c.id FROM public.connections c
         JOIN public.services s ON s.id=c.service_id AND s.code='lab'
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE c.agent_id=$1 AND c.service_id=$2 AND c.active
         ORDER BY c.id FOR SHARE OF s,c,a",
    )
    .bind(agent)
    .bind(service)
    .fetch_all(&mut *db)
    .await?;
    let capability = Capability {
        name,
        kind: Kind::Tool,
        native: true,
        default: State::Ask,
    };
    for account in accounts {
        // Use the same resolver as native_capabilities::policy. Storage errors
        // must abort the claim rather than permanently revoke the benchmark.
        match capabilities::resolve(db, account, service, capability).await {
            Ok(policy) if policy.effective_state == State::Enabled => return Ok(true),
            Err(capabilities::Error::Storage(error)) => return Err(error),
            _ => {}
        }
    }
    Ok(false)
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
