//! Archive the Agent without deleting its identity or leaving derived authority.

use axum::{
    Extension, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::delete,
};
use futures_util::future::BoxFuture;
use sqlx::{FromRow, PgConnection};

use super::{creation::release_code, edit::SkillCatalogueLock};
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::{Actor, lock_account_sharing},
};

type Effect = fn(&mut PgConnection, i32) -> BoxFuture<'_, Result<(), sqlx::Error>>;

#[derive(Clone, Copy)]
pub(crate) struct Projections {
    pub(crate) lock_skills: SkillCatalogueLock,
    pub(crate) deactivate_owned_skills: Effect,
    pub(crate) document: Effect,
}

pub(crate) fn routes(project: Projections) -> Router<AppState> {
    Router::new()
        .route("/api/agents/{id}", delete(archive))
        .layer(Extension(project))
}

#[derive(FromRow)]
struct Agent {
    user_id: i32,
    code: String,
}

async fn archive(
    State(state): State<AppState>,
    Extension(project): Extension<Projections>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    let edit = &["AGENT_EDIT"];
    authorize::require_any(&state.pool, &actor, &headers, edit).await?;
    let mut db = state.pool.begin().await?;
    lock_account_sharing(&mut db).await?;
    let global = super::creation::lock_editor(&mut db, &actor, &headers, false)
        .await?
        .contains("AGENT_MANAGE_ALL");
    (project.lock_skills)(&mut db).await?;
    archive_in(&mut db, project, actor.user.id, global, &headers, id).await?;
    crate::core::store::Invalidation::listeners(&["agents", "agent_teams", "connections", "connection_params"]).commit(db).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn archive_in(
    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project: Projections,
    operator: i32,
    global: bool,
    headers: &HeaderMap,
    id: i32,
) -> Result<(), ApiError> {
    let current = sqlx::query_as::<_, Agent>(
        "SELECT user_id,code FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut **db)
    .await?;
    if !global
        && current
            .as_ref()
            .is_none_or(|agent| agent.user_id != operator)
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                headers,
                [
                    "Only the assigned manager or a global Agent manager can archive this agent",
                    "Seul le gestionnaire désigné ou un gestionnaire global des agents peut archiver cet agent",
                    "只有指定的管理者或全局智能体管理者可以归档此智能体",
                ],
            ),
        ));
    }
    let current = current.ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                headers,
                ["Agent not found", "Agent introuvable", "未找到智能体"],
            ),
        )
    })?;
    release_code(db, id, &current.code, headers).await?;
    sqlx::query("UPDATE public.agents SET deleted_at=clock_timestamp(),deleted_by=$2 WHERE id=$1")
        .bind(id)
        .bind(operator)
        .execute(&mut **db)
        .await?;
    (project.deactivate_owned_skills)(db, id).await?;
    (project.document)(db, id).await?;
    crate::app::memory::stage_agent_archive(db, id).await?;
    Ok(())
}

#[cfg(test)]
#[path = "tests/archive/mod.rs"]
mod tests;
