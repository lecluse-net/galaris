//! Ownership changes are serialized with sharing updates and never save a BPMN revision.
use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::patch,
};
use serde::Deserialize;
use serde_json::Value;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use super::definition_detail;
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

const WRITE: &[&str] = &["PROCESS_EDIT", "PROCESS_ADMIN"];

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

pub(super) async fn manages_agent(
    db: &mut PgConnection,
    id: i32,
    user: i32,
    global: bool,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.agents
         WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3) FOR SHARE",
    )
    .bind(id)
    .bind(user)
    .bind(global)
    .fetch_optional(db)
    .await?
    .is_some())
}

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
                && sqlx::query_scalar::<_, i32>(
                    "SELECT id FROM public.users WHERE id=$1 AND is_active FOR SHARE",
                )
                .bind(id)
                .fetch_optional(&mut *db)
                .await?
                .is_some() =>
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
    let row: Current = sqlx::query_as(
        "SELECT d.id,d.agent_id,d.owner_user_id,d.share_id,d.lock_version
         FROM public.process_definitions d JOIN public.share_configs c ON c.id=d.share_id
         WHERE d.code=$1 AND d.bpmn_xml IS NOT NULL AND d.deleted_at IS NULL
           AND c.resource_kind='process' AND c.deleted_at IS NULL FOR UPDATE OF d,c",
    )
    .bind(&code)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Process not found"))?;
    actor.lock_grant(&mut tx, &headers, WRITE).await?;
    let user = actor.user.id;
    let admin = authorize::lock_any(&mut tx, user, actor.role_id, &["PROCESS_ADMIN"]).await?;
    let global = authorize::lock_any(&mut tx, user, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    // A write grant alone never delegates transfer authority.
    let manages = if admin || row.owner_user_id == Some(user) {
        true
    } else if let Some(id) = row.agent_id {
        manages_agent(&mut tx, id, user, global).await?
    } else {
        false
    };
    if !manages {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Only the Process owner can transfer ownership",
        ));
    }
    if row.lock_version != input.expected_lock_version {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Process changed; reload before transferring ownership",
        ));
    }
    let target = owner_principal(&mut tx, input.kind, input.id, user, global, admin).await?;
    let mut facts = Vec::new();
    if target != (row.agent_id, row.owner_user_id) {
        // Preserve the previous owner's edit grant without rewriting any other
        // recipient or converting an inherited group policy to explicit grants.
        if let Some(id) = row.agent_id {
            sqlx::query(
                "INSERT INTO public.share_grants(id,share_id,agent_id,can_write)
                 VALUES(gen_random_uuid(),$1,$2,true)
                 ON CONFLICT(share_id,agent_id) DO UPDATE SET can_write=true",
            )
            .bind(row.share_id)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        } else if let Some(id) = row.owner_user_id {
            sqlx::query(
                "INSERT INTO public.share_grants(id,share_id,user_id,can_write)
                 VALUES(gen_random_uuid(),$1,$2,true)
                 ON CONFLICT(share_id,user_id) DO UPDATE SET can_write=true",
            )
            .bind(row.share_id)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            "DELETE FROM public.share_grants WHERE share_id=$1 AND (agent_id=$2 OR user_id=$3)",
        )
        .bind(row.share_id)
        .bind(target.0)
        .bind(target.1)
        .execute(&mut *tx)
        .await?;
        // Python advances the policy once per set_grant call, including removal.
        let steps = if row.agent_id.is_some() || row.owner_user_id.is_some() {
            2
        } else {
            1
        };
        sqlx::query("UPDATE public.share_configs SET revision=revision+$2,updated_at=now(),updated_by=$3 WHERE id=$1")
            .bind(row.share_id).bind(steps).bind(user).execute(&mut *tx).await?;
        sqlx::query(
            "UPDATE public.process_definitions SET agent_id=$2,owner_user_id=$3,
             lock_version=lock_version+1,updated_at=now(),updated_by=$4 WHERE id=$1",
        )
        .bind(row.id)
        .bind(target.0)
        .bind(target.1)
        .bind(user)
        .execute(&mut *tx)
        .await?;
        facts.push(crate::core::events::Fact::ProcessDefinitionOwnerChanged);
    }
    definition_detail::finish_response(tx, row.id, &actor, false, facts).await
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) use tests::verify;
