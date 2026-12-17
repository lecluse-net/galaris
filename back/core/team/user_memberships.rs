use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State, rejection::{JsonRejection, QueryRejection}},
    http::{HeaderMap, StatusCode},
    routing::{get, put},
};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, PgExecutor, Postgres, Transaction, types::Json as SqlJson};

use crate::core::{
    authorize,
    events::Fact,
    http::{ApiError, AppState, query_flag},
    user::{AccountActor, Actor, LocalizedAccount, lock_account_sharing},
};

use super::administration;

const ACCESS: &str = "TEAM_ACCESS";
pub(super) const EDIT: &str = "TEAM_EDIT";
const MEMBERS: &str = "TEAM_MEMBERS_EDIT";
// Some(user) means a human membership changed; None means the team was archived.
type Project = fn(&mut PgConnection, i32, Option<i32>) -> BoxFuture<'_, Result<(), sqlx::Error>>;
#[derive(Clone, Copy)]
pub(super) struct Projection(pub(super) Project);

pub(crate) fn routes(project: Project) -> Router<AppState> {
    Router::new()
        .route("/api/teams", get(teams).post(administration::create_team))
        .route(
            "/api/teams/{team}",
            put(administration::update_team).delete(administration::archive_team),
        )
        .route("/api/teams/{team}/position", put(administration::move_team))
        .route("/api/teams/humans", get(human_search))
        .route("/api/teams/human-selection", get(human_selection))
        .route("/api/teams/{team}/humans", get(team_humans))
        .route("/api/teams/{team}/humans/{user}", put(change_membership))
        .route("/api/teams/{team}/manager", put(change_manager))
        .layer(Extension(Projection(project)))
}

#[derive(Deserialize, Serialize, FromRow)]
struct Human {
    id: i32,
    label: String,
    active: bool,
    avatar_url: Option<String>,
}

const HUMAN:&str="u.id,coalesce(nullif(u.display_name,''),u.email) AS label,u.is_active AS active,
    CASE WHEN u.avatar_key IS NOT NULL AND u.avatar_mime_type IS NOT NULL THEN '/api/auth/avatars/'||u.avatar_key::text END AS avatar_url";

#[derive(Serialize, FromRow)]
pub(super) struct Summary {
    #[serde(flatten)]
    #[sqlx(flatten)]
    pub(super) fields: TeamFields,
    human_count: i64,
    human_members: SqlJson<Vec<Human>>,
    manager: Option<SqlJson<Human>>,
}

#[derive(Serialize, FromRow)]
pub(super) struct TeamFields {
    id: i32,
    name: String,
    description: String,
    order: i32,
    pub(super) manager_user_id: Option<i32>,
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

pub(super) async fn summaries(
    db: impl PgExecutor<'_>,
    user: Option<i32>,
    team: Option<i32>,
) -> Result<Vec<Summary>, sqlx::Error> {
    sqlx::query_as(&format!("SELECT t.id,t.name,t.description,t.\"order\",t.manager_user_id,
        tally.n AS human_count, CASE WHEN tally.n<=3 THEN coalesce((SELECT json_agg(h ORDER BY h.id) FROM
            (SELECT {HUMAN} FROM team_users m JOIN users u ON u.id=m.user_id WHERE m.team_id=t.id) h),'[]'::json)
            ELSE '[]'::json END AS human_members,
        (SELECT row_to_json(h) FROM (SELECT {HUMAN} FROM users u WHERE u.id=t.manager_user_id) h) AS manager
        FROM agent_groups t CROSS JOIN LATERAL (SELECT count(*) AS n FROM team_users WHERE team_id=t.id) tally
        WHERE t.deleted_at IS NULL AND ($1::integer IS NULL OR EXISTS (SELECT FROM team_users WHERE user_id=$1 AND team_id=t.id))
          AND ($2::integer IS NULL OR t.id=$2)
        ORDER BY t.\"order\", t.name,t.id"))
        .bind(user).bind(team).fetch_all(db).await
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
    if query.search.chars().count() > 200
        || query.search.contains('\0')
        || !(1..=500).contains(&query.limit)
    {
        return Err(invalid("Invalid human directory filter"));
    }
    let search = (!query.search.trim().is_empty()).then(|| format!("%{}%", query.search.trim()));
    let rows=sqlx::query_as(&format!("SELECT {HUMAN} FROM users u WHERE (NOT $1 OR u.is_active)
        AND ($2::text IS NULL OR u.email ILIKE $2 OR u.display_name ILIKE $2) ORDER BY u.id LIMIT $3"))
        .bind(query_flag(query.active_only.as_deref())?.unwrap_or_default()).bind(search).bind(query.limit).fetch_all(&state.pool).await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
struct SelectionQuery {
    #[serde(default)]
    self_only: Option<String>,
}
#[derive(Deserialize, Serialize)]
struct SelectedTeam {
    id: i32,
    name: String,
    order: i32,
}
#[derive(Serialize, FromRow)]
struct Selection {
    id: i32,
    teams: SqlJson<Vec<SelectedTeam>>,
}

async fn human_selection(
    State(state): State<AppState>,
    AccountActor(actor): AccountActor,
    query: Result<Query<SelectionQuery>, QueryRejection>,
) -> Result<Json<Vec<Selection>>, ApiError> {
    let Query(query) = query.map_err(|_| invalid("Invalid team filter"))?;
    let directory = !query_flag(query.self_only.as_deref())?.unwrap_or_default()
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
    let rows = sqlx::query_as(
        "SELECT u.id, coalesce((SELECT json_agg(t ORDER BY t.\"order\",t.id) FROM
        (SELECT g.id,g.name,g.\"order\" FROM agent_groups g JOIN team_users m ON m.team_id=g.id
        WHERE g.deleted_at IS NULL AND m.user_id=u.id) t),'[]'::json) AS teams
        FROM users u WHERE u.is_active AND ($1 OR u.id=$2) ORDER BY u.id",
    )
    .bind(directory)
    .bind(actor.user.id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(rows))
}

async fn team_humans(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(team): Path<i32>,
) -> Result<Json<Vec<Human>>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &[ACCESS]).await?;
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    require_team(&mut *tx, team, false).await?;
    let humans=sqlx::query_as(&format!("SELECT {HUMAN} FROM users u JOIN team_users m ON m.user_id=u.id WHERE m.team_id=$1 ORDER BY u.id"))
        .bind(team).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(humans))
}

pub(super) fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

async fn require_team(
    db: impl PgExecutor<'_>,
    team: i32,
    lock: bool,
) -> Result<Option<i32>, ApiError> {
    let base = "SELECT manager_user_id FROM agent_groups WHERE id=$1 AND deleted_at IS NULL";
    let sql = format!("{base}{}", if lock { " FOR UPDATE" } else { "" });
    sqlx::query_scalar(&sql)
        .bind(team)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Team not found"))
}

pub(crate) async fn audit(
    db: &mut PgConnection,
    actor: i32,
    action: &str,
    details: Value,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO team_audit(action,details,created_by) VALUES($1,$2,$3)")
        .bind(action)
        .bind(details)
        .bind(actor)
        .execute(db)
        .await?;
    Ok(())
}

pub(crate) async fn audit_agent_membership(
    db: &mut PgConnection,
    actor: i32,
    team: i32,
    agent: i32,
    before: bool,
    after: bool,
) -> Result<(), sqlx::Error> {
    audit(
        db,
        actor,
        "team.agent",
        json!({"team":team,"agent":agent,"before":before,"after":after}),
    )
    .await
}

/// Called inside the caller's sharing transaction. Return the user's current
/// eligibility only when membership changed so projections cannot lag writes.
pub(crate) async fn set_membership(
    db: &mut PgConnection,
    actor: i32,
    team: i32,
    user: i32,
    present: bool,
) -> Result<Option<bool>, ApiError> {
    let manager = require_team(&mut *db, team, true).await?;
    if !present && manager == Some(user) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Choose another team manager before removing this member",
        ));
    }
    let live = sqlx::query_scalar::<_, bool>("SELECT is_active FROM users WHERE id=$1")
        .bind(user)
        .fetch_optional(&mut *db)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "User not found"))?;
    let sql = if present {
        "INSERT INTO team_users(team_id,user_id) VALUES($1,$2) ON CONFLICT DO NOTHING"
    } else {
        "DELETE FROM team_users WHERE team_id=$1 AND user_id=$2"
    };
    let changed = sqlx::query(sql)
        .bind(team)
        .bind(user)
        .execute(&mut *db)
        .await?
        .rows_affected()
        > 0;
    audit(db,actor,"team.human",json!({"team":team,"user":user,"before":if changed {!present}else{present},"after":present})).await?;
    Ok(changed.then_some(live))
}

pub(crate) async fn assign_manager(
    db: &mut PgConnection,
    actor: i32,
    team: i32,
    user: i32,
) -> Result<bool, ApiError> {
    let previous = require_team(&mut *db, team, true).await?;
    validate_manager(db, team, user).await?;
    if previous != Some(user) {
        sqlx::query(
            "UPDATE agent_groups SET manager_user_id=$2,updated_by=$3,updated_at=now() WHERE id=$1",
        )
        .bind(team)
        .bind(user)
        .bind(actor)
        .execute(&mut *db)
        .await?;
        audit(
            db,
            actor,
            "team.manager",
            json!({"team":team,"before":previous,"after":user}),
        )
        .await?;
    }
    Ok(previous != Some(user))
}

pub(super) async fn validate_manager(
    db: &mut PgConnection,
    team: i32,
    user: i32,
) -> Result<(), ApiError> {
    let eligible = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM team_users m JOIN users u ON u.id=m.user_id
        WHERE m.team_id=$1 AND m.user_id=$2 AND (u.is_active OR u.invitation_pending))",
    )
    .bind(team)
    .bind(user)
    .fetch_one(&mut *db)
    .await?;
    if !eligible {
        return Err(invalid(
            "The team manager must be an active or invited human member of this team",
        ));
    }
    Ok(())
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
    authorize::require_any(pool, actor, headers, &[ACCESS]).await?;
    authorize::require_any(pool, actor, headers, &[privilege]).await?;
    let mut tx = pool.begin().await?;
    lock_account_sharing(&mut tx).await?;
    actor.lock_grant(&mut tx, headers, &[ACCESS]).await?;
    if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &[privilege]).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            format!("Missing privilege: ['{privilege}']"),
        ));
    }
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

async fn change_membership(
    State(state): State<AppState>,
    Extension(projection): Extension<Projection>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path((team, user)): Path<(i32, i32)>,
    body: Result<Json<Membership>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let mut tx = begin(&state.pool, &actor, &headers, MEMBERS, true).await?;
    let Json(body) = body.map_err(|_| invalid("Invalid membership request"))?;
    let changed = set_membership(&mut tx, actor.user.id, team, user, body.present)
        .await?
        .is_some();
    if changed {
        (projection.0)(&mut tx, team, Some(user)).await?;
    }
    let fact = if body.present { Fact::TeamUserJoined } else { Fact::TeamUserLeft };
    fact.commit_if(tx, changed).await?;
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
    Fact::TeamUpdated.commit_if(tx, changed).await?;
    Ok(StatusCode::NO_CONTENT)
}
