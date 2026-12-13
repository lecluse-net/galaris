use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::Actor,
};
use axum::http::{HeaderMap, StatusCode};
use sqlx::{Postgres, Transaction};

pub(super) async fn for_agent(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    privileges: &[&str],
) -> Result<Transaction<'static, Postgres>, ApiError> {
    let mut db = state.pool.begin().await?;
    if !authorize::lock_any(&mut db, actor.user.id, actor.role_id, privileges).await? {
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
    if !manages(&mut db, actor, agent).await? {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                headers,
                ["Agent not found", "Agent introuvable", "找不到智能体"],
            ),
        ));
    }
    Ok(db)
}

pub(super) async fn manages(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    agent: i32,
) -> Result<bool, sqlx::Error> {
    let global =
        authorize::lock_any(db, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    Ok(sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.agents
             WHERE id=$1 AND (user_id=$2 OR $3) AND deleted_at IS NULL FOR SHARE",
    )
    .bind(agent)
    .bind(actor.user.id)
    .bind(global)
    .fetch_optional(&mut **db)
    .await?
    .is_some())
}
