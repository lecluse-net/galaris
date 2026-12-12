//! Candidate owners are scoped independently from the wider grant directory.

use std::collections::BTreeSet;

use axum::extract::{Query, rejection::QueryRejection};
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};

use super::*;
use crate::app::share::Collaborator;

#[derive(Deserialize)]
pub(super) struct Preview {
    agent_id: i32,
    owner: Option<Kind>,
    owner_id: Option<i32>,
}

#[derive(Serialize)]
pub(super) struct Owner {
    #[serde(flatten)]
    collaborator: Collaborator,
    is_current_user: bool,
}

struct Scope {
    user_id: i32,
    admin: bool,
    agents: Option<BTreeSet<i32>>,
}

impl Scope {
    async fn read(
        state: &AppState,
        actor: &Actor,
        headers: &HeaderMap,
    ) -> Result<(Self, Transaction<'static, Postgres>), ApiError> {
        let mut tx = state
            .pool
            .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .await?;
        if !authorize::check_any_in(&mut *tx, actor, WRITE).await? {
            return Err(authorize::missing_privileges(headers, WRITE));
        }
        let admin = authorize::check_any_in(&mut *tx, actor, &["PROCESS_ADMIN"]).await?;
        let agents = if authorize::check_any_in(&mut *tx, actor, &["AGENT_MANAGE_ALL"]).await? {
            None
        } else {
            let ids = sqlx::query_scalar(
                "SELECT id FROM public.agents WHERE user_id=$1 AND deleted_at IS NULL",
            )
            .bind(actor.user.id)
            .fetch_all(&mut *tx)
            .await?;
            Some(ids.into_iter().collect())
        };
        Ok((
            Self {
                user_id: actor.user.id,
                admin,
                agents,
            },
            tx,
        ))
    }

    fn manages(&self, id: i32) -> bool {
        self.agents.as_ref().is_none_or(|ids| ids.contains(&id))
    }

    fn require_agent(&self, id: i32) -> Result<(), ApiError> {
        if self.manages(id) {
            return Ok(());
        }
        Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Agent not found in the current management scope.",
        ))
    }

    fn allows(&self, entry: &Collaborator) -> bool {
        match entry.kind {
            Kind::User => entry.id == self.user_id || self.admin,
            Kind::Agent => self.manages(entry.id),
            Kind::Team => false,
        }
    }
}

pub(super) async fn owners(
    AxumState(state): AxumState<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<Owner>>, ApiError> {
    let (scope, mut tx) = Scope::read(&state, &actor, &headers).await?;
    let directory = directory(&mut tx).await?;
    tx.commit().await?;
    let mut owners: Vec<_> = directory
        .into_iter()
        .filter(|entry| scope.allows(entry))
        .map(|collaborator| Owner {
            is_current_user: collaborator.kind == Kind::User && collaborator.id == scope.user_id,
            collaborator,
        })
        .collect();
    owners.sort_by_key(|owner| !owner.is_current_user);
    Ok(Json(owners))
}

pub(super) async fn preview(
    AxumState(state): AxumState<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Preview>, QueryRejection>,
) -> Result<Json<State>, ApiError> {
    let (scope, mut tx) = Scope::read(&state, &actor, &headers).await?;
    let Query(query) = query.map_err(|_| invalid("Invalid sharing options"))?;
    let kind = query.owner.unwrap_or(Kind::User);
    if query.agent_id <= 0 || query.owner_id.is_some_and(|id| id <= 0) || kind == Kind::Team {
        return Err(invalid("Invalid sharing options"));
    }
    scope.require_agent(query.agent_id)?;
    let owner = if kind == Kind::Agent {
        let id = query.owner_id.unwrap_or(query.agent_id);
        scope.require_agent(id)?;
        (Kind::Agent, id)
    } else {
        (Kind::User, query.owner_id.unwrap_or(scope.user_id))
    };
    let directory = directory(&mut tx).await?;
    if kind == Kind::User
        && owner.1 != scope.user_id
        && !directory
            .iter()
            .any(|entry| (entry.kind, entry.id) == owner && scope.allows(entry))
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Process owner is outside the current management scope",
        ));
    }
    tx.commit().await?;
    Ok(Json(State::preview(&directory, owner)))
}
