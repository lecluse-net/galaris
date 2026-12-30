//! Process owns its authorization and commits sharing through the common grant policy.

use axum::{
    Json, Router,
    extract::{Path, State as AxumState, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use sqlx::{PgConnection, Postgres, Transaction};

use super::{
    definition_store::{self, Definition, READ, WRITE},
    run_access::Grants,
};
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

async fn read(
    AxumState(state): AxumState<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(code): Path<String>,
) -> Result<Json<State>, ApiError> {
    let (mut tx, scope) = definition_store::snapshot(&state, &actor, &headers).await?;
    let definition = Definition::read(&mut tx, &code, &actor, scope).await?;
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
    let definition = Definition::lock(&mut tx, &code, &actor, &headers).await?;
    let response = definition.replace(&mut tx, actor.user.id, &input).await?;
    tx.commit().await?;
    Ok(Json(response))
}

impl Definition {
    async fn replace(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        user: i32,
        input: &Update,
    ) -> Result<State, ApiError> {
        // Only writers may learn that the submitted version is stale. An up-to-date
        // version still requires ownership or Process administration to replace grants.
        if self.lock_version != input.expected_lock_version {
            return Err(update_error(UpdateError::Conflict));
        }
        if !self.can_manage {
            return Err(update_error(UpdateError::NotManager));
        }
        let policy = self.policy(tx).await?;
        let directory = directory(tx).await?;
        let owner = self.owner();
        let current = policy.state(&directory, owner, true, self.lock_version);
        policy
            .replace(tx, &current, input)
            .await
            .map_err(update_error)?;
        let lock_version = sqlx::query_scalar(
            "UPDATE public.process_definitions SET lock_version=lock_version+1, updated_at=now(),updated_by=$2
             WHERE id=$1 RETURNING lock_version",
        ).bind(self.id).bind(user).fetch_one(&mut **tx).await?;
        let response = self
            .policy(tx)
            .await?
            .state(&directory, owner, true, lock_version);
        Ok(response)
    }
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
#[path = "tests/sharing_router/mod.rs"]
pub(super) mod tests;

pub(crate) async fn chat_readers(
    db: &mut PgConnection,
    actor: &Actor,
    code: &str,
) -> Result<Vec<i32>, ApiError> {
    let grants = Grants::read(db, actor).await?;
    if !grants.any(READ) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Process edit access denied"));
    }
    let definition = Definition::read(db, code, actor, grants.management()).await?;
    Ok(crate::app::share::agent_readers(db, definition.share_id).await?)
}
