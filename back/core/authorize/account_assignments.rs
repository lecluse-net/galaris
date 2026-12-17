use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State, rejection::{JsonRejection, QueryRejection}},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgConnection, types::Json as SqlJson};

use super::{
    MANAGE_ASSIGNMENT, READ_ASSIGNMENT, admin_write,
    catalogue_admin::{input, write_error},
    lock_any, preserve_administrator, require_any,
};
use crate::core::{
    events::{self, Fact},
    http::{ApiError, AppState, localized},
    user::{
        LocalizedAccount, PROFILE_COLUMNS, Profile, UserAccessObserver, lock_account_sharing,
        notify_access_changed, profile,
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

#[derive(Serialize, FromRow)]
struct UserOption {
    id: i32,
    email: String,
    display_name: Option<String>,
}

async fn user_options(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    query: Result<Query<Search>, QueryRejection>,
) -> Result<Json<Vec<UserOption>>, ApiError> {
    require_any(&state.pool, &actor, &headers, &[MANAGE_ASSIGNMENT]).await?;
    let Query(search) = query.map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid user search"))?;
    if !(1..=200).contains(&search.q.chars().count()) || search.q.contains('\0') {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid user search",
        ));
    }
    let rows = sqlx::query_as(
        "SELECT id,email,display_name FROM users WHERE strpos(lower(email),lower($1))>0
        OR strpos(lower(display_name),lower($1))>0 ORDER BY email,id LIMIT 50",
    )
    .bind(search.q)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(rows))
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
    if page.skip < 0 || !(1..=500).contains(&page.limit) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid assignments page",
        ));
    }
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let total = sqlx::query_scalar("SELECT count(*) FROM assignments WHERE deleted_at IS NULL")
        .fetch_one(&mut *tx)
        .await?;
    let sql=format!("SELECT a.id,a.user_id,a.role_id,a.is_default,r.code,r.display_name, row_to_json(profile) AS \"user\"
        FROM assignments a JOIN roles r ON r.id=a.role_id JOIN users ON users.id=a.user_id
        CROSS JOIN LATERAL (SELECT {PROFILE_COLUMNS}) profile
        WHERE a.deleted_at IS NULL ORDER BY a.id LIMIT $1 OFFSET $2");
    let items = sqlx::query_as(&sql)
        .bind(page.limit)
        .bind(page.skip)
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(Assignments { total, items }))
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
    sqlx::query_scalar::<_, i32>("SELECT id FROM users WHERE id=$1 FOR UPDATE")
        .bind(body.user_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "User not found"))?;
    if body.is_default {
        clear_default(&mut tx, body.user_id, None, actor.user.id).await?;
    }
    let result: Assignment=sqlx::query_as("INSERT INTO assignments(user_id,role_id,is_default,created_by) VALUES($1,$2,$3,$4) RETURNING id,user_id,role_id,is_default")
        .bind(body.user_id).bind(body.role_id).bind(body.is_default).bind(actor.user.id)
        .fetch_one(&mut *tx).await.map_err(|error|write_error(error,"Assignment already exists"))?;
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
    preserve_administrator(&mut tx, None, Some(id), &headers).await?;
    let (user_id, was_default): (i32, bool) = sqlx::query_as(
        "DELETE FROM assignments WHERE id=$1 AND deleted_at IS NULL RETURNING user_id,is_default",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Assignment not found"))?;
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

async fn clear_default(
    db: &mut PgConnection,
    user: i32,
    except: Option<i32>,
    actor: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE assignments SET is_default=false,updated_by=$3,updated_at=now()
        WHERE user_id=$1 AND id IS DISTINCT FROM $2 AND deleted_at IS NULL AND is_default",
    )
    .bind(user)
    .bind(except)
    .bind(actor)
    .execute(db)
    .await?;
    Ok(())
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
    let rows: Vec<WithRole> = sqlx::query_as("SELECT a.id,a.user_id,a.role_id,a.is_default,r.code,r.display_name FROM assignments a JOIN roles r ON r.id=a.role_id WHERE a.user_id=$1 AND a.deleted_at IS NULL ORDER BY a.id")
        .bind(user_id).fetch_all(&state.pool).await?;
    if rows.is_empty() {
        return Ok(Json(Vec::<WithUser<'_>>::new()).into_response());
    }
    let user = if user_id == actor.user.id {
        actor.user
    } else {
        profile(&state.pool, user_id).await?
    };
    let result: Vec<_> = rows
        .into_iter()
        .map(|data| WithUser { data, user: &user })
        .collect();
    Ok(Json(result).into_response())
}

async fn set_default(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(id): Path<i32>,
) -> Result<Json<Assignment>, ApiError> {
    actor.require_web_session(&headers)?;
    let not_found = || {
        ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                &headers,
                [
                    "Assignment not found",
                    "Affectation introuvable",
                    "未找到角色分配",
                ],
            ),
        )
    };
    let mut tx = state.pool.begin().await?;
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
    actor.lock_web_session(&mut tx, &headers).await?;
    if owner != actor.user.id {
        if !lock_any(&mut tx, actor.user.id, actor.role_id, &[MANAGE_ASSIGNMENT]).await? {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                localized(
                    &headers,
                    [
                        "You can only change your own assignments",
                        "Vous ne pouvez modifier que vos affectations",
                        "只能修改自己的角色分配",
                    ],
                ),
            ));
        }
        sqlx::query("SELECT id FROM users WHERE id=$1 FOR UPDATE")
            .bind(owner)
            .execute(&mut *tx)
            .await?;
    }
    clear_default(&mut tx, owner, Some(id), actor.user.id).await?;
    let (role_id, was_default): (i32, bool) = sqlx::query_as(
        "WITH previous AS (
            SELECT id,is_default FROM assignments WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL FOR UPDATE
        )
        UPDATE assignments a SET is_default=true,
        updated_by=CASE WHEN previous.is_default THEN a.updated_by ELSE $3 END,
        updated_at=CASE WHEN previous.is_default THEN a.updated_at ELSE now() END
        FROM previous WHERE a.id=previous.id RETURNING a.role_id,previous.is_default",
    )
    .bind(id)
    .bind(owner)
    .bind(actor.user.id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    Fact::RoleDefaultChanged.commit_if(tx, !was_default).await?;
    Ok(Json(Assignment { id, user_id: owner, role_id, is_default: true }))
}
