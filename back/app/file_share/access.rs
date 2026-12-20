use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::Actor,
};
use axum::http::{HeaderMap, StatusCode};
use sqlx::{Postgres, Transaction};
use std::collections::BTreeSet;

pub(super) fn any(grants: &BTreeSet<String>, codes: &[&str]) -> bool {
    codes.iter().any(|code| grants.contains(*code))
}

pub(super) async fn for_agent_with_grants(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    required: &[&str],
    extra: &[&str],
) -> Result<(Transaction<'static, Postgres>, BTreeSet<String>), ApiError> {
    let mut db = state.pool.begin().await?;
    let codes = [required, extra, &["AGENT_MANAGE_ALL"]].concat();
    let grants = authorize::lock_granted_codes_in(&mut db, actor.user.id, actor.role_id, &codes).await?;
    if !any(&grants, required) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                headers,
                [
                    "Required privilege missing",
                    "Privilège requis manquant",
                    "权限不足",
                ],
            ),
        ));
    }
    let global = grants.contains("AGENT_MANAGE_ALL");
    if !crate::app::agent::lock_managed(&mut db, agent, actor.user.id, global).await? {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                headers,
                ["Agent not found", "Agent introuvable", "找不到智能体"],
            ),
        ));
    }
    Ok((db, grants))
}

pub(super) async fn for_agent(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    privileges: &[&str],
) -> Result<Transaction<'static, Postgres>, ApiError> {
    let (db, _) = for_agent_with_grants(state, actor, headers, agent, privileges, &[]).await?;
    Ok(db)
}
