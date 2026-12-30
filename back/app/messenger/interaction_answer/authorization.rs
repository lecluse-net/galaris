//! A choice is a pointer to a pending Services request, never a permission
//! to dispatch its operation. Services verifies the current action proof.

use axum::http::StatusCode;
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        harness::contracts::InferenceError,
        services::authorization_read::{self, Scope},
    },
    core::{http::ApiError, params::crypto::Encryption, user::Actor},
};

fn closed() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "Authorization is no longer available.",
    )
}

/// The caller holds the exact interaction and commits its resolution together
/// with this decision. Keep the Services lock order (source before approval).
pub(super) async fn apply(
    db: &mut Transaction<'_, Postgres>,
    key: Option<&Encryption>,
    actor: &Actor,
    agent: i32,
    interaction: Uuid,
    metadata: &Value,
    option: &str,
) -> Result<(), ApiError> {
    if !actor.web_session || actor.role_id.is_none_or(|role| role <= 0) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Authorization decision denied.",
        ));
    }
    let (approved, remember) = match option {
        "allow" => (true, false),
        "deny" => (false, false),
        "allow_always" => (true, true),
        "deny_always" => (false, true),
        _ => return Err(closed()),
    };
    let request = metadata["authorization_request_id"]
        .as_str()
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(closed)?;
    if metadata["idempotency_key"] != format!("authorization:{request}") {
        return Err(closed());
    }
    let viewer = actor.user.id;
    let linked: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.service_action_authorizations
         WHERE id=$1 AND interaction_id=$2 AND agent_id=$3 AND approver_user_id=$4
           AND status='pending' AND decision_source IS NULL AND decided_at IS NULL
           AND (expires_at IS NULL OR expires_at>clock_timestamp()))",
    )
    .bind(request)
    .bind(interaction)
    .bind(agent)
    .bind(viewer)
    .fetch_one(&mut **db)
    .await?;
    if !linked {
        return Err(closed());
    }
    let scope = Scope {
        viewer,
        manage_all: false,
    };
    match Box::pin(authorization_read::answer(
        db, key, scope, actor, request, approved, remember,
    ))
    .await
    {
        Ok(Some(true)) => (),
        Err(InferenceError::Storage) => return Err(ApiError::internal()),
        _ => return Err(closed()),
    }
    // The domain has now locked the decision row. A concurrent re-link while
    // waiting on the action must abort both writes, including remembered grants.
    let exact: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.service_action_authorizations
         WHERE id=$1 AND interaction_id=$2 AND agent_id=$3 AND approver_user_id=$4
           AND status=$5 AND decision_source='human' AND decided_at IS NOT NULL)",
    )
    .bind(request)
    .bind(interaction)
    .bind(agent)
    .bind(viewer)
    .bind(if approved { "approved" } else { "denied" })
    .fetch_one(&mut **db)
    .await?;
    exact.then_some(()).ok_or_else(closed)
}

#[cfg(test)]
#[path = "../tests/interaction_answer/authorization/mod.rs"]
mod tests;
