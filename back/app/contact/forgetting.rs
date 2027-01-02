//! Contact-owned cancellation and reference effects, composed with Memory's
//! authorized transactional port.

use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::contact::memory_port::{ContactForgetError, Endpoint, Forget},
    core::user::Actor,
};

use super::{discovery, reference};

pub(crate) async fn forget_in(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    contact: Uuid,
) -> Result<<Endpoint as Forget>::Outcome<reference::ReferenceCounts>, ContactForgetError> {
    Endpoint::forget(tx, actor, contact, async |db, owner, id| {
        discovery::cancel_for_forgotten_contact(db, owner, id).await?;
        reference::replace_links(db, id, None).await
    })
    .await
}

#[cfg(test)]
#[path = "tests/forgetting/mod.rs"]
mod tests;
