use axum::{
    Extension, Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgConnection, PgPool, Postgres, Transaction};

use super::{
    MANAGE_PRIVILEGE, MANAGE_ROLE, Privilege, READ_PRIVILEGE, READ_ROLE, Role, RoleWithPrivileges,
    admin_write, require_any, role_with_privileges,
};
use crate::core::{
    http::{ApiError, AppState, localized},
    store,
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
    let writer = DefinitionWriter::begin(&state.pool, &actor, &headers).await?;
    let body = input(body)?;
    validate(Some(&body.code), 100)?;
    validate(body.display_name.as_deref(), 255)?;
    let result = writer.create_privilege(body).await?;
    Ok((StatusCode::CREATED, Json(result)))
}

async fn delete_privilege(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    let writer = DefinitionWriter::begin(&state.pool, &actor, &headers).await?;
    writer.remove_privilege(id, &headers).await?;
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
    let tx = admin_write(&state.pool, &actor, &headers, MANAGE_ROLE).await?;
    let body = input(body)?;
    validate(Some(&body.code), 100)?;
    validate(body.display_name.as_deref(), 150)?;
    let role = Role::create(tx, body).await?;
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
    let tx = admin_write(&state.pool, &actor, &headers, MANAGE_ROLE).await?;
    let body = input(body)?;
    validate(body.code.as_deref(), 100)?;
    validate(body.display_name.as_ref().and_then(|v| v.as_deref()), 150)?;
    Ok(Json(Role::change(tx, id, body, &headers).await?))
}

async fn delete_role(
    State(state): State<AppState>,
    observer: Option<Extension<UserAccessObserver>>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    let tx = admin_write(&state.pool, &actor, &headers, MANAGE_ROLE).await?;
    Role::remove(tx, id, &headers).await?;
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
    let tx = admin_write(&state.pool, &actor, &headers, MANAGE_ROLE).await?;
    let ids = input(body)?.privilege_ids;
    let result = Role::set_links(tx, id, ids, add, &headers).await?;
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

#[derive(FromRow, Serialize)]
struct PrivilegeList {
    id: i32,
    display_name: String,
    translation_key: Option<String>,
    #[sqlx(json)]
    privileges: Vec<Privilege>,
}

const LIST_SQL: &str =
    "SELECT l.id,l.display_name,l.translation_key,coalesce((SELECT json_agg(p ORDER BY p.id)
     FROM public.privileges p WHERE p.privilege_list_id=l.id),'[]'::json) AS privileges
     FROM public.privilege_lists l";

async fn lists(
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
    if let Some(data) = super::catalogue::definitions(&state.pool).await? {
        return Ok(Json(data.lists()).into_response());
    }
    Ok(Json(PrivilegeList::all(&state.pool).await?).into_response())
}

async fn create_list(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    body: Result<Json<ListName>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let writer = DefinitionWriter::begin(&state.pool, &actor, &headers).await?;
    let display_name = input(body)?.display_name;
    validate(Some(&display_name), 255)?;
    Ok((StatusCode::CREATED, Json(writer.create_list(display_name).await?)))
}

async fn update_list(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(id): Path<i32>,
    body: Result<Json<ListChange>, JsonRejection>,
) -> Result<Json<PrivilegeList>, ApiError> {
    let writer = DefinitionWriter::begin(&state.pool, &actor, &headers).await?;
    let name = input(body)?.display_name;
    validate(name.as_deref(), 255)?;
    Ok(Json(writer.rename_list(id, name).await?))
}

async fn delete_list(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    let writer = DefinitionWriter::begin(&state.pool, &actor, &headers).await?;
    writer.remove_list(id).await?;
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
    let writer = DefinitionWriter::begin(&state.pool, &actor, &headers).await?;
    let ids = input(body)?.privilege_ids;
    Ok(Json(writer.set_list_links(id, ids, add).await?))
}

impl Role {
    async fn lock(db: &mut PgConnection, id: i32) -> Result<Self, ApiError> {
        sqlx::query_as("SELECT id,code,display_name FROM public.roles WHERE id=$1 FOR UPDATE")
            .bind(id)
            .fetch_optional(db)
            .await?
            .ok_or_else(|| missing("Role not found"))
    }

    async fn create(mut tx: Transaction<'_, Postgres>, body: NewRole) -> Result<Self, ApiError> {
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
        Ok(role)
    }

    async fn change(
        mut tx: Transaction<'_, Postgres>,
        id: i32,
        body: RoleChange,
        headers: &HeaderMap,
    ) -> Result<Self, ApiError> {
        let current = Self::lock(&mut tx, id).await?;
        let renamed = body.code.as_ref().is_some_and(|code| code != &current.code);
        if current.code == "admin" && renamed {
            return Err(protect_admin(headers));
        }
        if !renamed && body.display_name.as_ref().is_none_or(|name| name == &current.display_name) {
            tx.commit().await?;
            return Ok(current);
        }
        let role = sqlx::query_as(
            "UPDATE public.roles SET code=coalesce($2,code),
             display_name=CASE WHEN $3 THEN $4 ELSE display_name END
             WHERE id=$1 RETURNING id,code,display_name",
        )
        .bind(id)
        .bind(body.code)
        .bind(body.display_name.is_some())
        .bind(body.display_name.flatten())
        .fetch_one(&mut *tx)
        .await
        .map_err(|error| write_error(error, "Role code already exists"))?;
        crate::core::events::Fact::RoleUpdated.commit(tx).await?;
        Ok(role)
    }

    async fn set_links(
        mut tx: Transaction<'_, Postgres>,
        id: i32,
        ids: Vec<i32>,
        add: bool,
        headers: &HeaderMap,
    ) -> Result<RoleWithPrivileges, ApiError> {
        let role = Self::lock(&mut tx, id).await?;
        if !add && !ids.is_empty() && role.code == "admin" {
            return Err(protect_admin(headers));
        }
        let statement = if add {
            "INSERT INTO public.role_privileges(role_id,privilege_id)
             SELECT $1,id FROM public.privileges WHERE id=ANY($2) ON CONFLICT DO NOTHING"
        } else {
            "DELETE FROM public.role_privileges WHERE role_id=$1 AND privilege_id=ANY($2)"
        };
        let changed = !ids.is_empty() && sqlx::query(statement)
            .bind(id)
            .bind(ids)
            .execute(&mut *tx)
            .await?
            .rows_affected() > 0;
        let result = role_with_privileges(&mut *tx, id, headers).await?;
        crate::core::events::Fact::RolePrivilegesChanged.commit_if(tx, changed).await?;
        Ok(result)
    }

    async fn remove(mut tx: Transaction<'_, Postgres>, id: i32, headers: &HeaderMap) -> Result<(), ApiError> {
        if Self::lock(&mut tx, id).await?.code == "admin" {
            return Err(protect_admin(headers));
        }
        sqlx::query("DELETE FROM public.roles WHERE id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        crate::core::events::Fact::RoleDeleted.commit(tx).await?;
        Ok(())
    }
}

impl PrivilegeList {
    async fn all(pool: &PgPool) -> Result<Vec<Self>, sqlx::Error> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!("{LIST_SQL} ORDER BY l.display_name")))
            .fetch_all(pool)
            .await
    }
}

/// All edits to display definitions use the same administrative locks and
/// commit their invalidation before any subsequent request can reuse them.
struct DefinitionWriter<'a> {
    pool: &'a PgPool,
    tx: Transaction<'a, Postgres>,
}

impl<'a> DefinitionWriter<'a> {
    async fn begin(pool: &'a PgPool, actor: &Actor, headers: &HeaderMap) -> Result<Self, ApiError> {
        let tx = admin_write(pool, actor, headers, MANAGE_PRIVILEGE).await?;
        Ok(Self { pool, tx })
    }

    async fn create_privilege(mut self, body: NewPrivilege) -> Result<Privilege, ApiError> {
        let row = sqlx::query_as(
            "INSERT INTO public.privileges(code,display_name,privilege_list_id)
             VALUES($1,$2,$3) RETURNING id,code,display_name,privilege_list_id",
        )
        .bind(body.code)
        .bind(body.display_name)
        .bind(body.privilege_list_id)
        .fetch_one(&mut *self.tx)
        .await
        .map_err(|error| write_error(error, "Privilege code already exists"))?;
        store::commit(self.tx, self.pool, &["privileges"]).await?;
        Ok(row)
    }

    async fn remove_privilege(mut self, id: i32, headers: &HeaderMap) -> Result<(), ApiError> {
        let removed = sqlx::query(
            "DELETE FROM public.privileges WHERE id=$1 AND NOT EXISTS (
                 SELECT FROM public.role_privileges p JOIN public.roles r ON r.id=p.role_id
                 WHERE r.code='admin' AND p.privilege_id=$1
             )",
        )
        .bind(id)
        .execute(&mut *self.tx)
        .await?;
        if removed.rows_affected() == 0 {
            let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.privileges WHERE id=$1)")
                .bind(id).fetch_one(&mut *self.tx).await?;
            return Err(if exists { protect_admin(headers) } else { missing("Privilege not found") });
        }
        store::commit(self.tx, self.pool, &["privileges"]).await?;
        Ok(())
    }

    async fn create_list(mut self, name: String) -> Result<PrivilegeList, ApiError> {
        let item = sqlx::query_as(
            "INSERT INTO public.privilege_lists(display_name) VALUES($1)
             RETURNING id,display_name,translation_key,'[]'::json AS privileges",
        )
        .bind(name)
        .fetch_one(&mut *self.tx)
        .await
        .map_err(|error| write_error(error, "Privilege list already exists"))?;
        store::commit(self.tx, self.pool, &["privilege_lists"]).await?;
        Ok(item)
    }

    async fn remove_list(mut self, id: i32) -> Result<(), ApiError> {
        let result = sqlx::query("DELETE FROM public.privilege_lists WHERE id=$1")
            .bind(id)
            .execute(&mut *self.tx)
            .await?;
        if result.rows_affected() == 0 {
            return Err(missing("Privilege list not found"));
        }
        // The foreign key also clears privilege_list_id on each former member.
        store::commit(self.tx, self.pool, &["privilege_lists", "privileges"]).await?;
        Ok(())
    }

    async fn rename_list(mut self, id: i32, name: Option<String>) -> Result<PrivilegeList, ApiError> {
        let changed = if let Some(name) = name {
            sqlx::query(
                "UPDATE public.privilege_lists SET display_name=$2,translation_key=NULL
                 WHERE id=$1 AND display_name IS DISTINCT FROM $2",
            )
            .bind(id)
            .bind(name)
            .execute(&mut *self.tx)
            .await
            .map_err(|error| write_error(error, "Privilege list already exists"))?
            .rows_affected() > 0
        } else {
            false
        };
        self.finish_list(id, changed, "privilege_lists").await
    }

    async fn set_list_links(mut self, id: i32, ids: Vec<i32>, add: bool) -> Result<PrivilegeList, ApiError> {
        sqlx::query_scalar::<_, i32>("SELECT id FROM public.privilege_lists WHERE id=$1 FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *self.tx)
            .await?
            .ok_or_else(|| missing("Privilege list not found"))?;
        let statement = if add {
            "UPDATE public.privileges SET privilege_list_id=$1 WHERE id=ANY($2) AND privilege_list_id IS DISTINCT FROM $1"
        } else {
            "UPDATE public.privileges SET privilege_list_id=NULL WHERE privilege_list_id=$1 AND id=ANY($2)"
        };
        let changed = !ids.is_empty() && sqlx::query(statement)
            .bind(id).bind(ids).execute(&mut *self.tx).await?.rows_affected() > 0;
        self.finish_list(id, changed, "privileges").await
    }

    async fn finish_list(mut self, id: i32, changed: bool, table: &'static str) -> Result<PrivilegeList, ApiError> {
        let result = sqlx::query_as(sqlx::AssertSqlSafe(format!("{LIST_SQL} WHERE l.id=$1")))
            .bind(id)
            .fetch_optional(&mut *self.tx)
            .await?
            .ok_or_else(|| missing("Privilege list not found"))?;
        if changed {
            store::commit(self.tx, self.pool, &[table]).await?;
        } else {
            self.tx.commit().await?;
        }
        Ok(result)
    }
}
