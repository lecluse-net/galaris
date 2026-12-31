use std::collections::{BTreeMap, BTreeSet};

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
    store::Invalidation,
    http::{ApiError, AppState, query_flag},
    user::{
        AccountActor, Actor, HUMAN_COLUMNS, Human, LocalizedAccount, Profile, human_options,
        lock_account_sharing, lock_member_eligibility,
    },
};

use super::administration;

pub(crate) async fn has_active_manager(
    db: &mut PgConnection,
    user: i32,
    manager: Option<i32>,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.team_users m JOIN public.agent_groups t ON t.id=m.team_id
         JOIN public.users u ON u.id=t.manager_user_id WHERE m.user_id=$1 AND t.deleted_at IS NULL
         AND u.is_active AND u.id<>$1 AND ($2::integer IS NULL OR u.id=$2))",
    )
    .bind(user)
    .bind(manager)
    .fetch_one(db)
    .await
}

#[derive(Serialize, FromRow)]
pub(crate) struct UserTeam {
    #[serde(skip)]
    user_id: i32,
    id: i32,
    name: String,
}

/// The caller has pinned the active group. Pin the requested human members
/// and their current account eligibility for the same transaction.
pub(crate) async fn lock_member_users(
    db: &mut PgConnection,
    team: i32,
    users: &[i32],
) -> Result<Vec<i32>, sqlx::Error> {
    if users.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(
        "SELECT u.id FROM public.team_users m JOIN public.users u ON u.id=m.user_id AND u.is_active
         WHERE m.team_id=$1 AND u.id=ANY($2) ORDER BY u.id FOR SHARE OF m,u",
    )
    .bind(team)
    .bind(users)
    .fetch_all(db)
    .await
}

/// Membership and display order must come from the same directory snapshot.
pub(crate) async fn teams_for_users(
    db: &mut PgConnection,
    users: &[i32],
) -> Result<BTreeMap<i32, Vec<UserTeam>>, sqlx::Error> {
    let rows = sqlx::query_as::<_, UserTeam>(
        r#"SELECT m.user_id,t.id,t.name
           FROM public.team_users m JOIN public.agent_groups t ON t.id=m.team_id
           WHERE m.user_id=ANY($1) AND t.deleted_at IS NULL ORDER BY t."order",t.name,t.id"#,
    )
    .bind(users)
    .fetch_all(db)
    .await?;
    let mut teams = BTreeMap::<i32, Vec<UserTeam>>::new();
    for team in rows {
        teams.entry(team.user_id).or_default().push(team);
    }
    Ok(teams)
}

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
    sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT t.id,t.name,t.description,t.\"order\",t.manager_user_id,
        tally.n AS human_count, CASE WHEN tally.n<=3 THEN coalesce((SELECT json_agg(h ORDER BY h.id) FROM
            (SELECT {HUMAN_COLUMNS} FROM team_users m JOIN users u ON u.id=m.user_id WHERE m.team_id=t.id) h),'[]'::json)
            ELSE '[]'::json END AS human_members,
        (SELECT row_to_json(h) FROM (SELECT {HUMAN_COLUMNS} FROM users u WHERE u.id=t.manager_user_id) h) AS manager
        FROM agent_groups t CROSS JOIN LATERAL (SELECT count(*) AS n FROM team_users WHERE team_id=t.id) tally
        WHERE t.deleted_at IS NULL AND ($1::integer IS NULL OR EXISTS (SELECT FROM team_users WHERE user_id=$1 AND team_id=t.id))
          AND ($2::integer IS NULL OR t.id=$2)
        ORDER BY t.\"order\", t.name,t.id")))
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
#[derive(Serialize, FromRow)]
struct Selection {
    id: i32,
    teams: SqlJson<Vec<super::Team>>,
}

async fn human_selection(
    State(state): State<AppState>,
    AccountActor(actor): AccountActor,
    query: Result<Query<SelectionQuery>, QueryRejection>,
) -> Result<Json<Vec<Selection>>, ApiError> {
    let Query(query) = query.map_err(|_| invalid("Invalid team filter"))?;
    let self_only = query_flag(query.self_only.as_deref())?.unwrap_or_default();
    Ok(Json(selection(&state.pool, &actor, self_only).await?))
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

async fn selection(
    pool: &sqlx::PgPool,
    actor: &Actor,
    self_only: bool,
) -> Result<Vec<Selection>, sqlx::Error> {
    let directory = !self_only
        && authorize::check_any(
            pool,
            actor,
            &[
                ACCESS,
                "READ_USER",
                "CREATE_USER",
                "UPDATE_USER",
                "DELETE_USER",
            ],
        )
        .await?;
    sqlx::query_as(
        "SELECT u.id, coalesce((SELECT json_agg(t ORDER BY t.\"order\",t.id) FROM
        (SELECT g.id,g.name,g.\"order\" FROM agent_groups g JOIN team_users m ON m.team_id=g.id
        WHERE g.deleted_at IS NULL AND m.user_id=u.id) t),'[]'::json) AS teams
        FROM users u WHERE u.is_active AND ($1 OR u.id=$2) ORDER BY u.id",
    )
    .bind(directory)
    .bind(actor.user.id)
    .fetch_all(pool)
    .await
}

async fn members(pool: &sqlx::PgPool, team: i32) -> Result<Option<Vec<Human>>, sqlx::Error> {
    // One snapshot distinguishes a missing team from a team with no humans.
    let rows = sqlx::query_scalar::<_, Option<SqlJson<Human>>>(sqlx::AssertSqlSafe(format!(
        "SELECT CASE WHEN h.id IS NOT NULL THEN row_to_json(h) END
         FROM public.agent_groups t
         LEFT JOIN LATERAL (
             SELECT {HUMAN_COLUMNS} FROM public.users u
             JOIN public.team_users m ON m.user_id=u.id WHERE m.team_id=t.id
         ) h ON true WHERE t.id=$1 AND t.deleted_at IS NULL ORDER BY h.id"
    )))
    .bind(team)
    .fetch_all(pool)
    .await?;
    if rows.is_empty() {
        return Ok(None);
    }
    Ok(Some(rows.into_iter().flatten().map(|human| human.0).collect()))
}

pub(super) fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

async fn lock_team_manager(
    db: &mut PgConnection,
    team: i32,
) -> Result<Option<i32>, ApiError> {
    sqlx::query_scalar("SELECT manager_user_id FROM agent_groups WHERE id=$1 AND deleted_at IS NULL FOR UPDATE")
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

/// Caller has applied the actual additions and removals in a single transaction.
pub(crate) async fn audit_agent_memberships(
    db: &mut PgConnection,
    actor: i32,
    agent: i32,
    changes: &[(i32, bool)],
) -> Result<(), sqlx::Error> {
    let rows = changes.iter().map(|&(team, present)| {
        json!({"action":"team.agent","details":{
            "team":team,"agent":agent,"before":!present,"after":present
        }})
    }).collect();
    audit_changes(db, actor, rows).await
}

/// The caller owns the group and has checked the member under the sharing lock.
pub(super) async fn record_membership(
    db: &mut PgConnection,
    actor: i32,
    team: i32,
    user: i32,
    present: bool,
) -> Result<bool, ApiError> {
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
    Ok(changed)
}

/// Initial memberships are always new. Lock and validate all teams before
/// issuing a single membership insert so the durable access projection also
/// runs once for the complete set. Keep one ordered audit per change.
pub(crate) async fn assign_initial_teams(
    db: &mut PgConnection,
    actor: i32,
    account: &Profile,
    teams: &BTreeSet<i32>,
    managed: &BTreeSet<i32>,
    invalidations: &mut Vec<Invalidation>,
) -> Result<(), ApiError> {
    if !managed.is_subset(teams)
        || (!managed.is_empty() && !account.is_active && !account.invitation_pending)
    {
        return Err(invalid("Invalid initial team membership"));
    }
    if teams.is_empty() {
        return Ok(());
    }
    let ids = teams.iter().copied().collect::<Vec<_>>();
    let locked: Vec<(i32, Option<i32>)> = sqlx::query_as(
        "SELECT id,manager_user_id FROM public.agent_groups
         WHERE id=ANY($1) AND deleted_at IS NULL ORDER BY id FOR UPDATE",
    )
    .bind(&ids)
    .fetch_all(&mut *db)
    .await?;
    if locked.len() != ids.len() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "Team not found"));
    }
    sqlx::query(
        "INSERT INTO public.team_users(team_id,user_id)
         SELECT team,$2 FROM unnest($1::integer[]) team ORDER BY team",
    )
    .bind(&ids)
    .bind(account.id)
    .execute(&mut *db)
    .await?;
    if !managed.is_empty() {
        sqlx::query(
            "UPDATE public.agent_groups SET manager_user_id=$2,updated_by=$3,updated_at=now()
             WHERE id=ANY($1)",
        )
        .bind(managed.iter().copied().collect::<Vec<_>>())
        .bind(account.id)
        .bind(actor)
        .execute(&mut *db)
        .await?;
    }
    let mut changes = Vec::with_capacity(teams.len() + managed.len());
    for (team, previous) in locked {
        changes.push(json!({"action":"team.human","details":{
            "team":team,"user":account.id,"before":false,"after":true
        }}));
        invalidations.push(Invalidation::tables(&["agent_teams"]));
        if managed.contains(&team) {
            changes.push(json!({"action":"team.manager","details":{
                "team":team,"before":previous,"after":account.id
            }}));
            invalidations.push(Invalidation::tables(&["agent_groups", "agent_teams"]));
        }
    }
    audit_changes(db, actor, changes).await?;
    Ok(())
}

async fn audit_changes(
    db: &mut PgConnection,
    actor: i32,
    changes: Vec<Value>,
) -> Result<(), sqlx::Error> {
    if changes.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO public.team_audit(action,details,created_by)
         SELECT change->>'action',change->'details',$2
         FROM jsonb_array_elements($1::jsonb) WITH ORDINALITY AS changes(change,position)
         ORDER BY position",
    )
    .bind(SqlJson(changes))
    .bind(actor)
    .execute(db)
    .await?;
    Ok(())
}

async fn assign_manager(
    db: &mut PgConnection,
    actor: i32,
    team: i32,
    user: i32,
) -> Result<bool, ApiError> {
    let previous = lock_team_manager(db, team).await?;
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
    let invalidation = Invalidation::tables(&["agent_teams"]);
    invalidation.commit_if(tx, changed).await?;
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
    Invalidation::tables(&["agent_groups", "agent_teams"]).commit_if(tx, changed).await?;
    Ok(StatusCode::NO_CONTENT)
}
