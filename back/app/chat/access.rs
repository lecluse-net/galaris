//! Transaction-scoped Chat permissions. Never retain a grant between calls.

use crate::{
    app::messenger::native_history,
    core::{authorize, http::ApiError, user::Actor},
};
use axum::http::HeaderMap;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

/// Check account, primary privilege and current web family in the caller's
/// transaction. Distinguish missing permissions from a stale session only
/// on denial, avoiding a separate preflight on successful requests.
pub(super) async fn require(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
    privilege: &str,
    denied: fn(&HeaderMap) -> ApiError,
) -> Result<(), ApiError> {
    if authorize::lock_grant_language(db, actor, &[privilege])
        .await?
        .is_some()
    {
        return Ok(());
    }
    if !authorize::check_any_in(&mut **db, actor, &[privilege]).await? {
        return Err(authorize::missing_privileges(headers, &[privilege]));
    }
    Err(denied(headers))
}

/// The caller has already pinned the authenticated account and session
/// through its primary grant. Impersonation still needs a separate grant in
/// this role. A global manager cannot impersonate without it.
pub(super) async fn viewer_scope(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
) -> Result<Option<bool>, sqlx::Error> {
    let grants = authorize::lock_granted_codes_in(
        db,
        actor.user.id,
        actor.role_id,
        &["CHAT_IMPERSONATE", "AGENT_MANAGE_ALL"],
    )
    .await?;
    Ok(grants
        .contains("CHAT_IMPERSONATE")
        .then(|| grants.contains("AGENT_MANAGE_ALL")))
}

// Keep PostgreSQL serialization failures visible to the snapshot retry loop.
pub(super) async fn managed_room(
    db: &mut Transaction<'_, Postgres>,
    room: Uuid,
    actor: &Actor,
    agent: i32,
) -> Result<Option<(i32, bool)>, sqlx::Error> {
    let Some(global) = viewer_scope(db, actor).await? else {
        return Ok(None);
    };
    Ok(
        native_history::managed_viewer_room(db, room, agent, actor.user.id, global)
            .await?
            .map(|recipient| (recipient, global)),
    )
}
