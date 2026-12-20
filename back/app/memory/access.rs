//! Memory permissions live for one transaction. Reopening after a provider
//! call always rechecks identity, grants and the requested agent.
use axum::http::{HeaderMap, StatusCode};
use sqlx::{Postgres, Transaction};

use super::privileges::READ;
use crate::{
    app::agent,
    core::{
        authorize,
        http::{ApiError, localized},
        user::Actor,
    },
};

pub(super) const MAIL: &[&str] = &["MAIL_ACCESS", "MAIL_EDIT"];
type Tx<'a> = Transaction<'a, Postgres>;

pub(super) struct Access {
    user: i32,
    pub(super) global: bool,
    pub(super) mail: bool,
    pub(super) process_admin: bool,
}

impl Access {
    /// Optional scopes can only narrow or extend an already authorized action.
    pub(super) async fn lock(
        db: &mut Tx<'_>,
        actor: &Actor,
        required: &[&str],
        optional: &[&str],
    ) -> Result<Option<Self>, sqlx::Error> {
        let mut codes = required.to_vec();
        codes.push("AGENT_MANAGE_ALL");
        codes.extend_from_slice(optional);
        let user = actor.user.id;
        let grants = authorize::lock_granted_codes_in(db, user, actor.role_id, &codes).await?;
        if !required.iter().any(|code| grants.contains(*code)) {
            return Ok(None);
        }
        Ok(Some(Self {
            user,
            global: grants.contains("AGENT_MANAGE_ALL"),
            mail: MAIL.iter().any(|code| grants.contains(*code)),
            process_admin: grants.contains("PROCESS_ADMIN"),
        }))
    }

    pub(super) async fn require_agent(
        &self,
        db: &mut Tx<'_>,
        id: i32,
        headers: &HeaderMap,
    ) -> Result<(), ApiError> {
        if !agent::lock_managed(db, id, self.user, self.global).await? {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                localized(
                    headers,
                    ["Agent not found.", "Agent introuvable.", "未找到智能体。"],
                ),
            ));
        }
        Ok(())
    }
}

pub(super) async fn require_read(
    db: &mut Tx<'_>,
    actor: &Actor,
    headers: &HeaderMap,
    optional: &[&str],
) -> Result<Access, ApiError> {
    Access::lock(db, actor, READ, optional)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::FORBIDDEN,
                localized(
                    headers,
                    [
                        "Memory access denied.",
                        "Accès à la mémoire refusé.",
                        "无权访问记忆。",
                    ],
                ),
            )
        })
}

/// An explicit agent always narrows access even for a global manager.
/// For creations serialize the duplicate check against this agent.
pub(super) async fn authorize_agent(
    db: &mut Tx<'_>,
    actor: &Actor,
    id: Option<i32>,
    required: &[&str],
    serialize_creates: bool,
) -> Result<Access, ApiError> {
    let forbidden = || ApiError::new(StatusCode::FORBIDDEN, "Memory access denied.");
    let optional = if serialize_creates { MAIL } else { &[] };
    let access = Access::lock(db, actor, required, optional)
        .await?
        .ok_or_else(forbidden)?;
    let Some(id) = id else {
        return access.global.then_some(access).ok_or_else(forbidden);
    };
    if id <= 0 {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Memory agent.",
        ));
    }
    let visible = if serialize_creates {
        agent::lock_managed_for_update(db, id, access.user, access.global).await?
    } else {
        agent::lock_managed(db, id, access.user, access.global).await?
    };
    visible
        .then_some(access)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Agent not found."))
}
