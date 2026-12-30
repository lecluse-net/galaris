//! Team administration reads and writes membership without changing Agent settings.

use axum::{
    Extension, Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::{get, put},
};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;

use crate::core::{
    authorize,
    events::Fact,
    http::{ApiError, AppState, localized},
    team::{audit_agent_membership, audit_agent_memberships},
    user::{Actor, lock_account_sharing},
};

const ACCESS: &str = "TEAM_ACCESS";
const MEMBERS_EDIT: &str = "TEAM_MEMBERS_EDIT";
pub(crate) type Project = fn(&mut PgConnection) -> BoxFuture<'_, Result<(), sqlx::Error>>;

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

#[derive(Serialize)]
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
    let entries = super::management_read::options::teams(&state.pool, &actor)
        .await?
        .ok_or_else(|| missing_privilege(&headers, ACCESS))?;
    let rows = entries.iter().map(|entry| {
        let mut team_ids: Vec<_> = entry.teams.iter().map(|team| team.id).collect();
        team_ids.sort_unstable();
        DirectoryAgent {
            id: entry.id,
            label: entry.label.trim().to_owned(),
            code: entry.code.clone(),
            manager_user_id: entry.manager_user_id,
            team_ids,
            has_avatar: entry.has_avatar,
        }
    }).collect();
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
    authorize::require_all(&state.pool, &actor, &headers, &[ACCESS, MEMBERS_EDIT]).await?;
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
    let grants = actor.lock_grants(&mut db, &headers, &[ACCESS], &[MEMBERS_EDIT]).await?;
    super::creation::require_grants(&grants, &headers, &[MEMBERS_EDIT])?;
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
    if crate::core::team::lock_active(db, &[team]).await?.is_empty() {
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
    let change = [team];
    let (add, remove): (&[i32], &[i32]) = if present { (&change, &[]) } else { (&[], &change) };
    let changed = apply_locked(db, project, actor, agent, add, remove).await?;
    if changed.is_empty() {
        // An explicit idempotent request still has its own audit record.
        audit_agent_membership(db, actor, team, agent, present, present).await?;
    }
    Ok(!changed.is_empty())
}

/// Caller holds the sharing lock, the active agent and all affected teams.
/// The projections and ordered audit describe exactly the returned rows.
pub(super) async fn apply_locked(
    db: &mut PgConnection,
    project: Project,
    actor: i32,
    agent: i32,
    add: &[i32],
    remove: &[i32],
) -> Result<Vec<Fact>, sqlx::Error> {
    if add.is_empty() && remove.is_empty() {
        return Ok(Vec::new());
    }
    let changes = sqlx::query_as::<_, (i32, bool)>(
        "WITH added AS (
           INSERT INTO public.agent_teams(team_id,agent_id)
           SELECT team_id,$1 FROM unnest($2::integer[]) AS requested(team_id)
           ON CONFLICT (agent_id,team_id) DO NOTHING RETURNING team_id
         ), removed AS (
           DELETE FROM public.agent_teams WHERE agent_id=$1 AND team_id=ANY($3)
           RETURNING team_id
         )
         SELECT team_id,true FROM added UNION ALL SELECT team_id,false FROM removed
         ORDER BY team_id",
    )
    .bind(agent)
    .bind(add)
    .bind(remove)
    .fetch_all(&mut *db)
    .await?;
    if changes.is_empty() {
        return Ok(Vec::new());
    }
    // Sharing triggers project each row. Signal the resulting document and
    // memory access once for the whole transaction.
    project(db).await?;
    crate::app::memory::realtime::invalidate_team_access(db).await?;
    audit_agent_memberships(db, actor, agent, &changes).await?;
    Ok(changes.into_iter().map(|(_, joined)| {
        if joined { Fact::AgentTeamJoined } else { Fact::AgentTeamLeft }
    }).collect())
}

#[cfg(test)]
#[path = "tests/team_membership/mod.rs"]
mod tests;
