mod account_assignments;
pub(crate) mod accessors;
#[cfg(test)]
mod access_observer_tests;
mod catalogue_admin;
mod default_lists;
pub(crate) mod migration;
pub mod models;
pub mod privileges;

use std::collections::{BTreeMap, BTreeSet};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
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
    for code in definitions {
        sqlx::query("INSERT INTO privileges (code, display_name) VALUES ($1, $2) ON CONFLICT (code) DO UPDATE SET display_name = EXCLUDED.display_name WHERE privileges.display_name IS DISTINCT FROM EXCLUDED.display_name")
            .bind(code).bind(format!("privilege.{code}")).execute(&mut *connection).await?;
    }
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

pub async fn check_any(pool: &PgPool, actor: &Actor, codes: &[&str]) -> Result<bool, sqlx::Error> {
    check_any_in(pool, actor, codes).await
}

pub(crate) async fn check_any_in<'e>(
    database: impl PgExecutor<'e>,
    actor: &Actor,
    codes: &[&str],
) -> Result<bool, sqlx::Error> {
    if codes.contains(&"user") {
        return Ok(true);
    }
    sqlx::query_scalar("SELECT EXISTS (SELECT FROM assignments AS a JOIN role_privileges AS rp ON rp.role_id = a.role_id JOIN privileges AS p ON p.id = rp.privilege_id JOIN users AS u ON u.id = a.user_id WHERE a.user_id = $1 AND ($2::integer IS NULL OR a.role_id = $2) AND a.deleted_at IS NULL AND u.is_active AND p.code = ANY($3))")
        .bind(actor.user.id).bind(actor.role_id).bind(codes).fetch_one(database).await
}

pub(crate) async fn lock_any(
    transaction: &mut Transaction<'_, Postgres>,
    user_id: i32,
    role_id: Option<i32>,
    codes: &[&str],
) -> Result<bool, sqlx::Error> {
    let grant = sqlx::query_scalar::<_, i32>(
        "SELECT a.id FROM public.assignments a
         JOIN public.role_privileges rp ON rp.role_id = a.role_id
         JOIN public.privileges p ON p.id = rp.privilege_id
         JOIN public.users u ON u.id = a.user_id
         WHERE a.user_id = $1 AND ($2::integer IS NULL OR a.role_id = $2)
           AND a.deleted_at IS NULL AND u.is_active AND p.code = ANY($3)
         ORDER BY a.id, p.id LIMIT 1 FOR SHARE OF a, rp, p, u",
    )
    .bind(user_id)
    .bind(role_id)
    .bind(codes)
    .fetch_optional(&mut **transaction)
    .await?;
    Ok(grant.is_some())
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

pub(crate) fn missing_privileges(headers: &HeaderMap, codes: &[&str]) -> ApiError {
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

pub(crate) async fn lock_administration(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    // Same lock as Python's account and assignment administrator guard.
    sqlx::query("SELECT pg_advisory_xact_lock(20042655670612::bigint)")
        .execute(db)
        .await?;
    Ok(())
}

pub(crate) async fn preserve_administrator(
    db: &mut PgConnection,
    user: Option<i32>,
    assignment: Option<i32>,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    lock_administration(db).await?;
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
    if actor.web_session {
        actor.lock_web_session(&mut tx, headers).await?;
    }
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
struct Role {
    id: i32,
    code: String,
    display_name: Option<String>,
}

#[derive(Serialize)]
struct RoleWithPrivileges {
    #[serde(flatten)]
    role: Role,
    privileges: Vec<Privilege>,
}

pub(crate) fn session_routes() -> Router<AppState> {
    Router::new().route("/api/authorize/my-privileges", get(my_privileges))
}

pub(crate) fn read_routes() -> Router<AppState> {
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
    let codes = sqlx::query_scalar("SELECT p.code FROM privileges AS p JOIN role_privileges AS rp ON rp.privilege_id = p.id WHERE rp.role_id = $1 AND EXISTS (SELECT FROM assignments AS a WHERE a.role_id = rp.role_id AND a.user_id = $2 AND a.deleted_at IS NULL)")
        .bind(role).bind(actor.user.id).fetch_all(&state.pool).await?;
    Ok(Json(codes))
}

async fn list_privileges(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
) -> Result<Json<Vec<Privilege>>, ApiError> {
    require_any(
        &state.pool,
        &actor,
        &headers,
        &[READ_PRIVILEGE, MANAGE_PRIVILEGE, READ_ROLE, MANAGE_ROLE],
    )
    .await?;
    Ok(Json(
        sqlx::query_as("SELECT id, code, display_name, privilege_list_id FROM privileges")
            .fetch_all(&state.pool)
            .await?,
    ))
}

async fn role_options(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
) -> Result<Json<Vec<Role>>, ApiError> {
    require_any(
        &state.pool,
        &actor,
        &headers,
        &[READ_ASSIGNMENT, MANAGE_ASSIGNMENT],
    )
    .await?;
    Ok(Json(
        sqlx::query_as("SELECT id, code, display_name FROM roles ORDER BY code")
            .fetch_all(&state.pool)
            .await?,
    ))
}

async fn list_roles(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
) -> Result<Json<Vec<RoleWithPrivileges>>, ApiError> {
    require_any(&state.pool, &actor, &headers, &[READ_ROLE, MANAGE_ROLE]).await?;
    let roles: Vec<Role> = sqlx::query_as("SELECT id, code, display_name FROM roles")
        .fetch_all(&state.pool)
        .await?;
    let links: Vec<(i32, i32, String, Option<String>, Option<i32>)> = sqlx::query_as("SELECT rp.role_id, p.id, p.code, p.display_name, p.privilege_list_id FROM role_privileges rp JOIN privileges p ON p.id = rp.privilege_id").fetch_all(&state.pool).await?;
    let mut by_role = BTreeMap::<i32, Vec<Privilege>>::new();
    for (role_id, id, code, display_name, privilege_list_id) in links {
        by_role.entry(role_id).or_default().push(Privilege {
            id,
            code,
            display_name,
            privilege_list_id,
        });
    }
    Ok(Json(
        roles
            .into_iter()
            .map(|role| RoleWithPrivileges {
                privileges: by_role.remove(&role.id).unwrap_or_default(),
                role,
            })
            .collect(),
    ))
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
    let (id, code, display_name, privileges): (i32, String, Option<String>, sqlx::types::Json<Vec<Privilege>>) = sqlx::query_as(
        "SELECT r.id, r.code, r.display_name, coalesce((SELECT json_agg(p ORDER BY p.id)
            FROM role_privileges rp JOIN privileges p ON p.id=rp.privilege_id WHERE rp.role_id=r.id), '[]'::json)
         FROM roles r WHERE r.id=$1")
        .bind(id)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                localized(
                    headers,
                    ["Role not found", "Rôle introuvable", "未找到角色"],
                ),
            )
        })?;
    Ok(RoleWithPrivileges {
        role: Role {
            id,
            code,
            display_name,
        },
        privileges: privileges.0,
    })
}
