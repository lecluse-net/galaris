//! Clone a bounded selection of canonical text messages into a new native room.

use std::collections::HashMap;

use sqlx::{Postgres, Transaction, types::Json};
use uuid::Uuid;

use super::{
    native_history::VISIBLE_MESSAGES,
    native_input::Target,
    native_room::{self, DirectRoom},
};

/// A textual fork never drops content or duplicates a room-scoped file grant.
/// Consumers use the same test to advertise forkable points in the journal.
pub(crate) const NON_TEXT_CONTENT: &str = "message.attachments IS DISTINCT FROM '[]'::jsonb
    OR coalesce(message.metadata->'resource_uris', '[]'::jsonb) <> '[]'::jsonb
    OR EXISTS (SELECT FROM public.messenger_message_files a WHERE a.message_id = message.id)";

const EXPECTED_SENDERS: &str = "((message.direction = 'inbound' AND message.status = 'admitted'
          AND message.sender_messenger_user_id = $5)
         OR (message.direction = 'outbound' AND message.status IN ('accepted','sent')
             AND message.sender_messenger_user_id = $6))";

type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) struct Fork {
    pub room_id: Uuid,
    pub messages: HashMap<Uuid, Uuid>,
}

#[derive(Debug)]
pub(crate) enum ForkError {
    HistoryUnavailable,
    Storage(sqlx::Error),
}

impl From<sqlx::Error> for ForkError {
    fn from(error: sqlx::Error) -> Self {
        Self::Storage(error)
    }
}

/// The caller supplies the currently authorized and locked source room.
pub(crate) async fn fork_text(
    db: &mut Tx<'_>,
    source: &Target,
    selected: &[Uuid],
) -> Result<Fork, ForkError> {
    if selected.is_empty() || selected.len() > 100 {
        return Err(ForkError::HistoryUnavailable);
    }
    let rows = sqlx::query_scalar::<_, Uuid>(&format!(
        "SELECT message.id FROM public.messenger_messages message
         WHERE {VISIBLE_MESSAGES} AND message.id = ANY($4)
           AND NOT ({NON_TEXT_CONTENT}) AND {EXPECTED_SENDERS}
         ORDER BY message.journal_position FOR SHARE"
    ))
    .bind(source.room_id)
    .bind(source.connection_id)
    .bind(source.service_id)
    .bind(selected)
    .bind(source.sender_id)
    .bind(source.agent_identity)
    .fetch_all(&mut **db)
    .await?;
    if rows.len() != selected.len() {
        return Err(ForkError::HistoryUnavailable);
    }
    let messages: HashMap<_, _> = rows.into_iter().map(|id| (id, Uuid::new_v4())).collect();
    let (room_id, locator) = create_room(db, source).await?;
    // Store copies directly in the canonical journal. No ingress, delivery or
    // unread hooks run for copied messages.
    let count = sqlx::query(
        "WITH selected AS (
             SELECT message.*, ($3::jsonb->>message.id::text)::uuid AS new_id
             FROM public.messenger_messages message
             WHERE message.messenger_room_id = $1 AND message.id = ANY($2)
         )
         INSERT INTO public.messenger_messages (
             id, connection_id, service_id, platform, remote_message_id,
             direction, messenger_room_id, room_id, messenger_user_id, sender_messenger_user_id,
             user_id, requester_user_id, text, status, topic_id, contact_memory_item_id,
             reply_to, counts_as_unread, created_at, metadata
         )
         SELECT message.new_id, message.connection_id, message.service_id, 'internal', message.new_id::text,
                message.direction, $4, $5, message.messenger_user_id, message.sender_messenger_user_id,
                message.user_id, message.requester_user_id, message.text, message.status,
                message.topic_id, message.contact_memory_item_id, anchor.new_id::text, false,
                message.created_at, '{\"resource_uris\":[]}'::jsonb
         FROM selected message LEFT JOIN LATERAL (
             SELECT anchor.new_id FROM selected anchor WHERE anchor.remote_message_id = message.reply_to
             ORDER BY anchor.journal_position DESC LIMIT 1
         ) anchor ON true
         ORDER BY message.journal_position",
    )
    .bind(source.room_id)
    .bind(selected)
    .bind(Json(&messages))
    .bind(room_id)
    .bind(locator)
    .execute(&mut **db)
    .await?
    .rows_affected();
    if count != selected.len() as u64 {
        return Err(ForkError::HistoryUnavailable);
    }
    Ok(Fork { room_id, messages })
}

async fn create_room(db: &mut Tx<'_>, source: &Target) -> Result<(Uuid, String), sqlx::Error> {
    let label: String = sqlx::query_scalar(
        "SELECT coalesce(nullif(btrim(r.label), ''),
                         nullif(btrim(concat_ws(' ', a.first_name,a.last_name)), ''), a.code)
         FROM public.messenger_rooms r JOIN public.agents a ON a.id = $2 WHERE r.id = $1",
    )
    .bind(source.room_id)
    .bind(source.agent_id)
    .fetch_one(&mut **db)
    .await?;
    native_room::insert(
        db,
        DirectRoom {
            connection_id: source.connection_id,
            agent_id: source.agent_id,
            requester: source.requester,
            agent_identity: source.agent_identity,
            owner_identity: source.sender_id,
            label: &label,
            topic_id: None,
            show_last_message: true,
        },
    )
    .await
}
