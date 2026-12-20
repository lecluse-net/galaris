//! Identity changes run only after the caller has locked the Service and
//! owner. Settings, resource grants and typed events share that transaction.

use super::{
    administration::{conflict, missing},
    capabilities::lock_service_policy_write,
    management_read::{Metadata, managed_account},
    parameters::{MANAGEMENT_SCOPE, WORK_DELEGATION_SCOPE},
};
use crate::{
    app::{
        agent,
        services::management_read::{self as services, ConnectionConfiguration},
    },
    core::{events::Fact, http::ApiError, user::Actor},
};
use axum::http::HeaderMap;
use serde::Serialize;
use sqlx::PgConnection;

/// Always acquire the advisory policy lock before the Service row. Get the
/// configuration from the locked version, including changes made while waiting.
pub(super) async fn lock_configuration(
    db: &mut PgConnection,
    service: i32,
    headers: &HeaderMap,
) -> Result<ConnectionConfiguration, ApiError> {
    lock_service_policy_write(db, service).await?;
    services::lock_connection_configuration(db, service)
        .await?
        .ok_or_else(|| missing(headers))
}

pub(super) async fn lock_mutability(
    db: &mut PgConnection,
    service: i32,
    headers: &HeaderMap,
) -> Result<bool, ApiError> {
    lock_service_policy_write(db, service).await?;
    services::lock_mutability(db, service)
        .await?
        .ok_or_else(|| missing(headers))
}

/// Service policy, account identity and agent ownership are locked in that
/// order. A pre-lock observation never substitutes for the ownership check.
pub(super) async fn recheck(
    db: &mut PgConnection,
    id: i32,
    service: i32,
    actor: &Actor,
    global: bool,
    headers: &HeaderMap,
) -> Result<Metadata, ApiError> {
    let (service_id, agent_id, active) = sqlx::query_as::<_, (i32, i32, bool)>(
        "SELECT service_id,agent_id,active FROM public.connections
         WHERE id=$1 AND agent_id IS NOT NULL FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(|| missing(headers))?;
    if service_id != service {
        return Err(conflict("Connection changed concurrently"));
    }
    if !agent::lock_managed(db, agent_id, actor.user.id, global).await? {
        return Err(missing(headers));
    }
    Ok(Metadata {
        id,
        service_id,
        agent_id,
        active,
        managed: true,
    })
}

/// Personal owners must match after waiting for the Service update lock.
pub(super) async fn lock_personal(
    db: &mut PgConnection,
    id: i32,
    user: i32,
    service: i32,
    headers: &HeaderMap,
) -> Result<bool, ApiError> {
    sqlx::query_scalar(
        "SELECT active FROM public.connections WHERE id=$1 AND user_id=$2 AND service_id=$3 FOR UPDATE",
    )
    .bind(id)
    .bind(user)
    .bind(service)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| missing(headers))
}

/// Policies, removal and OAuth need no global or local configuration.
pub(super) async fn lock_account(
    db: &mut PgConnection,
    id: i32,
    actor: &Actor,
    global: bool,
    headers: &HeaderMap,
) -> Result<(Metadata, bool), ApiError> {
    let initial = managed_account(db, i64::from(id), actor.user.id, global)
        .await?
        .ok_or_else(|| missing(headers))?;
    let mutable = lock_mutability(db, initial.service_id, headers).await?;
    let account = recheck(db, id, initial.service_id, actor, global, headers).await?;
    Ok((account, mutable))
}

/// A move may require a second Service. Lock both configurations in ID order
/// and keep them separate for source and destination validation.
pub(super) async fn lock_settings(
    db: &mut PgConnection,
    id: i32,
    target: Option<i32>,
    actor: &Actor,
    global: bool,
    headers: &HeaderMap,
) -> Result<
    (
        Metadata,
        ConnectionConfiguration,
        Option<ConnectionConfiguration>,
    ),
    ApiError,
> {
    let current = managed_account(db, i64::from(id), actor.user.id, global)
        .await?
        .ok_or_else(|| missing(headers))?
        .service_id;
    let (source, destination) = match target {
        Some(next) if next < current => {
            let other = lock_configuration(db, next, headers).await?;
            (lock_configuration(db, current, headers).await?, Some(other))
        }
        Some(next) if next > current => {
            let source = lock_configuration(db, current, headers).await?;
            (source, Some(lock_configuration(db, next, headers).await?))
        }
        _ => (lock_configuration(db, current, headers).await?, None),
    };
    let account = recheck(db, id, current, actor, global, headers).await?;
    Ok((account, source, destination))
}

pub(super) enum Owner {
    Agent(i32),
    User(i32),
}

impl Owner {
    fn ids(&self) -> (Option<i32>, Option<i32>) {
        match *self {
            Self::Agent(agent) => (Some(agent), None),
            Self::User(user) => (None, Some(user)),
        }
    }

    /// Only non-Mail agent accounts are singletons. The existence guard
    /// also covers older accounts which do not yet carry a singleton key.
    pub(super) async fn create(
        self,
        db: &mut PgConnection,
        service: i32,
        active: bool,
        config: &ConnectionConfiguration,
    ) -> Result<i32, ApiError> {
        let (agent, user) = self.ids();
        let singleton = (agent.is_some() && config.mail.is_null()).then_some(0_i32);
        sqlx::query_scalar(
            "INSERT INTO public.connections(service_id,agent_id,user_id,active,singleton_key)
             SELECT $1,$2,$3,$4,$5 WHERE $5::int IS NULL OR NOT EXISTS(
                SELECT FROM public.connections WHERE service_id=$1 AND agent_id=$2)
             RETURNING id",
        )
        .bind(service)
        .bind(agent)
        .bind(user)
        .bind(active)
        .bind(singleton)
        .fetch_optional(db)
        .await?
        .ok_or_else(duplicate)
    }

    /// A failed provider-resource foreign key must roll back removal of
    /// the account's shares as well. A share belongs to one personal account.
    pub(super) async fn remove(self, db: &mut PgConnection, id: i32) -> Result<(), ApiError> {
        let (agent, user) = self.ids();
        if user.is_some() {
            sqlx::query(
                "DELETE FROM public.share_configs sc USING public.connection_resource_shares r
                 WHERE sc.id=r.share_id AND r.connection_id=$1",
            )
            .bind(id)
            .execute(&mut *db)
            .await?;
        }
        sqlx::query("DELETE FROM public.connections WHERE id=$1 AND (agent_id=$2 OR user_id=$3)")
            .bind(id)
            .bind(agent)
            .bind(user)
            .execute(db)
            .await
            .map_err(|error| {
                if error
                    .as_database_error()
                    .is_some_and(|e| e.is_foreign_key_violation())
                {
                    conflict("The connection is used by existing resources")
                } else {
                    ApiError::from(error)
                }
            })?;
        Ok(())
    }
}

fn duplicate() -> ApiError {
    conflict("A connection already exists for this agent and Service")
}

#[derive(Serialize)]
pub(super) struct Identity {
    pub(super) id: i32,
    pub(super) service_id: i32,
    pub(super) agent_id: i32,
    pub(super) active: bool,
}

impl From<Metadata> for Identity {
    fn from(row: Metadata) -> Self {
        Self {
            id: row.id,
            service_id: row.service_id,
            agent_id: row.agent_id,
            active: row.active,
        }
    }
}

impl Identity {
    pub(super) fn moved_from(&self, before: &Metadata) -> bool {
        self.service_id != before.service_id || self.agent_id != before.agent_id
    }

    /// A change of agent or Service can carry a delegation to a different
    /// principal. Recheck that specific authority before applying the move.
    pub(super) async fn apply(
        &self,
        db: &mut PgConnection,
        before: &Metadata,
        config: &ConnectionConfiguration,
        authorize_delegation: impl FnOnce() -> Result<(), ApiError>,
    ) -> Result<(), ApiError> {
        if self.moved_from(before) {
            let (delegated, occupied) = sqlx::query_as::<_, (bool, bool)>(
                "SELECT EXISTS(SELECT FROM public.connection_params
                    WHERE connection_id=$1 AND param_name=ANY($2)),
                   $5 AND EXISTS(SELECT FROM public.connections
                    WHERE service_id=$3 AND agent_id=$4 AND id<>$1)",
            )
            .bind(self.id)
            .bind([MANAGEMENT_SCOPE, WORK_DELEGATION_SCOPE].as_slice())
            .bind(self.service_id)
            .bind(self.agent_id)
            .bind(config.mail.is_null())
            .fetch_one(&mut *db)
            .await?;
            if delegated {
                authorize_delegation()?;
            }
            if occupied {
                return Err(duplicate());
            }
        } else if self.active == before.active {
            return Ok(());
        }
        sqlx::query(
            "UPDATE public.connections SET service_id=$2,agent_id=$3,active=$4,singleton_key=$5
             WHERE id=$1",
        )
        .bind(self.id)
        .bind(self.service_id)
        .bind(self.agent_id)
        .bind(self.active)
        .bind(config.mail.is_null().then_some(0_i32))
        .execute(db)
        .await?;
        Ok(())
    }
}

/// Changing the endpoint of a shared account could transfer grants to a
/// different remote resource. Check this only for an effective change.
pub(super) async fn update_personal(
    db: &mut PgConnection,
    id: i32,
    before: bool,
    active: Option<bool>,
    changed: bool,
) -> Result<Vec<Fact>, ApiError> {
    let mut facts = Vec::new();
    if changed {
        let shared = sqlx::query(
            "SELECT FROM public.connection_resource_shares r JOIN public.share_configs sc ON sc.id=r.share_id
             WHERE r.connection_id=$1 AND (sc.global_access>0 OR sc.group_access>0
                OR EXISTS (SELECT FROM public.share_grants g WHERE g.share_id=r.share_id)) LIMIT 1",
        )
        .bind(id)
        .fetch_optional(&mut *db)
        .await?;
        if shared.is_some() {
            return Err(conflict(
                "Revoke resource shares before changing the account",
            ));
        }
        facts.push(Fact::ConnectionParametersUpdated);
    }
    if let Some(active) = active.filter(|active| *active != before) {
        sqlx::query("UPDATE public.connections SET active=$2 WHERE id=$1")
            .bind(id)
            .bind(active)
            .execute(db)
            .await?;
        facts.push(if active {
            Fact::ConnectionEnabled
        } else {
            Fact::ConnectionDisabled
        });
    }
    if !facts.is_empty() {
        facts.push(Fact::ConnectionUpdated);
    }
    Ok(facts)
}
