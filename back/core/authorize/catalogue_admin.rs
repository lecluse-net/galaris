use axum::{
    Extension, Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{delete, get, post, put},
};
use serde::{Deserialize, Serialize};
use sqlx::{PgExecutor, types::Json as SqlJson};

use super::{
    MANAGE_PRIVILEGE, MANAGE_ROLE, Privilege, READ_PRIVILEGE, READ_ROLE, Role, RoleWithPrivileges,
    admin_write, require_any, role_with_privileges,
};
use crate::core::{
    http::{ApiError, AppState, localized},
    user::{Actor, LocalizedAccount, UserAccessObserver, notify_access_changed},
};

pub(super) fn read_routes() -> Router<AppState> {
    Router::new().route("/api/authorize/privilege-lists", get(lists))
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/authorize/privileges", post(create_privilege))
        .route("/api/authorize/privileges/{id}", delete(delete_privilege))
        .route("/api/authorize/roles", post(create_role))
        .route(
            "/api/authorize/roles/{id}",
            put(update_role).delete(delete_role),
        )
        .route(
            "/api/authorize/roles/{id}/privileges",
            post(add_to_role).delete(remove_from_role),
        )
        .route(
            "/api/authorize/privilege-lists",
            post(create_list),
        )
        .route(
            "/api/authorize/privilege-lists/{id}",
            put(update_list).delete(delete_list),
        )
        .route(
            "/api/authorize/privilege-lists/{id}/privileges",
            post(add_to_list).delete(remove_from_list),
        )
}

pub(super) fn input<T>(body: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    body.map(|Json(body)| body)
        .map_err(|_| invalid("Invalid authorization request"))
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}
fn missing(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, message)
}
fn protect_admin(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        localized(
            headers,
            [
                "The built-in administrator role and its privileges cannot be removed or renamed",
                "Le rôle administrateur intégré et ses privilèges ne peuvent pas être supprimés ou renommés",
                "无法删除或重命名内置管理员角色，也无法移除其权限",
            ],
        ),
    )
}

pub(super) fn write_error(error: sqlx::Error, duplicate: &'static str) -> ApiError {
    if let Some(error) = error.as_database_error() {
        if error.is_unique_violation() {
            return ApiError::new(StatusCode::BAD_REQUEST, duplicate);
        }
        if error.is_foreign_key_violation() {
            return missing("Referenced authorization resource not found");
        }
    }
    error.into()
}

fn validate(value: Option<&str>, max: usize) -> Result<(), ApiError> {
    if value.is_some_and(|s| s.contains('\0') || s.chars().count() > max) {
        return Err(invalid(
            "Authorization label or code is too long or contains an invalid character",
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
struct NewPrivilege {
    code: String,
    display_name: Option<String>,
    privilege_list_id: Option<i32>,
}

async fn create_privilege(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    body: Result<Json<NewPrivilege>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let mut tx = admin_write(&state.pool, &actor, &headers, MANAGE_PRIVILEGE).await?;
    let body = input(body)?;
    validate(Some(&body.code), 100)?;
    validate(body.display_name.as_deref(), 255)?;
    let result: Privilege = sqlx::query_as("INSERT INTO privileges (code,display_name,privilege_list_id) VALUES ($1,$2,$3) RETURNING id,code,display_name,privilege_list_id")
        .bind(body.code).bind(body.display_name).bind(body.privilege_list_id).fetch_one(&mut *tx).await
        .map_err(|error| write_error(error,"Privilege code already exists"))?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(result)))
}

async fn delete_privilege(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    let mut tx = admin_write(&state.pool, &actor, &headers, MANAGE_PRIVILEGE).await?;
    let protected: bool = sqlx::query_scalar("SELECT EXISTS (SELECT FROM role_privileges p JOIN roles r ON r.id=p.role_id WHERE r.code='admin' AND p.privilege_id=$1)")
        .bind(id).fetch_one(&mut *tx).await?;
    if protected {
        return Err(protect_admin(&headers));
    }
    let result = sqlx::query("DELETE FROM privileges WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    if result.rows_affected() == 0 {
        return Err(missing("Privilege not found"));
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct NewRole {
    code: String,
    display_name: Option<String>,
}

async fn create_role(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    body: Result<Json<NewRole>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let mut tx = admin_write(&state.pool, &actor, &headers, MANAGE_ROLE).await?;
    let body = input(body)?;
    validate(Some(&body.code), 100)?;
    validate(body.display_name.as_deref(), 150)?;
    // Current roles start with explicit grants only. NULL markers are reserved
    // for rows that need the historical privilege projections.
    let role: Role = sqlx::query_as(
        "INSERT INTO roles(code,display_name,domain_privileges_initialized_at,functional_isolation_initialized_at)
         VALUES($1,$2,now(),now()) RETURNING id,code,display_name",
    )
    .bind(body.code)
    .bind(body.display_name)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| write_error(error, "Role code already exists"))?;
    crate::core::events::Fact::RoleCreated.commit(tx).await?;
    Ok((StatusCode::CREATED, Json(role)))
}

fn present_nullable<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    value: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::deserialize(value).map(Some)
}

#[derive(Deserialize)]
struct RoleChange {
    code: Option<String>,
    #[serde(default, deserialize_with = "present_nullable")]
    display_name: Option<Option<String>>,
}

async fn update_role(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(id): Path<i32>,
    body: Result<Json<RoleChange>, JsonRejection>,
) -> Result<Json<Role>, ApiError> {
    let mut tx = admin_write(&state.pool, &actor, &headers, MANAGE_ROLE).await?;
    let body = input(body)?;
    validate(body.code.as_deref(), 100)?;
    validate(body.display_name.as_ref().and_then(|v| v.as_deref()), 150)?;
    let current: String = sqlx::query_scalar("SELECT code FROM roles WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| missing("Role not found"))?;
    if current == "admin" && body.code.as_deref().is_some_and(|code| code != current) {
        return Err(protect_admin(&headers));
    }
    let role=sqlx::query_as("UPDATE roles SET code=coalesce($2,code),display_name=CASE WHEN $3 THEN $4 ELSE display_name END WHERE id=$1 RETURNING id,code,display_name")
        .bind(id).bind(body.code).bind(body.display_name.is_some()).bind(body.display_name.flatten())
        .fetch_one(&mut *tx).await.map_err(|error|write_error(error,"Role code already exists"))?;
    crate::core::events::Fact::RoleUpdated.commit(tx).await?;
    Ok(Json(role))
}

async fn delete_role(
    State(state): State<AppState>,
    observer: Option<Extension<UserAccessObserver>>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    let mut tx = admin_write(&state.pool, &actor, &headers, MANAGE_ROLE).await?;
    let current: String = sqlx::query_scalar("SELECT code FROM roles WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| missing("Role not found"))?;
    if current == "admin" {
        return Err(protect_admin(&headers));
    }
    sqlx::query("DELETE FROM roles WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    crate::core::events::Fact::RoleDeleted.commit(tx).await?;
    notify_access_changed(
        observer.map(|Extension(observer)| observer),
        &state.pool,
        None,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct PrivilegeIds {
    privilege_ids: Vec<i32>,
}

async fn add_to_role(
    State(state): State<AppState>,
    observer: Option<Extension<UserAccessObserver>>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(id): Path<i32>,
    body: Result<Json<PrivilegeIds>, JsonRejection>,
) -> Result<Json<RoleWithPrivileges>, ApiError> {
    role_links(
        state,
        observer.map(|Extension(observer)| observer),
        actor,
        headers,
        id,
        body,
        true,
    )
    .await
}

async fn remove_from_role(
    State(state): State<AppState>,
    observer: Option<Extension<UserAccessObserver>>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(id): Path<i32>,
    body: Result<Json<PrivilegeIds>, JsonRejection>,
) -> Result<Json<RoleWithPrivileges>, ApiError> {
    role_links(
        state,
        observer.map(|Extension(observer)| observer),
        actor,
        headers,
        id,
        body,
        false,
    )
    .await
}

async fn role_links(
    state: AppState,
    observer: Option<UserAccessObserver>,
    actor: Actor,
    headers: HeaderMap,
    id: i32,
    body: Result<Json<PrivilegeIds>, JsonRejection>,
    add: bool,
) -> Result<Json<RoleWithPrivileges>, ApiError> {
    let mut tx = admin_write(&state.pool, &actor, &headers, MANAGE_ROLE).await?;
    let ids = input(body)?.privilege_ids;
    let role: String = sqlx::query_scalar("SELECT code FROM roles WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| missing("Role not found"))?;
    if !add && !ids.is_empty() && role == "admin" {
        return Err(protect_admin(&headers));
    }
    let statement = if add {
        "INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE id=ANY($2) ON CONFLICT DO NOTHING"
    } else {
        "DELETE FROM role_privileges WHERE role_id=$1 AND privilege_id=ANY($2)"
    };
    let changes = sqlx::query(statement)
        .bind(id)
        .bind(ids)
        .execute(&mut *tx)
        .await?;
    let result = role_with_privileges(&mut *tx, id, &headers).await?;
    crate::core::events::Fact::RolePrivilegesChanged.commit_if(tx, changes.rows_affected() > 0).await?;
    notify_access_changed(observer, &state.pool, None).await;
    Ok(Json(result))
}

#[derive(Deserialize)]
struct ListName {
    display_name: String,
}

#[derive(Deserialize)]
struct ListChange {
    display_name: Option<String>,
}

#[derive(Serialize)]
struct PrivilegeList {
    id: i32,
    display_name: String,
    translation_key: Option<String>,
    privileges: Vec<Privilege>,
}

type ListRow = (i32, String, Option<String>, SqlJson<Vec<Privilege>>);
const LIST_SQL: &str =
    "SELECT l.id,l.display_name,l.translation_key,coalesce((SELECT json_agg(p ORDER BY p.id)
    FROM privileges p WHERE p.privilege_list_id=l.id),'[]'::json) FROM privilege_lists l";

impl From<ListRow> for PrivilegeList {
    fn from((id, display_name, translation_key, privileges): ListRow) -> Self {
        Self {
            id,
            display_name,
            translation_key,
            privileges: privileges.0,
        }
    }
}

async fn list_item(db: impl PgExecutor<'_>, id: i32) -> Result<PrivilegeList, ApiError> {
    sqlx::query_as::<_, ListRow>(&format!("{LIST_SQL} WHERE l.id=$1"))
        .bind(id)
        .fetch_optional(db)
        .await?
        .map(Into::into)
        .ok_or_else(|| missing("Privilege list not found"))
}

async fn lists(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
) -> Result<Json<Vec<PrivilegeList>>, ApiError> {
    require_any(
        &state.pool,
        &actor,
        &headers,
        &[READ_PRIVILEGE, MANAGE_PRIVILEGE, READ_ROLE, MANAGE_ROLE],
    )
    .await?;
    let rows = sqlx::query_as::<_, ListRow>(&format!("{LIST_SQL} ORDER BY l.display_name"))
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(rows.into_iter().map(Into::into).collect()))
}

async fn create_list(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    body: Result<Json<ListName>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let mut tx = admin_write(&state.pool, &actor, &headers, MANAGE_PRIVILEGE).await?;
    let display_name = input(body)?.display_name;
    validate(Some(&display_name), 255)?;
    let id =
        sqlx::query_scalar("INSERT INTO privilege_lists(display_name) VALUES($1) RETURNING id")
            .bind(&display_name)
            .fetch_one(&mut *tx)
            .await
            .map_err(|error| write_error(error, "Privilege list already exists"))?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(PrivilegeList {
            id,
            display_name,
            translation_key: None,
            privileges: vec![],
        }),
    ))
}

async fn update_list(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(id): Path<i32>,
    body: Result<Json<ListChange>, JsonRejection>,
) -> Result<Json<PrivilegeList>, ApiError> {
    let mut tx = admin_write(&state.pool, &actor, &headers, MANAGE_PRIVILEGE).await?;
    if let Some(name) = input(body)?.display_name {
        validate(Some(&name), 255)?;
        sqlx::query("UPDATE privilege_lists SET display_name=$2,translation_key=CASE WHEN display_name=$2 THEN translation_key ELSE NULL END WHERE id=$1")
            .bind(id).bind(name).execute(&mut *tx).await.map_err(|error|write_error(error,"Privilege list already exists"))?;
    }
    let result = list_item(&mut *tx, id).await?;
    tx.commit().await?;
    Ok(Json(result))
}

async fn delete_list(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    let mut tx = admin_write(&state.pool, &actor, &headers, MANAGE_PRIVILEGE).await?;
    let result = sqlx::query("DELETE FROM privilege_lists WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    if result.rows_affected() == 0 {
        return Err(missing("Privilege list not found"));
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn add_to_list(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(id): Path<i32>,
    body: Result<Json<PrivilegeIds>, JsonRejection>,
) -> Result<Json<PrivilegeList>, ApiError> {
    list_links(state, actor, headers, id, body, true).await
}

async fn remove_from_list(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(id): Path<i32>,
    body: Result<Json<PrivilegeIds>, JsonRejection>,
) -> Result<Json<PrivilegeList>, ApiError> {
    list_links(state, actor, headers, id, body, false).await
}

async fn list_links(
    state: AppState,
    actor: Actor,
    headers: HeaderMap,
    id: i32,
    body: Result<Json<PrivilegeIds>, JsonRejection>,
    add: bool,
) -> Result<Json<PrivilegeList>, ApiError> {
    let mut tx = admin_write(&state.pool, &actor, &headers, MANAGE_PRIVILEGE).await?;
    let ids = input(body)?.privilege_ids;
    sqlx::query_scalar::<_, i32>("SELECT id FROM privilege_lists WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| missing("Privilege list not found"))?;
    let statement = if add {
        "UPDATE privileges SET privilege_list_id=$1 WHERE id=ANY($2)"
    } else {
        "UPDATE privileges SET privilege_list_id=NULL WHERE privilege_list_id=$1 AND id=ANY($2)"
    };
    sqlx::query(statement)
        .bind(id)
        .bind(ids)
        .execute(&mut *tx)
        .await?;
    let result = list_item(&mut *tx, id).await?;
    tx.commit().await?;
    Ok(Json(result))
}
