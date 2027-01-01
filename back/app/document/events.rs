//! PostgreSQL delivers these references after commit, including changes made
//! by another server. Subscribers must recheck access before reading content.
use crate::core::{events::{Events, Reply, Request}, websocket};
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use std::sync::{Arc, LazyLock};
use uuid::Uuid;

pub(crate) use crate::app::signals::{
    DOCUMENT_CREATED as CREATED, DOCUMENT_UPDATED as UPDATED,
    DOCUMENT_DELETED as DELETED, DOCUMENT_INVALIDATED as INVALIDATED,
};
pub(super) const LIFECYCLE: &str = "document_event";
pub(crate) const SHARING_CHANGED: &str = "document.sharing_changed";
pub(crate) const FOLDER_SHARING_CHANGED: &str = "document.folder_sharing_changed";
pub(crate) const OWNER_CHANGED: &str = "document.owner_changed";

pub(crate) struct Change {
    pub(crate) pool: PgPool,
    pub(crate) id: Uuid,
}

pub(crate) static CHANGES: LazyLock<Events<Change>> = LazyLock::new(Events::default);

pub(super) async fn publish(
    db: &mut PgConnection,
    name: &'static str,
    ids: &[Uuid],
) -> Result<(), sqlx::Error> {
    if ids.is_empty() {
        return Ok(());
    }
    // A quoted UUID plus its comma occupies 39 bytes in a JSON array.
    let capacity = (websocket::MAX_NOTICE_BYTES - 2) / 39;
    let payloads = ids.chunks(capacity)
        .map(serde_json::to_string)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
    sqlx::query("SELECT pg_notify($1,payload) FROM unnest($2::text[]) AS batch(payload)")
        .bind(name)
        .bind(payloads)
        .execute(db)
        .await?;
    Ok(())
}

// Dedicated channels never enter the client-facing WebSocket stream.
pub(crate) fn channels(pool: &PgPool) -> Vec<websocket::Wakeup> {
    [UPDATED, SHARING_CHANGED, FOLDER_SHARING_CHANGED, OWNER_CHANGED]
        .into_iter()
        .map(|name| {
            let pool = pool.clone();
            websocket::Wakeup::Channel(name, Arc::new(move |payload| {
                if let Some(ids) = payload.and_then(|s| serde_json::from_str::<Vec<Uuid>>(s).ok()) {
                    for id in ids {
                        CHANGES.emit(name, &Change { pool: pool.clone(), id });
                    }
                }
            }))
        })
        .collect()
}

pub(crate) fn observe(pool: &PgPool, event: Option<(&str, &Value)>) {
    if let Some((name @ (CREATED | UPDATED | DELETED), data)) = event
        && let Some(id) = data["id"].as_str().and_then(|v| Uuid::parse_str(v).ok())
    {
        // The dataset API wraps creation and deletion in a legacy update.
        let kind = match (name, data[LIFECYCLE].as_str()) {
            (UPDATED, Some(CREATED)) => CREATED,
            (UPDATED, Some(DELETED)) => DELETED,
            _ => name,
        };
        CHANGES.emit(kind, &Change { pool: pool.clone(), id });
    }
}

// Existing local edits await their projections once on the originating server.
// A failed observer cannot undo an already committed edit.
type Update<'a> = (&'a PgPool, &'a [Uuid], i32);
pub(crate) static COMMITTED: Request<for<'a> fn(Update<'a>) -> Reply<'a, ()>> =
    Request::new("document.edits_committed");

pub(crate) async fn after_document_updates(pool: &PgPool, ids: &[Uuid], user: i32) {
    #[cfg(test)]
    crate::bind_domain_adapters();
    if let Err(error) = COMMITTED.emit((pool, ids, user)).await {
        tracing::warn!(%error, "Document observer unavailable");
    }
}

#[cfg(test)]
#[path = "tests/events/mod.rs"]
mod tests;
