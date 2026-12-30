//! Manager transfer primitive for the Agent editor and its access projections.

use axum::http::{HeaderMap, StatusCode};
use futures_util::future::BoxFuture;
use sqlx::{FromRow, PgConnection, Postgres, Transaction};

use crate::core::http::{ApiError, localized};

#[cfg(test)]
use crate::core::{authorize, user::{Actor, lock_account_sharing}};

pub(crate) type ProjectTransfer =
    fn(&mut PgConnection, i32, i32, i32) -> BoxFuture<'_, Result<(), sqlx::Error>>;

#[derive(Debug, FromRow, PartialEq, Eq)]
pub(crate) struct Manager {
    pub user_id: i32,
    pub authorization_version: i32,
}

/// Standalone entry for the transaction-level permit and projection tests.
/// The live editor has already locked this same state before applying fields.
#[cfg(test)]
pub(crate) async fn transfer_in(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    manager: i32,
    project: ProjectTransfer,
) -> Result<Manager, ApiError> {
    lock_account_sharing(&mut **db).await?;
    if actor.web_session {
        actor.lock_web_session(&mut **db, headers).await?;
    }
    let grants = authorize::lock_granted_codes_in(
        db, actor.user.id, actor.role_id, &["AGENT_EDIT", "AGENT_MANAGE_ALL"],
    ).await?;
    if !grants.contains("AGENT_EDIT") {
        return Err(denied(headers));
    }
    let global = grants.contains("AGENT_MANAGE_ALL");
    let operator = actor.user.id;
    let current = super::lock_approval_owner(db, agent)
        .await?
        .map(|(user_id, authorization_version)| Manager { user_id, authorization_version });
    if !global && (manager != operator || current.as_ref().is_none_or(|value| value.user_id != operator)) {
        return Err(denied(headers));
    }
    let current = current.ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, localized(headers, [
        "Agent not found", "Agent introuvable", "未找到智能体",
    ])))?;
    transfer_locked(db, operator, headers, agent, current, manager, project).await
}

/// Both editors hold the sharing lock, the caller's grants and the agent row.
/// Reject an inactive assignee even when repeating the current assignment.
pub(super) async fn transfer_locked(
    db: &mut Transaction<'_, Postgres>,
    operator: i32,
    headers: &HeaderMap,
    agent: i32,
    current: Manager,
    manager: i32,
    project: ProjectTransfer,
) -> Result<Manager, ApiError> {
    let active = crate::core::user::lock_active(db, manager).await?;
    if active.is_none() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, localized(headers, [
            "Choose an active human manager", "Choisissez un gestionnaire humain actif", "请选择当前有效的人工管理者",
        ])));
    }
    if current.user_id == manager {
        return Ok(current);
    }
    let changed = sqlx::query_as(
        "UPDATE public.agents SET user_id=$2,authorization_version=authorization_version+1,
         updated_at=clock_timestamp(),updated_by=$3 WHERE id=$1
         RETURNING user_id,authorization_version",
    )
    .bind(agent)
    .bind(manager)
    .bind(operator)
    .fetch_one(&mut **db)
    .await?;
    project(&mut **db, agent, current.user_id, manager).await?;
    Ok(changed)
}

#[cfg(test)]
fn denied(headers: &HeaderMap) -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, localized(headers, [
        "Only the current manager or a global Agent manager can edit this agent. Assigning a different manager requires global Agent management.",
        "Seul le gestionnaire actuel ou un gestionnaire global peut modifier cet agent. Le changement de gestionnaire exige la gestion globale des agents.",
        "只有当前管理者或全局智能体管理者可以编辑。转交管理权需要全局智能体管理权限。",
    ]))
}

#[cfg(test)]
#[path = "tests/manager_transfer/mod.rs"]
mod tests;
