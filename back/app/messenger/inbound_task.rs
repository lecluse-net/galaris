//! Durable Task lineage from the canonical inbound Messenger journal.

use galaris_database::{Error, Postgres, Transaction, query_scalar};

/// A soft-deleted Task is still proof of admission. For a new acknowledgement,
/// the caller supplies the exact provider ID and owning agent.
pub async fn exists(
    tx: &mut Transaction<'_, Postgres>,
    platform: &str,
    connection: i32,
    room_ref: &str,
    provider_id: Option<&str>,
    owner: Option<i32>,
) -> Result<bool, Error> {
    query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.messenger_messages m
         JOIN public.tasks t ON t.messenger_message_id = m.id
         WHERE m.direction = 'inbound' AND m.platform = $1 AND m.connection_id = $2
           AND m.room_id = $3 AND ($4::text IS NULL OR m.remote_message_id = $4)
           AND ($5::int IS NULL OR t.agent_id = $5))",
    )
    .bind(platform)
    .bind(connection)
    .bind(room_ref)
    .bind(provider_id)
    .bind(owner)
    .fetch_one(&mut **tx)
    .await
}
