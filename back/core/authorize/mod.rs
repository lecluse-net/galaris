mod parameters;
#[cfg(test)]
#[path = "tests/session_reads.rs"]
mod session_reads;
mod teams;
pub use teams::routes as team_routes;
mod accounts;
mod directory;
pub use accounts::routes as account_routes;
#[cfg(test)]
pub use accounts::directory_routes;
mod account_assignments;
mod identity;
pub use identity::identity_routes;
mod grants;
pub use grants::ActorGrants;
mod audience;
pub use audience::check_many;
pub mod accessors;
#[cfg(test)]
#[path = "tests/access_observer_tests.rs"]
mod access_observer_tests;
mod catalogue;
mod catalogue_admin;
mod default_lists;
pub mod migration;
pub mod models;
pub mod privileges;

pub use account_assignments::lock_default_role;
pub(crate) use account_assignments::{
    assign_initial_roles, grant_bootstrap_role, lock_role_claim,
    role_claim, roles_for_users,
};

use std::collections::BTreeSet;

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgConnection, PgExecutor, PgPool, Postgres, Transaction};

use self::privileges::*;
use crate::core::{
    dbadmin::DbAdminError,
    http::{ApiError, AppState, localized},
    user::{AccountActor, Actor, LocalizedAccount},
};

pub async fn seed_privileges(
    connection: &mut PgConnection,
    definitions: &BTreeSet<&str>,
) -> Result<(), DbAdminError> {
    let codes = definitions.iter().copied().collect::<Vec<_>>();
    sqlx::query(
        "INSERT INTO public.privileges (code, display_name)
         SELECT expected.code, 'privilege.' || expected.code
         FROM unnest($1::text[]) WITH ORDINALITY AS expected(code,position)
         LEFT JOIN public.privileges p ON p.code=expected.code
         WHERE p.display_name IS DISTINCT FROM ('privilege.' || expected.code)
         ORDER BY expected.position
         ON CONFLICT (code) DO UPDATE SET display_name=EXCLUDED.display_name
         WHERE privileges.display_name IS DISTINCT FROM EXCLUDED.display_name",
    )
    .bind(codes)
    .execute(&mut *connection)
    .await?;
    sqlx::query(
        "INSERT INTO roles(code,display_name,domain_privileges_initialized_at,functional_isolation_initialized_at)
         VALUES('admin','role.admin',now(),now()) ON CONFLICT (code) DO NOTHING",
    )
    .execute(&mut *connection)
    .await?;
    sqlx::query("INSERT INTO role_privileges (role_id, privilege_id) SELECT roles.id, privileges.id FROM roles CROSS JOIN privileges WHERE roles.code = 'admin' ON CONFLICT DO NOTHING")
        .execute(&mut *connection).await?;
    default_lists::initialize(connection).await?;
    Ok(())
}

// Both single and batched checks use the same live assignment predicate.
macro_rules! actor_grants {
    () => {
        concat!(include_str!("grants.sql"),
            " AND a.user_id=$1 AND ($2::integer IS NULL OR a.role_id=$2) AND p.code=ANY($3)")
    };
}

/// The role link is unique for each privilege. Preserve its scan order for
/// the browser, and recheck that the user can still exercise that role.
async fn selected_codes(
    pool: &PgPool,
    user: i32,
    role: i32,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT p.code FROM public.privileges p
         JOIN public.role_privileges rp ON rp.privilege_id=p.id
         WHERE rp.role_id=$1 AND EXISTS (
             SELECT FROM public.assignments a JOIN public.users u ON u.id=a.user_id
             WHERE a.role_id=rp.role_id AND a.user_id=$2 AND a.deleted_at IS NULL AND u.is_active
         )",
    )
    .bind(role)
    .bind(user)
    .fetch_all(pool)
    .await
}

/// Delegated operations consider all active assignments of the principal.
pub async fn all_active_codes_in(
    db: &mut PgConnection,
    user: i32,
) -> Result<BTreeSet<String>, sqlx::Error> {
    let codes: Vec<String> = sqlx::query_scalar(concat!(
        "SELECT DISTINCT p.code ", include_str!("grants.sql"), " AND a.user_id=$1"
    ))
    .bind(user)
    .fetch_all(db)
    .await?;
    Ok(codes.into_iter().collect())
}

/// Keep each granting role separate when a second access check must be
/// satisfied by that same role. Historical admissions prefer the first
/// eligible assignment, so the order must follow assignment IDs.
pub async fn lock_roles_for(
    db: &mut Transaction<'_, Postgres>,
    user: i32,
    code: &str,
) -> Result<Vec<i32>, sqlx::Error> {
    sqlx::query_scalar(concat!(
        "SELECT a.role_id ", include_str!("grants.sql"),
        " AND a.user_id=$1 AND p.code=$2 ORDER BY a.id FOR SHARE OF u,a,rp,p"
    ))
    .bind(user)
    .bind(code)
    .fetch_all(&mut **db)
    .await
}

pub async fn check_any(pool: &PgPool, actor: &Actor, codes: &[&str]) -> Result<bool, sqlx::Error> {
    check_any_in(pool, actor, codes).await
}

/// One statement for all the requested codes. Pass the caller's connection
/// to use the same transaction snapshot as the protected rows.
pub async fn granted_codes_in(
    db: impl PgExecutor<'_>,
    actor: &Actor,
    codes: &[&str],
) -> Result<BTreeSet<String>, sqlx::Error> {
    let rows: Vec<String> = sqlx::query_scalar(concat!(
        "SELECT DISTINCT p.code ", actor_grants!()
    ))
        .bind(actor.user.id)
        .bind(actor.role_id)
        .bind(codes)
        .fetch_all(db)
        .await?;
    Ok(rows.into_iter().collect())
}

pub async fn check_any_in<'e>(
    database: impl PgExecutor<'e>,
    actor: &Actor,
    codes: &[&str],
) -> Result<bool, sqlx::Error> {
    if codes.contains(&"user") {
        return Ok(true);
    }
    sqlx::query_scalar(concat!("SELECT EXISTS (SELECT ", actor_grants!(), ")"))
        .bind(actor.user.id)
        .bind(actor.role_id)
        .bind(codes)
        .fetch_one(database)
        .await
}

pub async fn lock_any(
    transaction: &mut Transaction<'_, Postgres>,
    user_id: i32,
    role_id: Option<i32>,
    codes: &[&str],
) -> Result<bool, sqlx::Error> {
    let grant = sqlx::query_scalar::<_, i32>(concat!(
        "SELECT a.id ", actor_grants!(),
        " ORDER BY a.id, p.id LIMIT 1 FOR SHARE OF a, rp, p, u"
    ))
    .bind(user_id)
    .bind(role_id)
    .bind(codes)
    .fetch_optional(&mut **transaction)
    .await?;
    Ok(grant.is_some())
}

/// Pin all matching grants in a stable order. No result outlives the caller's
/// operation. In particular a subsequent transaction must resolve its own set.
pub async fn lock_granted_codes_in(
    db: &mut Transaction<'_, Postgres>,
    user_id: i32,
    role_id: Option<i32>,
    codes: &[&str],
) -> Result<BTreeSet<String>, sqlx::Error> {
    let rows: Vec<String> = sqlx::query_scalar(concat!(
        "SELECT p.code ", actor_grants!(),
        " ORDER BY a.id, p.id FOR SHARE OF a, rp, p, u"
    ))
    .bind(user_id)
    .bind(role_id)
    .bind(codes)
    .fetch_all(&mut **db)
    .await?;
    Ok(rows.into_iter().collect())
}

/// Pin a grant and return the human's optional language. A missing outer
/// value means denial. An account lock may wait for logout or rotation, so
/// read a browser family's live session in a fresh statement after that lock.
pub async fn lock_grant_language(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    codes: &[&str],
) -> Result<Option<Option<String>>, sqlx::Error> {
    let language = sqlx::query_scalar(concat!(
        "SELECT u.language ", actor_grants!(),
        " AND ($4::integer IS NULL OR u.auth_version=$4)
          ORDER BY a.id, p.id LIMIT 1 FOR SHARE OF u, a, rp, p"
    ))
    .bind(actor.user.id)
    .bind(actor.role_id)
    .bind(codes)
    .bind(actor.web_session.then_some(actor.auth_version))
    .fetch_optional(&mut **db)
    .await?;
    if language.is_some()
        && let Some(family) = &actor.session_family
        && !crate::core::user::lock_session_family(db, actor.user.id, family).await?
    {
        return Ok(None);
    }
    Ok(language)
}

pub fn require_all_codes(
    granted: &BTreeSet<String>,
    headers: &HeaderMap,
    codes: &[&str],
) -> Result<(), ApiError> {
    if let Some(&missing) = codes.iter().find(|&&code| !granted.contains(code)) {
        return Err(missing_privileges(headers, &[missing]));
    }
    Ok(())
}

pub async fn require_all(
    pool: &PgPool,
    actor: &Actor,
    headers: &HeaderMap,
    codes: &[&str],
) -> Result<(), ApiError> {
    let granted = granted_codes_in(pool, actor, codes).await?;
    require_all_codes(&granted, headers, codes)
}

pub async fn lock_all(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
    codes: &[&str],
) -> Result<(), ApiError> {
    let granted = lock_granted_codes_in(db, actor.user.id, actor.role_id, codes).await?;
    require_all_codes(&granted, headers, codes)
}

pub async fn require_any(
    pool: &PgPool,
    actor: &Actor,
    headers: &HeaderMap,
    codes: &[&str],
) -> Result<(), ApiError> {
    if check_any(pool, actor, codes).await? {
        return Ok(());
    }
    Err(missing_privileges(headers, codes))
}

pub fn missing_privileges(headers: &HeaderMap, codes: &[&str]) -> ApiError {
    let prefix = localized(
        headers,
        ["Missing privilege: ", "Privilège manquant : ", "缺少权限："],
    );
    let required = codes
        .iter()
        .map(|code| format!("'{code}'"))
        .collect::<Vec<_>>()
        .join(", ");
    ApiError::new(StatusCode::FORBIDDEN, format!("{prefix}[{required}]"))
}

pub async fn lock_administration(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    // Same lock as Python's account and assignment administrator guard.
    sqlx::query("SELECT pg_advisory_xact_lock(20042655670612::bigint)")
        .execute(db)
        .await?;
    Ok(())
}

pub async fn preserve_administrator(
    db: &mut PgConnection,
    user: Option<i32>,
    assignment: Option<i32>,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    lock_administration(db).await?;
    preserve_locked_administrator(db, user, assignment, headers).await
}

// admin_write already holds this lock when an assignment is removed.
async fn preserve_locked_administrator(
    db: &mut PgConnection,
    user: Option<i32>,
    assignment: Option<i32>,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    let would_remove_last: bool = sqlx::query_scalar("WITH admins AS (
        SELECT (a.user_id IS NOT DISTINCT FROM $1::integer OR a.id IS NOT DISTINCT FROM $2::integer) AS affected
        FROM assignments a JOIN roles r ON r.id=a.role_id JOIN users u ON u.id=a.user_id
        WHERE r.code='admin' AND u.is_active AND a.deleted_at IS NULL
    ) SELECT EXISTS (SELECT FROM admins WHERE affected) AND NOT EXISTS (SELECT FROM admins WHERE NOT affected)")
        .bind(user).bind(assignment).fetch_one(db).await?;
    if would_remove_last {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            localized(
                headers,
                [
                    "Keep at least one active administrator before removing this access",
                    "Conservez au moins un administrateur actif avant de retirer cet accès",
                    "移除此访问权限前，请保留至少一位处于启用状态的管理员",
                ],
            ),
        ));
    }
    Ok(())
}

async fn admin_write<'a>(
    pool: &'a PgPool,
    actor: &Actor,
    headers: &HeaderMap,
    privilege: &'static str,
) -> Result<Transaction<'a, Postgres>, ApiError> {
    require_any(pool, actor, headers, &[privilege]).await?;
    let mut tx = pool.begin().await?;
    lock_administration(&mut tx).await?;
    crate::core::user::lock_account_sharing(&mut tx).await?;
    actor.lock_identity(&mut tx, headers).await?;
    if !lock_any(&mut tx, actor.user.id, actor.role_id, &[privilege]).await? {
        return Err(missing_privileges(headers, &[privilege]));
    }
    Ok(tx)
}

#[derive(FromRow, Deserialize, Serialize)]
struct Privilege {
    id: i32,
    code: String,
    display_name: Option<String>,
    privilege_list_id: Option<i32>,
}

#[derive(FromRow, Serialize)]
pub struct Role {
    id: i32,
    code: String,
    display_name: Option<String>,
}

#[derive(FromRow, Serialize)]
struct RoleWithPrivileges {
    #[serde(flatten)]
    #[sqlx(flatten)]
    role: Role,
    #[sqlx(json)]
    privileges: Vec<Privilege>,
}

pub fn session_routes() -> Router<AppState> {
    Router::new().route("/api/authorize/my-privileges", get(my_privileges))
}

pub fn read_routes() -> Router<AppState> {
    session_routes()
        .route("/api/authorize/privileges", get(list_privileges))
        .route("/api/authorize/role-options", get(role_options))
        .route("/api/authorize/roles", get(list_roles))
        .route("/api/authorize/roles/{id}", get(get_role))
        .merge(account_assignments::read_routes())
        .merge(catalogue_admin::read_routes())
}

pub fn routes() -> Router<AppState> {
    read_routes()
        .merge(identity::role_routes())
        .merge(parameters::routes())
        .merge(account_assignments::routes())
        .merge(catalogue_admin::routes())
}

async fn my_privileges(
    State(state): State<AppState>,
    AccountActor(actor): AccountActor,
) -> Result<Json<Vec<String>>, ApiError> {
    let Some(role) = actor.role_id else {
        return Ok(Json(Vec::new()));
    };
    let codes = selected_codes(&state.pool, actor.user.id, role).await?;
    Ok(Json(codes))
}

async fn list_privileges(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
) -> Result<Response, ApiError> {
    require_any(
        &state.pool,
        &actor,
        &headers,
        &[READ_PRIVILEGE, MANAGE_PRIVILEGE, READ_ROLE, MANAGE_ROLE],
    )
    .await?;
    let rows = catalogue::privileges(&state.pool).await?;
    Ok(Json(rows.as_ref()).into_response())
}

async fn role_options(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
) -> Result<Response, ApiError> {
    require_any(
        &state.pool,
        &actor,
        &headers,
        &[READ_ASSIGNMENT, MANAGE_ASSIGNMENT],
    )
    .await?;
    let roles = catalogue::roles(&state.pool).await?;
    Ok(Json(roles.as_ref()).into_response())
}

async fn list_roles(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
) -> Result<Json<Vec<RoleWithPrivileges>>, ApiError> {
    require_any(&state.pool, &actor, &headers, &[READ_ROLE, MANAGE_ROLE]).await?;
    Ok(Json(catalogue::roles_with_privileges(&state.pool).await?))
}

async fn get_role(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(id): Path<i32>,
) -> Result<Json<RoleWithPrivileges>, ApiError> {
    require_any(&state.pool, &actor, &headers, &[READ_ROLE, MANAGE_ROLE]).await?;
    Ok(Json(role_with_privileges(&state.pool, id, &headers).await?))
}

async fn role_with_privileges(
    db: impl PgExecutor<'_>,
    id: i32,
    headers: &HeaderMap,
) -> Result<RoleWithPrivileges, ApiError> {
    catalogue::role_with_privileges(db, id)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                localized(
                    headers,
                    ["Role not found", "Rôle introuvable", "未找到角色"],
                ),
            )
        })
}
