//! File resources expose only the acting agent's own address book. The
//! Contact tools can have a wider management delegation, which does not
//! authorize opening another agent's private file.
use super::resources;
use crate::app::{
    inference::contracts::InferenceError,
    services::native_capabilities::{ContactTool, contact_delegation},
};
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

async fn authorize(tx: &mut Tx<'_>, agent: i32, tool: ContactTool) -> Result<(), InferenceError> {
    contact_delegation(tx, agent, tool).await?;
    // The projected ETag includes identities and links loaded in separate
    // queries. Hold the read side of the edit, merge and forget lock.
    sqlx::query("SELECT pg_advisory_xact_lock_shared(38172,$1)")
        .bind(agent)
        .execute(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(())
}

pub(crate) async fn authorize_observation(
    tx: &mut Tx<'_>, agent: i32, ids: &[Uuid], listing: bool,
) -> Result<(), InferenceError> {
    authorize(tx, agent, if listing { ContactTool::List } else { ContactTool::Get }).await?;
    let cards = ids.iter().map(|&id| (id, agent)).collect();
    super::directory::visible_cards(tx, Some(&[agent]), &cards)
        .await.map_err(|_| InferenceError::Storage)?
        .then_some(()).ok_or(InferenceError::Forbidden)
}

pub(crate) async fn fetch(tx: &mut Tx<'_>, agent: i32, id: Uuid) -> Result<Value, InferenceError> {
    authorize(tx, agent, ContactTool::Get).await?;
    resources::read(tx, agent, id)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)
}

pub(crate) async fn matching(
    tx: &mut Tx<'_>,
    agent: i32,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>, InferenceError> {
    match authorize(tx, agent, ContactTool::List).await {
        // A root search may still have results from other Services.
        Err(InferenceError::Forbidden) => return Ok(Vec::new()),
        result => result?,
    }
    resources::list(tx, agent, query, limit, offset)
        .await
        .map_err(|_| InferenceError::Storage)
}
