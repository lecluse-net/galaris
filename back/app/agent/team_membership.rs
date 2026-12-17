//! Team administration reads and writes membership without changing Agent settings.

use axum::{
    Extension, Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::{get, put},
};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgConnection};

use crate::core::{
    authorize,
    events::Fact,
    http::{ApiError, AppState, localized},
    team::audit_agent_membership,
    user::{Actor, lock_account_sharing},
};

const ACCESS: &str = "TEAM_ACCESS";
const MEMBERS_EDIT: &str = "TEAM_MEMBERS_EDIT";
pub(crate) type Project = fn(&mut PgConnection, i32, i32) -> BoxFuture<'_, Result<(), sqlx::Error>>;

#[derive(Clone, Copy)]
struct Projection(Project);

pub(crate) fn routes(project: Project) -> Router<AppState> {
    Router::new()
        .route("/api/agents/teams/agents", get(agents))
        .route(
            "/api/agents/teams/{team}/members/{agent}",
            put(change_membership),
        )
        .layer(Extension(Projection(project)))
}

#[derive(FromRow, Serialize)]
struct DirectoryAgent {
    id: i32,
    label: String,
    code: String,
    manager_user_id: i32,
    team_ids: Vec<i32>,
    has_avatar: bool,
}

async fn agents(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<DirectoryAgent>>, ApiError> {
    let mut db = state.pool.begin().await?;
    if !authorize::lock_any(&mut db, actor.user.id, actor.role_id, &[ACCESS]).await? {
        return Err(missing_privilege(&headers, ACCESS));
    }
    let mut rows = sqlx::query_as::<_, DirectoryAgent>(
        r#"SELECT a.id, a.first_name || ' ' || a.last_name AS label, a.code,
                  a.user_id AS manager_user_id, a.avatar IS NOT NULL AS has_avatar,
                  ARRAY(SELECT member.team_id FROM public.agent_teams member
                        JOIN public.agent_groups team ON team.id = member.team_id
                        WHERE member.agent_id = a.id AND team.deleted_at IS NULL
                        ORDER BY member.team_id) AS team_ids
           FROM public.agents a WHERE a.deleted_at IS NULL
           ORDER BY lower(a.first_name) COLLATE "und-x-icu",
                    lower(a.last_name) COLLATE "und-x-icu", a.id"#,
    )
    .fetch_all(&mut *db)
    .await?;
    db.commit().await?;
    for row in &mut rows {
        row.label = row.label.trim().to_owned();
    }
    Ok(Json(rows))
}

fn missing_privilege(headers: &HeaderMap, privilege: &str) -> ApiError {
    let message = localized(headers, ["Missing privilege", "Privilège manquant", "缺少权限"]);
    ApiError::new(StatusCode::FORBIDDEN, format!("{message}: ['{privilege}']"))
}

#[derive(Deserialize)]
struct Membership {
    present: bool,
}

async fn change_membership(
    State(state): State<AppState>,
    Extension(projection): Extension<Projection>,
    actor: Actor,
    headers: HeaderMap,
    Path((team, agent)): Path<(i32, i32)>,
    body: Result<Json<Membership>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    for privilege in [ACCESS, MEMBERS_EDIT] {
        authorize::require_any(&state.pool, &actor, &headers, &[privilege]).await?;
    }
    let Json(body) = body.map_err(|_| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(&headers, [
                "Invalid membership request", "Demande d’appartenance invalide", "成员关系请求无效",
            ]),
        )
    })?;
    let mut db = state.pool.begin().await?;
    lock_account_sharing(&mut db).await?;
    actor.lock_grant(&mut db, &headers, &[ACCESS]).await?;
    super::creation::require_locked(&mut db, &actor, &headers, &[MEMBERS_EDIT]).await?;
    let changed =
        set_membership(&mut db, projection.0, actor.user.id, team, agent, body.present).await?;
    let fact = if body.present { Fact::AgentTeamJoined } else { Fact::AgentTeamLeft };
    fact.commit_if(db, changed).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Apply the membership and its derived access under the caller's sharing lock.
pub(super) async fn set_membership(
    db: &mut PgConnection,
    project: Project,
    actor: i32,
    team: i32,
    agent: i32,
    present: bool,
) -> Result<bool, ApiError> {
    let team_found = sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.agent_groups WHERE id=$1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(team)
    .fetch_optional(&mut *db)
    .await?;
    if team_found.is_none() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "Team not found"));
    }
    let agent_found = sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(agent)
    .fetch_optional(&mut *db)
    .await?;
    if agent_found.is_none() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "Agent not found"));
    }
    let mutation = if present {
        "INSERT INTO public.agent_teams(team_id,agent_id) VALUES($1,$2)
         ON CONFLICT (agent_id,team_id) DO NOTHING"
    } else {
        "DELETE FROM public.agent_teams WHERE team_id=$1 AND agent_id=$2"
    };
    let changed = sqlx::query(mutation)
        .bind(team)
        .bind(agent)
        .execute(&mut *db)
        .await?
        .rows_affected() != 0;
    if changed {
        project(db, team, agent).await?;
        crate::app::memory::realtime::invalidate_team_access(db).await?;
    }
    let before = if changed { !present } else { present };
    audit_agent_membership(db, actor, team, agent, before, present).await?;
    Ok(changed)
}

#[cfg(test)]
mod tests;
