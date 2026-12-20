//! Metadata-only sharing and owner projections for the Data compatibility API.

use super::*;
use crate::app::{
    agent::share_directory,
    share::{Collaborator, Kind, Policy, Principal, State},
};

#[derive(sqlx::FromRow)]
pub(super) struct Context {
    pub share_id: Uuid,
    pub lock_version: i32,
    pub revision: i32,
    pub owner_agent_id: Option<i32>,
    pub owner_user_id: Option<i32>,
    pub manager: Option<i32>,
    pub can_manage: bool,
    pub can_write: bool,
    pub read_only: bool,
    pub deletion_protected: bool,
    // None represents global Agent management, not an unrestricted human role.
    managed_agents: Option<Vec<i32>>,
}

impl Context {
    pub(super) fn owner(&self) -> Option<Principal> {
        self.owner_agent_id
            .map(|id| (Kind::Agent, id))
            .or_else(|| self.owner_user_id.map(|id| (Kind::User, id)))
    }

    fn editable_sharing(&self) -> bool {
        self.can_manage && self.can_write
    }
}

pub(super) enum View {
    Sharing,
    OwnerOptions,
    Change,
}

pub(super) async fn context(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    id: Uuid,
    view: View,
) -> Result<(Context, access::Access), ApiError> {
    let rights = access::Access::managed(tx, actor, id, matches!(view, View::Change)).await?;
    let context = sqlx::query_as(concat!(
        include_str!("../access.sql"),
        include_str!("authorized.sql"),
        "SELECT d.share_id,d.lock_version,d.revision,d.owner_agent_id,d.owner_user_id,
                coalesce(d.owner_user_id,owner.user_id) AS manager,
                a.can_manage,a.can_write,d.read_only,d.deletion_protected,
                CASE WHEN $5 OR NOT $8 THEN NULL ELSE
                    ARRAY(SELECT agent_id FROM candidates WHERE agent_id IS NOT NULL ORDER BY agent_id)
                END AS managed_agents
         FROM authorized_data a JOIN public.documents d ON d.id=a.id
         LEFT JOIN public.agents owner ON owner.id=d.owner_agent_id AND owner.deleted_at IS NULL"
    ))
    .bind(id).bind(actor.user.id).bind(None::<i32>).bind(false)
    .bind(rights.global).bind(true).bind(rights.admin).bind(matches!(view, View::OwnerOptions))
    .fetch_optional(&mut **tx).await?.ok_or_else(unavailable)?;
    Ok((context, rights))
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
    let (context, _) = context(&mut tx, actor, id, View::Sharing).await?;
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
    let (context, rights) = context(&mut tx, actor, id, View::OwnerOptions).await?;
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
            Kind::User => entry.id == current_user_id || rights.admin,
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
