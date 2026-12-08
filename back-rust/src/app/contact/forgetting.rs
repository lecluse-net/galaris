//! Contact-owned cancellation and reference effects, composed with Memory's
//! authorized transactional port. No HTTP deletion or storage worker is wired.

use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::memory::{ContactForgetError, ContactForgetOutcome, forget_contact_memories},
    core::user::Actor,
};

use super::{discovery, reference};

pub(crate) async fn forget_in(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    contact: Uuid,
) -> Result<ContactForgetOutcome<reference::ReferenceCounts>, ContactForgetError> {
    forget_contact_memories(tx, actor, contact, async |db, owner, id| {
        discovery::cancel_for_forgotten_contact(db, owner, id).await?;
        reference::replace_links(db, id, None).await
    })
    .await
}

#[cfg(test)]
mod tests;
