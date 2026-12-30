use std::collections::{BTreeMap, BTreeSet};

use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State, rejection::{JsonRejection, QueryRejection}},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgConnection, PgExecutor, PgPool, types::Json as SqlJson};

use super::{
    MANAGE_ASSIGNMENT, READ_ASSIGNMENT, Role, admin_write,
    catalogue_admin::{input, write_error},
    lock_any, preserve_locked_administrator, require_any,
};
use crate::core::{
    events::{self, Fact},
    http::{ApiError, AppState, localized},
    user::{
        Actor, LocalizedAccount, PROFILE_COLUMNS, Profile, UserAccessObserver, UserOption,
        assignment_options, lock_account_sharing, lock_for_update, notify_access_changed,
    },
};

#[derive(FromRow, Serialize)]
struct Assignment {
    id: i32,
    user_id: i32,
    role_id: i32,
    is_default: bool,
}

#[derive(FromRow, Serialize)]
pub(crate) struct RoleClaim {
    role_id: i32,
    role_code: String,
    role_name: Option<String>,
    assignment_id: i32,
}

const CLAIM_SQL: &str =
    "SELECT r.id AS role_id,r.code AS role_code,r.display_name AS role_name,a.id AS assignment_id
     FROM public.assignments a JOIN public.roles r ON r.id=a.role_id
     WHERE a.user_id=$1 AND a.deleted_at IS NULL";

/// Refresh preserves the selected role. Only login or a historical ticket
/// without a role can fall back to the default active assignment.
pub(crate) async fn role_claim(
    db: impl PgExecutor<'_>,
    user: i32,
    role: Option<i32>,
) -> Result<Option<RoleClaim>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{CLAIM_SQL} AND ($2::integer IS NULL OR a.role_id=$2) ORDER BY a.is_default DESC,a.id LIMIT 1"
    )))
    .bind(user)
    .bind(role)
    .fetch_optional(db)
    .await
}

pub(crate) async fn lock_role_claim(
    db: &mut PgConnection,
    user: i32,
    role: i32,
) -> Result<Option<RoleClaim>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("{CLAIM_SQL} AND a.role_id=$2 FOR SHARE OF a")))
        .bind(user)
        .bind(role)
        .fetch_optional(db)
        .await
}

pub(crate) async fn lock_default_role(
    db: &mut PgConnection,
    user: i32,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT role_id FROM public.assignments WHERE user_id=$1 AND deleted_at IS NULL
         ORDER BY is_default DESC,id LIMIT 1 FOR SHARE",
    )
    .bind(user)
    .fetch_optional(db)
    .await
}

/// Read the entire visible page in the account directory's transaction.
pub(crate) async fn roles_for_users(
    db: &mut PgConnection,
    users: &[i32],
) -> Result<BTreeMap<i32, Vec<Role>>, sqlx::Error> {
    #[derive(FromRow)]
    struct Membership {
        user_id: i32,
        #[sqlx(flatten)]
        role: Role,
    }

    let rows = sqlx::query_as::<_, Membership>(
        "SELECT a.user_id,r.id,r.code,r.display_name
         FROM public.assignments a JOIN public.roles r ON r.id=a.role_id
         WHERE a.user_id=ANY($1) AND a.deleted_at IS NULL ORDER BY r.code,r.id",
    )
    .bind(users)
    .fetch_all(db)
    .await?;
    let mut roles = BTreeMap::<i32, Vec<Role>>::new();
    for row in rows {
        roles.entry(row.user_id).or_default().push(row.role);
    }
    Ok(roles)
}

/// Only used for the first account, under the caller's bootstrap and sharing
/// locks. Missing seed data must abort creation of the account itself.
pub(crate) async fn grant_bootstrap_role(
    db: &mut PgConnection,
    user: i32,
) -> Result<(), ApiError> {
    let result = sqlx::query(
        "INSERT INTO public.assignments (user_id,role_id,is_default)
         SELECT $1,id,true FROM public.roles WHERE code='admin' FOR KEY SHARE",
    )
    .bind(user)
    .execute(db)
    .await?;
    if result.rows_affected() != 1 {
        return Err(ApiError::internal());
    }
    Ok(())
}

/// Insert all roles for a newly created account, or none when any role was
/// removed. The caller publishes facts only after the account commits.
pub(crate) async fn assign_initial_roles(
    db: &mut PgConnection,
    user: i32,
    actor: i32,
    roles: &BTreeSet<i32>,
    default: Option<i32>,
    facts: &mut Vec<Fact>,
) -> Result<(), ApiError> {
    if roles.is_empty() {
        return Ok(());
    }
    let ids = roles.iter().copied().collect::<Vec<_>>();
    let inserted = sqlx::query(
        "WITH selected AS MATERIALIZED (
             SELECT id FROM public.roles WHERE id=ANY($1) ORDER BY id FOR KEY SHARE
         )
         INSERT INTO public.assignments(user_id,role_id,is_default,created_by)
         SELECT $2,id,id IS NOT DISTINCT FROM $3::integer,$4 FROM selected
         WHERE (SELECT count(*) FROM selected)=cardinality($1) ORDER BY id",
    )
    .bind(&ids)
    .bind(user)
    .bind(default)
    .bind(actor)
    .execute(db)
    .await?;
    if inserted.rows_affected() != ids.len() as u64 {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "Role not found"));
    }
    for role in ids {
        facts.push(Fact::RoleAssigned);
        if Some(role) == default {
            facts.push(Fact::RoleDefaultChanged);
        }
    }
    Ok(())
}

#[derive(FromRow, Serialize)]
struct WithRole {
    #[sqlx(flatten)]
    #[serde(flatten)]
    assignment: Assignment,
    #[sqlx(flatten)]
    role: AssignedRole,
}

#[derive(FromRow, Serialize)]
struct AssignedRole {
    #[sqlx(rename = "role_id")]
    id: i32,
    code: String,
    display_name: Option<String>,
}

#[derive(Serialize)]
struct WithUser<'a> {
    #[serde(flatten)]
    data: WithRole,
    user: &'a Profile,
}

pub(super) fn read_routes() -> Router<AppState> {
    Router::new()
        .route("/api/authorize/users/{user_id}/assignments", get(list))
        .route("/api/authorize/assignment-user-options", get(user_options))
        .route("/api/authorize/assignments", get(list_all))
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/authorize/assignments/{id}/default", put(set_default))
        .route("/api/authorize/assignments", post(create))
        .route("/api/authorize/assignments/{id}", delete(remove))
}

#[derive(Deserialize)]
struct Search {
    q: String,
}

async fn user_options(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    query: Result<Query<Search>, QueryRejection>,
) -> Result<Json<Vec<UserOption>>, ApiError> {
    require_any(&state.pool, &actor, &headers, &[MANAGE_ASSIGNMENT]).await?;
    let Query(search) = query.map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid user search"))?;
    if search.q.is_empty() || search.q.contains('\0') {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid user search",
        ));
    }
    Ok(Json(assignment_options(&state.pool, &search.q).await?))
}

#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    skip: i64,
    #[serde(default = "page_size")]
    limit: i64,
}

fn page_size() -> i64 {
    50
}

#[derive(Serialize, FromRow)]
struct Row {
    #[serde(flatten)]
    #[sqlx(flatten)]
    data: WithRole,
    user: SqlJson<Profile>,
}

#[derive(Serialize)]
struct Assignments {
    total: i64,
    items: Vec<Row>,
}

async fn list_all(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    query: Result<Query<Page>, QueryRejection>,
) -> Result<Json<Assignments>, ApiError> {
    require_any(
        &state.pool,
        &actor,
        &headers,
        &[READ_ASSIGNMENT, MANAGE_ASSIGNMENT],
    )
    .await?;
    let Query(page) = query.map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid assignments page"))?;
    if page.skip < 0 || page.limit < 1 {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid assignments page",
        ));
    }
    Ok(Json(Assignments::page(&state.pool, page).await?))
}

#[derive(Deserialize)]
struct NewAssignment {
    user_id: i32,
    role_id: i32,
    #[serde(default)]
    is_default: bool,
}

async fn create(
    State(state): State<AppState>,
    observer: Option<Extension<UserAccessObserver>>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    body: Result<Json<NewAssignment>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let mut tx = admin_write(&state.pool, &actor, &headers, MANAGE_ASSIGNMENT).await?;
    let body = input(body)?;
    let result = Assignment::grant(&mut tx, actor.user.id, body).await?;
    let mut facts = vec![Fact::RoleAssigned];
    if result.is_default {
        facts.push(Fact::RoleDefaultChanged);
    }
    events::commit(tx, facts).await?;
    notify_access_changed(
        observer.map(|Extension(observer)| observer),
        &state.pool,
        Some(result.user_id),
    )
    .await;
    Ok((StatusCode::CREATED, Json(result)))
}

async fn remove(
    State(state): State<AppState>,
    observer: Option<Extension<UserAccessObserver>>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    let mut tx = admin_write(&state.pool, &actor, &headers, MANAGE_ASSIGNMENT).await?;
    let (user_id, was_default) = Assignment::revoke(&mut tx, id, &headers).await?;
    let mut facts = vec![Fact::RoleUnassigned];
    if was_default {
        facts.push(Fact::RoleDefaultChanged);
    }
    events::commit(tx, facts).await?;
    notify_access_changed(
        observer.map(|Extension(observer)| observer),
        &state.pool,
        Some(user_id),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn list(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(user_id): Path<i32>,
) -> Result<Response, ApiError> {
    if user_id != actor.user.id && !super::check_any(&state.pool, &actor, &[MANAGE_ASSIGNMENT]).await? {
        return Err(ApiError::new(StatusCode::FORBIDDEN, localized(&headers, [
            "Access denied by assertion rule",
            "Accès refusé par la règle d’autorisation",
            "断言规则拒绝访问",
        ])));
    }
    if user_id != actor.user.id {
        return Ok(Json(Assignments::for_user(&state.pool, user_id).await?).into_response());
    }
    let own = WithRole::for_actor(&state.pool, &actor.user).await?;
    Ok(Json(own).into_response())
}

async fn set_default(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(id): Path<i32>,
) -> Result<Json<Assignment>, ApiError> {
    actor.require_web_session(&headers)?;
    Ok(Json(Assignment::select_default(&state.pool, &actor, &headers, id).await?))
}

impl Assignments {
    fn joined_sql() -> String {
        format!(
            "SELECT a.id,a.user_id,a.role_id,a.is_default,r.code,r.display_name,row_to_json(profile) AS \"user\"
             FROM public.assignments a JOIN public.roles r ON r.id=a.role_id JOIN public.users ON users.id=a.user_id
             CROSS JOIN LATERAL (SELECT {PROFILE_COLUMNS}) profile WHERE a.deleted_at IS NULL"
        )
    }

    async fn page(pool: &PgPool, page: Page) -> Result<Self, sqlx::Error> {
        let mut tx = pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY").await?;
        let total: i64 = sqlx::query_scalar("SELECT count(*) FROM public.assignments WHERE deleted_at IS NULL")
            .fetch_one(&mut *tx)
            .await?;
        let items = if total > page.skip {
            sqlx::query_as(sqlx::AssertSqlSafe(format!("{} ORDER BY a.id LIMIT $1 OFFSET $2", Self::joined_sql())))
                .bind(page.limit)
                .bind(page.skip)
                .fetch_all(&mut *tx)
                .await?
        } else {
            Vec::new()
        };
        tx.commit().await?;
        Ok(Self { total, items })
    }

    async fn for_user(pool: &PgPool, id: i32) -> Result<Vec<Row>, sqlx::Error> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!("{} AND a.user_id=$1 ORDER BY a.id", Self::joined_sql())))
            .bind(id)
            .fetch_all(pool)
            .await
    }
}

impl WithRole {
    /// The caller's own profile was just authenticated. Do not fetch it
    /// again for every assignment in the role switcher.
    async fn for_actor<'a>(pool: &PgPool, user: &'a Profile) -> Result<Vec<WithUser<'a>>, sqlx::Error> {
        let roles = sqlx::query_as::<_, Self>(
            "SELECT a.id,a.user_id,a.role_id,a.is_default,r.code,r.display_name
             FROM public.assignments a JOIN public.roles r ON r.id=a.role_id
             WHERE a.user_id=$1 AND a.deleted_at IS NULL ORDER BY a.id",
        )
        .bind(user.id)
        .fetch_all(pool)
        .await?;
        Ok(roles.into_iter().map(|data| WithUser { data, user }).collect())
    }
}

impl Assignment {
    async fn grant(db: &mut PgConnection, actor: i32, body: NewAssignment) -> Result<Self, ApiError> {
        if lock_for_update(db, &[body.user_id]).await?.is_empty() {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "User not found"));
        }
        if body.is_default {
            sqlx::query(
                "UPDATE public.assignments SET is_default=false,updated_by=$2,updated_at=now()
                 WHERE user_id=$1 AND deleted_at IS NULL AND is_default",
            )
            .bind(body.user_id)
            .bind(actor)
            .execute(&mut *db)
            .await?;
        }
        sqlx::query_as(
            "INSERT INTO public.assignments(user_id,role_id,is_default,created_by)
             VALUES($1,$2,$3,$4) RETURNING id,user_id,role_id,is_default",
        )
        .bind(body.user_id)
        .bind(body.role_id)
        .bind(body.is_default)
        .bind(actor)
        .fetch_one(db)
        .await
        .map_err(|error| write_error(error, "Assignment already exists"))
    }

    async fn revoke(db: &mut PgConnection, id: i32, headers: &HeaderMap) -> Result<(i32, bool), ApiError> {
        preserve_locked_administrator(db, None, Some(id), headers).await?;
        let (user_id, was_default): (i32, bool) = sqlx::query_as(
            "DELETE FROM assignments WHERE id=$1 AND deleted_at IS NULL RETURNING user_id,is_default",
        )
        .bind(id)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Assignment not found"))?;
        Ok((user_id, was_default))
    }

    async fn select_default(pool: &PgPool, actor: &Actor, headers: &HeaderMap, id: i32) -> Result<Self, ApiError> {
        let not_found = || {
            ApiError::new(
                StatusCode::NOT_FOUND,
                localized(
                    headers,
                    [
                        "Assignment not found",
                        "Affectation introuvable",
                        "未找到角色分配",
                    ],
                ),
            )
        };
        let mut tx = pool.begin().await?;
        let owner: i32 =
            sqlx::query_scalar("SELECT user_id FROM assignments WHERE id=$1 AND deleted_at IS NULL")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(not_found)?;
        if owner != actor.user.id {
            // Cross-account operations use a shared write order with the Users API.
            lock_account_sharing(&mut tx).await?;
        }
        actor.lock_web_session(&mut tx, headers).await?;
        if owner != actor.user.id {
            if !lock_any(&mut tx, actor.user.id, actor.role_id, &[MANAGE_ASSIGNMENT]).await? {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    localized(
                        headers,
                        [
                            "You can only change your own assignments",
                            "Vous ne pouvez modifier que vos affectations",
                            "只能修改自己的角色分配",
                        ],
                    ),
                ));
            }
            if lock_for_update(&mut tx, &[owner]).await?.is_empty() {
                return Err(not_found());
            }
        }
        let (role_id, was_default): (i32, bool) = sqlx::query_as(
            "WITH previous AS MATERIALIZED (
                SELECT id,role_id,is_default FROM assignments
                WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL FOR UPDATE
            ), changed AS (
                UPDATE public.assignments a
                SET is_default=(a.id=previous.id),updated_by=$3,updated_at=now()
                FROM previous WHERE a.user_id=$2 AND a.deleted_at IS NULL
                  AND a.is_default IS DISTINCT FROM (a.id=previous.id)
            )
            SELECT role_id,is_default FROM previous",
        )
        .bind(id)
        .bind(owner)
        .bind(actor.user.id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(not_found)?;
        Fact::RoleDefaultChanged.commit_if(tx, !was_default).await?;
        Ok(Self { id, user_id: owner, role_id, is_default: true })
    }
}
