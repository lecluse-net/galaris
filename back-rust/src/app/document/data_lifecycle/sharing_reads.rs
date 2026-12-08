//! Metadata-only sharing and owner projections for the Data compatibility API.

use super::*;
use crate::app::{
    agent::share_directory,
    share::{Collaborator, Kind, Policy, Principal, State},
};

#[derive(sqlx::FromRow)]
struct Context {
    share_id: Uuid,
    lock_version: i32,
    owner_agent_id: Option<i32>,
    owner_user_id: Option<i32>,
    can_manage: bool,
    can_write: bool,
    // None represents global Agent management, not an unrestricted human role.
    managed_agents: Option<Vec<i32>>,
}

impl Context {
    fn owner(&self) -> Option<Principal> {
        self.owner_agent_id
            .map(|id| (Kind::Agent, id))
            .or_else(|| self.owner_user_id.map(|id| (Kind::User, id)))
    }

    fn editable_sharing(&self) -> bool {
        self.can_manage && self.can_write
    }
}

async fn context(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    id: Uuid,
) -> Result<(Context, bool), ApiError> {
    let (all_agents, admin) = access_scope(tx, actor, false).await?;
    let context = sqlx::query_as(concat!(
        include_str!("../access.sql"),
        include_str!("authorized.sql"),
        "SELECT d.share_id,d.lock_version,d.owner_agent_id,d.owner_user_id,a.can_manage,a.can_write,
                CASE WHEN $5 THEN NULL ELSE
                    ARRAY(SELECT agent_id FROM candidates WHERE agent_id IS NOT NULL ORDER BY agent_id)
                END AS managed_agents
         FROM authorized_data a JOIN public.documents d ON d.id=a.id"
    ))
    .bind(id).bind(actor.user.id).bind(None::<i32>).bind(false)
    .bind(all_agents).bind(true).bind(admin)
    .fetch_optional(&mut **tx).await?.ok_or_else(unavailable)?;
    Ok((context, admin))
}

pub(crate) async fn sharing(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
) -> Result<State, ApiError> {
    let mut tx = transaction(state, actor, headers, false).await?;
    // Live resource authorization precedes the Share policy and catalogue
    // reads. A reader receives only the established policy, never options.
    let (context, _) = context(&mut tx, actor, id).await?;
    let policy = Policy::read(&mut tx, context.share_id, "document")
        .await?
        .ok_or_else(unavailable)?;
    let directory = share_directory::directory(&mut tx).await?;
    let output = policy.state(
        &directory,
        context.owner(),
        context.editable_sharing(),
        context.lock_version,
    );
    tx.commit().await?;
    Ok(output)
}

#[derive(Serialize)]
pub(crate) struct OwnerOptions {
    owner: Option<Collaborator>,
    options: Vec<Collaborator>,
    current_user_id: i32,
}

pub(crate) async fn owner_options(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
) -> Result<OwnerOptions, ApiError> {
    let mut tx = transaction(state, actor, headers, false).await?;
    let (context, admin) = context(&mut tx, actor, id).await?;
    let mut directory = share_directory::directory(&mut tx).await?;
    let existing = context.owner().and_then(|principal| {
        directory
            .iter()
            .position(|choice| (choice.kind, choice.id) == principal)
    });
    let owner = existing.map(|index| directory.remove(index));
    let current_user_id = actor.user.id;
    let options = if context.editable_sharing() {
        directory.extend(owner.iter().cloned());
        directory.retain(|entry| match entry.kind {
            Kind::User => entry.id == current_user_id || admin,
            Kind::Agent => context
                .managed_agents
                .as_ref()
                .is_none_or(|ids| ids.binary_search(&entry.id).is_ok()),
            Kind::Team => false,
        });
        directory
    } else {
        vec![]
    };
    tx.commit().await?;
    Ok(OwnerOptions {
        owner,
        options,
        current_user_id,
    })
}
