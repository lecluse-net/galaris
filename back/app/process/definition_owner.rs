//! Ownership changes are serialized with sharing updates and never save a BPMN revision.
use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::patch,
};
use serde::Deserialize;
use serde_json::Value;
use sqlx::{FromRow, PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::{definition_detail, definition_store::WRITE};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/processes/internal/definitions/{code}/owner",
        patch(transfer),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Transfer {
    kind: Kind,
    id: i32,
    expected_lock_version: i32,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    Agent,
    #[default]
    User,
}

#[derive(FromRow)]
struct Current {
    id: i32,
    agent_id: Option<i32>,
    owner_user_id: Option<i32>,
    share_id: Uuid,
    lock_version: i32,
}

pub(super) use crate::app::agent::lock_managed as manages_agent;

pub(super) async fn owner_principal(
    db: &mut PgConnection,
    kind: Kind,
    id: i32,
    user: i32,
    global: bool,
    admin: bool,
) -> Result<(Option<i32>, Option<i32>), ApiError> {
    match kind {
        Kind::Agent if manages_agent(db, id, user, global).await? => Ok((Some(id), None)),
        Kind::User
            if (id == user || admin)
                && crate::core::user::lock_active(db, id).await?.is_some() =>
        {
            Ok((None, Some(id)))
        }
        _ => Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Process owner is outside the current management scope",
        )),
    }
}

async fn transfer(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(code): Path<String>,
    input: Result<Json<Transfer>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, WRITE).await?;
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Process ownership request",
        )
    };
    let Json(input) = input.map_err(|_| invalid())?;
    if input.id <= 0 || input.expected_lock_version <= 0 {
        return Err(invalid());
    }
    let mut tx = state.pool.begin().await?;
    let (id, changed) = input.apply(&mut tx, &actor, &headers, &code).await?;
    let facts = changed
        .then_some(crate::core::events::Fact::ProcessDefinitionOwnerChanged)
        .into_iter()
        .collect();
    definition_detail::finish_response(tx, id, &actor, false, facts).await
}

impl Transfer {
    async fn apply(
        self,
        tx: &mut Transaction<'_, Postgres>,
        actor: &Actor,
        headers: &HeaderMap,
        code: &str,
    ) -> Result<(i32, bool), ApiError> {
        let row: Current = sqlx::query_as(
            "SELECT d.id,d.agent_id,d.owner_user_id,d.share_id,d.lock_version
             FROM public.process_definitions d JOIN public.share_configs c ON c.id=d.share_id
             WHERE d.code=$1 AND d.bpmn_xml IS NOT NULL AND d.deleted_at IS NULL
               AND c.resource_kind='process' AND c.deleted_at IS NULL FOR UPDATE OF d,c",
        )
        .bind(code)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Process not found"))?;
        let user = actor.user.id;
        let (global, admin) = super::run_access::Grants::pin(tx, actor, headers, WRITE)
            .await?
            .management();
        // A write grant alone never delegates transfer authority.
        let manages = if admin || row.owner_user_id == Some(user) {
            true
        } else if let Some(id) = row.agent_id {
            manages_agent(tx, id, user, global).await?
        } else {
            false
        };
        if !manages {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Only the Process owner can transfer ownership",
            ));
        }
        if row.lock_version != self.expected_lock_version {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "Process changed; reload before transferring ownership",
            ));
        }
        let target = owner_principal(tx, self.kind, self.id, user, global, admin).await?;
        let changed = target != (row.agent_id, row.owner_user_id);
        if changed {
            crate::app::share::transfer_grants(
                tx, row.share_id, row.agent_id, row.owner_user_id, target, user,
            )
            .await?;
            sqlx::query(
                "UPDATE public.process_definitions SET agent_id=$2,owner_user_id=$3,
                 lock_version=lock_version+1,updated_at=now(),updated_by=$4 WHERE id=$1",
            )
            .bind(row.id)
            .bind(target.0)
            .bind(target.1)
            .bind(user)
            .execute(&mut **tx)
            .await?;
        }
        Ok((row.id, changed))
    }
}

#[cfg(test)]
#[path = "tests/definition_owner/mod.rs"]
mod tests;
#[cfg(test)]
pub(super) use tests::verify;
