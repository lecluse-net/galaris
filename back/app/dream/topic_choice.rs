//! Owner evidence for a proposed Message Topic. Reject is a no-op in Dream;
//! Messenger owns the answer journal and the terminal choice transition.

use galaris_database::{Error, PgConnection, Row, query};
use serde_json::Value;

/// A Chat Choice is not allowed to assert topic provenance itself. Bind it
/// to the owner's prepared receipt, the proposal as delivered, and the same
/// authorized human input the prompt replies to. This proof survives resolve
/// because refusal does not consume, assign, or mutate the prepared Topic.
pub async fn proves_message_proposal(
    db: &mut PgConnection,
    room: &str,
    choice: &str,
    agent: i32,
    requester: i32,
) -> Result<bool, Error> {
    Ok(message_proposal(db, room, choice, agent, requester, false)
        .await?
        .is_some())
}

pub struct MessageProposal {
    pub source: String,
    pub room: String,
    pub connection: i32,
    pub service: i32,
    pub requester: i32,
    pub topic: Option<String>,
    pub pinned_topic: Option<String>,
    pub overridden: bool,
    pub contact: Option<String>,
    pub prepared: Value,
}

/// Caller owns the Room and Choice locks. An approval uses the same witness
/// as rejection, but locks the source before applying a Topic to it.
pub async fn lock_message_proposal(
    db: &mut PgConnection,
    room: &str,
    choice: &str,
    agent: i32,
    requester: i32,
) -> Result<Option<MessageProposal>, Error> {
    message_proposal(db, room, choice, agent, requester, true).await
}

async fn message_proposal(
    db: &mut PgConnection,
    room: &str,
    choice: &str,
    agent: i32,
    requester: i32,
    lock: bool,
) -> Result<Option<MessageProposal>, Error> {
    let sql = format!(
        "SELECT source.id::text AS source, room.id::text AS room,c.id AS connection, service.id AS service,
                source.topic_id::text AS topic, room.topic_id::text AS pinned_topic, source.topic_overridden,
                source.contact_memory_item_id::text AS contact,receipt.prepared_payload AS prepared
           FROM public.messenger_interactions i
          JOIN public.messenger_rooms room ON room.id=$1::text::uuid AND i.room_id=room.id::text
                AND room.connection_id=i.connection_id AND room.deleted_at IS NULL
          JOIN public.connections c ON c.id=room.connection_id AND c.agent_id=i.agent_id AND c.service_id=i.service_id
          JOIN public.services service ON service.id=c.service_id AND service.code='chat'
          JOIN public.messenger_messages source ON source.id::text=i.metadata->>'subject_id'
                AND source.messenger_room_id=room.id AND source.connection_id=c.id AND source.service_id=service.id
                AND source.direction='inbound' AND source.platform='internal' AND source.status='admitted'
                AND source.requester_user_id=$4 AND source.user_id=i.user_id AND source.deleted_at IS NULL
          JOIN public.messenger_users human ON human.id=source.sender_messenger_user_id AND human.service_id=service.id
                AND human.external_id=i.user_id AND human.galaris_user_id=$4 AND NOT human.is_ai
                AND human.deleted_at IS NULL
          JOIN public.messenger_messages prompt ON prompt.id::text=i.prompt_message_id
                AND prompt.messenger_room_id=room.id AND prompt.connection_id=c.id AND prompt.service_id=service.id
                AND prompt.direction='outbound' AND prompt.platform='internal' AND prompt.status IN ('accepted','sent')
                AND prompt.reply_to=source.remote_message_id AND prompt.deleted_at IS NULL
          JOIN public.dream_receipts receipt ON receipt.mechanism_key='topic.classify_message'
                AND receipt.subject_kind='message' AND receipt.subject_id=source.id::text
                AND i.metadata->>'idempotency_key'='topic-approval:'||receipt.id::text
                AND receipt.status='success' AND receipt.result_count=1
                AND receipt.prepared_payload=i.metadata->'topic_payload'
          WHERE i.id=$2::text::uuid AND i.agent_id=$3 AND i.kind='topic_creation_approval'
             AND i.user_id='user:'||$4::int::text AND NOT i.free_text
             AND i.metadata->>'subject_kind'='message'
             AND i.metadata->'interpretation_required'='false'::jsonb
             AND receipt.prepared_payload->>'creation_mode'='propose'
             AND receipt.prepared_payload#>>'{{decision,action}}'='create'
             AND jsonb_typeof(receipt.prepared_payload#>'{{decision,topic_id}}')='string'
             AND i.options @> '[{{\"id\":\"create\"}},{{\"id\":\"reject\"}}]'::jsonb {}",
        if lock { "FOR NO KEY UPDATE OF source" } else { "" },
    );
    let row = query(&sql)
        .bind(room)
        .bind(choice)
        .bind(agent)
        .bind(requester)
        .fetch_optional(db)
        .await?;
    row.map(|row| {
        Ok(MessageProposal {
            source: row.try_get("source")?,
            room: row.try_get("room")?,
            connection: row.try_get("connection")?,
            service: row.try_get("service")?,
            requester,
            topic: row.try_get("topic")?,
            pinned_topic: row.try_get("pinned_topic")?,
            overridden: row.try_get("topic_overridden")?,
            contact: row.try_get("contact")?,
            prepared: row.try_get("prepared")?,
        })
    })
    .transpose()
}
