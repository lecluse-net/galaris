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
use serde::Serialize;
use sqlx::{FromRow, PgConnection, PgExecutor, PgPool, Postgres, Transaction};

use self::privileges::*;
use crate::core::{
    dbadmin::DbAdminError,
    http::{ApiError, AppState, localized},
    user::Actor,
};

pub async fn seed_privileges(
    connection: &mut PgConnection,
    definitions: &BTreeSet<&str>,
) -> Result<(), DbAdminError> {
    for code in definitions {
        sqlx::query("INSERT INTO privileges (code, display_name) VALUES ($1, $2) ON CONFLICT (code) DO UPDATE SET display_name = EXCLUDED.display_name WHERE privileges.display_name IS DISTINCT FROM EXCLUDED.display_name")
            .bind(code).bind(format!("privilege.{code}")).execute(&mut *connection).await?;
    }
    sqlx::query("INSERT INTO roles(code, display_name) VALUES ('admin', 'role.admin') ON CONFLICT (code) DO NOTHING").execute(&mut *connection).await?;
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
    let prefix = localized(
        headers,
        ["Missing privilege: ", "Privilège manquant : ", "缺少权限："],
    );
    let required = codes
        .iter()
        .map(|code| format!("'{code}'"))
        .collect::<Vec<_>>()
        .join(", ");
    Err(ApiError::new(
        StatusCode::FORBIDDEN,
        format!("{prefix}[{required}]"),
    ))
}

#[derive(FromRow, Serialize)]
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

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/authorize/my-privileges", get(my_privileges))
        .route("/api/authorize/privileges", get(list_privileges))
        .route("/api/authorize/role-options", get(role_options))
        .route("/api/authorize/roles", get(list_roles))
        .route("/api/authorize/roles/{id}", get(get_role))
}

async fn my_privileges(
    State(state): State<AppState>,
    actor: Actor,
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
    actor: Actor,
    headers: HeaderMap,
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
    actor: Actor,
    headers: HeaderMap,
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
    actor: Actor,
    headers: HeaderMap,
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
    actor: Actor,
    Path(id): Path<i32>,
    headers: HeaderMap,
) -> Result<Json<RoleWithPrivileges>, ApiError> {
    require_any(&state.pool, &actor, &headers, &[READ_ROLE, MANAGE_ROLE]).await?;
    let role = sqlx::query_as("SELECT id, code, display_name FROM roles WHERE id = $1")
        .bind(id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                localized(
                    &headers,
                    ["Role not found", "Rôle introuvable", "未找到角色"],
                ),
            )
        })?;
    let privileges = sqlx::query_as("SELECT p.id, p.code, p.display_name, p.privilege_list_id FROM privileges p JOIN role_privileges rp ON p.id = rp.privilege_id WHERE rp.role_id = $1").bind(id).fetch_all(&state.pool).await?;
    Ok(Json(RoleWithPrivileges { role, privileges }))
}
