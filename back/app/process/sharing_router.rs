//! Process owns its authorization and commits sharing through the common grant policy.

use axum::{
    Json, Router,
    extract::{Path, State as AxumState, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use super::run_access::{NATIVE_ACL, NATIVE_WRITE_ACL, PRINCIPALS, SHARE_CONFIG};
use crate::{
    app::{
        agent::share_directory::directory,
        share::{Kind, Policy, Principal, State, Update, UpdateError},
    },
    core::{
        authorize,
        http::{ApiError, AppState},
        user::Actor,
    },
};

const READ: &[&str] = &["PROCESS_READ", "PROCESS_EDIT", "PROCESS_ADMIN"];
const WRITE: &[&str] = &["PROCESS_EDIT", "PROCESS_ADMIN"];
const RESOURCE: &str = "process";

mod options;

pub(super) fn options_routes() -> Router<AppState> {
    let options = Router::new()
        .route("/sharing-options", get(options::preview))
        .route("/owner-options", get(options::owners));
    Router::new()
        .nest("/api/processes/internal", options)
}

pub(super) fn routes() -> Router<AppState> {
    let sharing = get(read).put(update);
    Router::new()
        .route(
            "/api/processes/internal/definitions/{code}/sharing",
            sharing,
        )
}

#[derive(FromRow)]
pub(super) struct Definition {
    pub(super) id: i32,
    share_id: Uuid,
    agent_id: Option<i32>,
    owner_user_id: Option<i32>,
    lock_version: i32,
    allowed: bool,
    can_manage: bool,
}

impl Definition {
    fn owner(&self) -> Option<Principal> {
        self.agent_id
            .map(|id| (Kind::Agent, id))
            .or_else(|| self.owner_user_id.map(|id| (Kind::User, id)))
    }

    async fn policy(&self, db: &mut PgConnection) -> Result<Policy, ApiError> {
        Policy::read(db, self.share_id, RESOURCE)
            .await?
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Sharing configuration not found"))
    }
}

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Process not found")
}

fn permission_denied() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Process edit access denied")
}

pub(super) async fn scoped_definition(
    db: &mut PgConnection,
    code: &str,
    actor: &Actor,
    privileges: &[&str],
) -> Result<Definition, ApiError> {
    if !authorize::check_any_in(&mut *db, actor, privileges).await? {
        return Err(permission_denied());
    }
    definition_access(db, code, actor, NATIVE_ACL).await
}

pub(super) async fn definition_access(
    db: &mut PgConnection,
    code: &str,
    actor: &Actor,
    acl: &'static str,
) -> Result<Definition, ApiError> {
    let global = authorize::check_any_in(&mut *db, actor, &["AGENT_MANAGE_ALL"]).await?;
    let admin = authorize::check_any_in(&mut *db, actor, &["PROCESS_ADMIN"]).await?;
    // Sharing visibility follows the same live policy used by native run reads.
    // An editable grant deliberately does not make the reader an owner.
    let definition: Definition = sqlx::query_as(&format!(
        "{PRINCIPALS}
         SELECT d.id,d.share_id,d.agent_id,d.owner_user_id,d.lock_version,
                COALESCE({acl},false) AS allowed,
                COALESCE($5 OR d.owner_user_id=$2 OR d.agent_id IN (SELECT id FROM principals),false) AS can_manage
         FROM public.process_definitions d
         {SHARE_CONFIG}
         WHERE d.code=$1 AND d.bpmn_xml IS NOT NULL AND d.deleted_at IS NULL"
    ))
    .bind(code)
    .bind(actor.user.id)
    .bind(global)
    .bind(None::<i32>)
    .bind(admin)
    .fetch_optional(db)
    .await?
    .ok_or_else(not_found)?;
    if !definition.allowed {
        return Err(permission_denied());
    }
    Ok(definition)
}

async fn read(
    AxumState(state): AxumState<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(code): Path<String>,
) -> Result<Json<State>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, READ).await?;
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let definition = scoped_definition(&mut tx, &code, &actor, READ).await?;
    let policy = definition.policy(&mut tx).await?;
    let directory = directory(&mut tx).await?;
    let response = policy.state(
        &directory,
        definition.owner(),
        definition.can_manage,
        definition.lock_version,
    );
    tx.commit().await?;
    Ok(Json(response))
}

async fn update(
    AxumState(state): AxumState<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(code): Path<String>,
    input: Result<Json<Update>, JsonRejection>,
) -> Result<Json<State>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, WRITE).await?;
    let Json(input) = input.map_err(|_| invalid("Invalid sharing request"))?;
    if input.expected_lock_version < 1 || input.grants.iter().any(|grant| grant.id < 1) {
        return Err(invalid("Invalid sharing request"));
    }
    let mut tx = state.pool.begin().await?;
    // Serialize the owning definition before reading its version and policy.
    // READ COMMITTED deliberately refreshes ACL and role facts after this wait.
    let _: i32 = sqlx::query_scalar(
        "SELECT id FROM public.process_definitions
         WHERE code=$1 AND bpmn_xml IS NOT NULL AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(&code)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    actor.lock_grant(&mut tx, &headers, WRITE).await?;
    let definition = definition_access(&mut tx, &code, &actor, NATIVE_WRITE_ACL).await?;
    // Only writers may learn that the submitted version is stale. An up-to-date
    // version still requires ownership or Process administration to replace grants.
    if definition.lock_version != input.expected_lock_version {
        return Err(update_error(UpdateError::Conflict));
    }
    if !definition.can_manage {
        return Err(update_error(UpdateError::NotManager));
    }
    let policy = definition.policy(&mut tx).await?;
    let directory = directory(&mut tx).await?;
    let owner = definition.owner();
    let current = policy.state(&directory, owner, true, definition.lock_version);
    policy
        .replace(&mut tx, &current, &input)
        .await
        .map_err(update_error)?;
    let lock_version = sqlx::query_scalar(
        "UPDATE public.process_definitions SET lock_version=lock_version+1, updated_at=now(),updated_by=$2
         WHERE id=$1 RETURNING lock_version",
    ).bind(definition.id).bind(actor.user.id).fetch_one(&mut *tx).await?;
    let response = definition
        .policy(&mut tx)
        .await?
        .state(&directory, owner, true, lock_version);
    tx.commit().await?;
    Ok(Json(response))
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn update_error(error: UpdateError) -> ApiError {
    match error {
        UpdateError::NotManager => {
            ApiError::new(StatusCode::FORBIDDEN, "Sharing management is not allowed")
        }
        UpdateError::Conflict => ApiError::new(
            StatusCode::CONFLICT,
            "Process sharing changed; reload before updating",
        ),
        UpdateError::UnknownRecipient => {
            ApiError::new(StatusCode::NOT_FOUND, "Collaborator not found")
        }
        UpdateError::Invalid(message) => invalid(message),
        UpdateError::Database(error) => error.into(),
    }
}

#[cfg(test)]
pub(super) mod tests;

pub(crate) async fn chat_readers(
    db: &mut PgConnection,
    actor: &Actor,
    code: &str,
) -> Result<Vec<i32>, ApiError> {
    if !authorize::check_any_in(&mut *db, actor, READ).await? {
        return Err(permission_denied());
    }
    let definition = definition_access(db, code, actor, NATIVE_ACL).await?;
    Ok(crate::app::share::agent_readers(db, definition.share_id).await?)
}
