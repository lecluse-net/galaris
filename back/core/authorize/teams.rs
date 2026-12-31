use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State, rejection::{JsonRejection, QueryRejection}},
    http::{HeaderMap, StatusCode},
    routing::{get, put},
};
use serde::Deserialize;
use sqlx::{Postgres, Transaction};
use crate::core::{
    authorize, store::Invalidation,
    http::{ApiError, AppState, query_flag},
    user::{
        lifecycle::membership_invalidations,
        AccountActor, Actor, Human, LocalizedAccount, human_options, lock_account_sharing,
        lock_member_eligibility,
        team::{Project, Projection, Selection, Summary, TeamFields, TeamMove, TeamWrite,
            assign_manager, invalid, lock_team_manager, members, record_membership, selection, summaries},
    },
};

const ACCESS: &str = "TEAM_ACCESS";
pub(super) const EDIT: &str = "TEAM_EDIT";
const MEMBERS: &str = "TEAM_MEMBERS_EDIT";
pub fn routes(project: Project) -> Router<AppState> {
    Router::new()
        .route("/api/teams", get(teams).post(create_team))
        .route(
            "/api/teams/{team}",
            put(update_team).delete(archive_team),
        )
        .route("/api/teams/{team}/position", put(move_team))
        .route("/api/teams/humans", get(human_search))
        .route("/api/teams/human-selection", get(human_selection))
        .route("/api/teams/{team}/humans", get(team_humans))
        .route("/api/teams/{team}/humans/{user}", put(change_membership))
        .route("/api/teams/{team}/manager", put(change_manager))
        .layer(Extension(Projection(project)))
}

#[derive(Deserialize)]
struct TeamQuery {
    user_id: Option<i32>,
}

async fn teams(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    query: Result<Query<TeamQuery>, QueryRejection>,
) -> Result<Json<Vec<Summary>>, ApiError> {
    let Query(query) = query.map_err(|_| invalid("Invalid team filter"))?;
    authorize::require_any(&state.pool, &actor, &headers, &[ACCESS]).await?;
    if query.user_id.is_some_and(|id| id < 1) {
        return Err(invalid("Invalid user identifier"));
    }
    Ok(Json(summaries(&state.pool, query.user_id, None).await?))
}

#[derive(Deserialize)]
struct HumanQuery {
    #[serde(default)]
    search: String,
    #[serde(default = "page_size")]
    limit: i64,
    #[serde(default)]
    active_only: Option<String>,
}
fn page_size() -> i64 {
    500
}

async fn human_search(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    query: Result<Query<HumanQuery>, QueryRejection>,
) -> Result<Json<Vec<Human>>, ApiError> {
    let Query(query) = query.map_err(|_| invalid("Invalid team filter"))?;
    authorize::require_any(&state.pool, &actor, &headers, &[ACCESS]).await?;
    if query.search.contains('\0')
        || query.limit < 1
    {
        return Err(invalid("Invalid human directory filter"));
    }
    let rows = human_options(
        &state.pool,
        &query.search,
        query_flag(query.active_only.as_deref())?.unwrap_or_default(),
        query.limit,
    )
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
struct SelectionQuery {
    #[serde(default)]
    self_only: Option<String>,
}
async fn human_selection(
    State(state): State<AppState>,
    AccountActor(actor): AccountActor,
    query: Result<Query<SelectionQuery>, QueryRejection>,
) -> Result<Json<Vec<Selection>>, ApiError> {
    let Query(query) = query.map_err(|_| invalid("Invalid team filter"))?;
    let self_only = query_flag(query.self_only.as_deref())?.unwrap_or_default();
    let directory = !self_only
        && authorize::check_any(
            &state.pool,
            &actor,
            &[
                ACCESS,
                "READ_USER",
                "CREATE_USER",
                "UPDATE_USER",
                "DELETE_USER",
            ],
        )
        .await?;
    Ok(Json(selection(&state.pool, actor.user.id, directory).await?))
}

async fn team_humans(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(team): Path<i32>,
) -> Result<Json<Vec<Human>>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &[ACCESS]).await?;
    members(&state.pool, team).await?.map(Json)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Team not found"))
}

pub(super) async fn begin<'a>(
    pool: &'a sqlx::PgPool,
    actor: &Actor,
    headers: &HeaderMap,
    privilege: &'static str,
    require_web: bool,
) -> Result<Transaction<'a, Postgres>, ApiError> {
    if require_web {
        actor.require_active_web_session(headers)?;
    }
    let required = [ACCESS, privilege];
    authorize::require_all(pool, actor, headers, &required).await?;
    let mut tx = pool.begin().await?;
    lock_account_sharing(&mut tx).await?;
    actor.lock_identity(&mut tx, headers).await?;
    authorize::lock_all(&mut tx, actor, headers, &required).await?;
    Ok(tx)
}

#[derive(Deserialize)]
struct Membership {
    present: bool,
}
#[derive(Deserialize)]
struct Manager {
    user_id: i32,
}

async fn commit_team_change(
    tx: Transaction<'_, Postgres>,
    changed: bool,
    team_changed: bool,
) -> Result<(), sqlx::Error> {
    if changed {
        Invalidation::commit_all(tx, membership_invalidations(team_changed)).await
    } else {
        tx.commit().await
    }
}

async fn change_membership(
    State(state): State<AppState>,
    Extension(projection): Extension<Projection>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path((team, user)): Path<(i32, i32)>,
    body: Result<Json<Membership>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let mut tx = begin(&state.pool, &actor, &headers, MEMBERS, true).await?;
    let Json(body) = body.map_err(|_| invalid("Invalid membership request"))?;
    let manager = lock_team_manager(&mut tx, team).await?;
    if !body.present && manager == Some(user) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Choose another team manager before removing this member",
        ));
    }
    lock_member_eligibility(&mut tx, user)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "User not found"))?;
    let changed = record_membership(&mut tx, actor.user.id, team, user, body.present).await?;
    if changed {
        (projection.0)(&mut tx, team, Some(user)).await?;
    }
    commit_team_change(tx, changed, false).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn change_manager(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(team): Path<i32>,
    body: Result<Json<Manager>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let mut tx = begin(&state.pool, &actor, &headers, EDIT, true).await?;
    let Json(body) = body.map_err(|_| invalid("Invalid team manager request"))?;
    if body.user_id < 1 {
        return Err(invalid("Invalid user identifier"));
    }
    let changed = assign_manager(&mut tx, actor.user.id, team, body.user_id).await?;
    commit_team_change(tx, changed, true).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn create_team(
    State(state): State<AppState>,
    Extension(project): Extension<Projection>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    body: Result<Json<TeamWrite>, JsonRejection>,
) -> Result<(StatusCode, Json<Summary>), ApiError> {
    let Json(body) = body.map_err(|_| invalid("Invalid team request"))?;
    let name = body.name()?;
    let manager = body.manager()?;
    let mut tx = begin(&state.pool, &actor, &headers, EDIT, true).await?;
    let after = body.create(&mut tx, actor.user.id, name, manager, project).await?;
    Invalidation::commit_all(tx, membership_invalidations(true)).await?;
    Ok((StatusCode::CREATED, Json(after)))
}

pub(super) async fn update_team(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(team): Path<i32>,
    body: Result<Json<TeamWrite>, JsonRejection>,
) -> Result<Json<Summary>, ApiError> {
    let Json(body) = body.map_err(|_| invalid("Invalid team request"))?;
    let name = body.name()?;
    let changes_manager = body.manager_user_id.is_some();
    let mut tx = begin(&state.pool, &actor, &headers, EDIT, changes_manager).await?;
    let (after, changed) = body.update(&mut tx, actor.user.id, name, team).await?;
    commit_team_change(tx, changed, true).await?;
    Ok(Json(after))
}

pub(super) async fn archive_team(
    State(state): State<AppState>,
    Extension(project): Extension<Projection>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(team): Path<i32>,
) -> Result<StatusCode, ApiError> {
    let mut tx = begin(&state.pool, &actor, &headers, EDIT, false).await?;
    TeamFields::archive(&mut tx, team, actor.user.id).await?;
    (project.0)(&mut tx, team, None).await?;
    Invalidation::commit_all(tx, membership_invalidations(true)).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn move_team(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(team): Path<i32>,
    body: Result<Json<TeamMove>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let Json(body) = body.map_err(|_| invalid("Invalid team position request"))?;
    if body.target_team_id < 1 {
        return Err(invalid("Invalid target team identifier"));
    }
    let mut tx = begin(&state.pool, &actor, &headers, EDIT, false).await?;
    if body.reorder(&mut tx, actor.user.id, team).await? {
        crate::core::store::commit(tx, &state.pool, &["agent_groups"]).await?;
    } else {
        tx.commit().await?;
    }
    Ok(StatusCode::NO_CONTENT)
}
