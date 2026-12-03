//! A commit-bound hint for an existing round and exact canonical message.

use galaris_database::{Error, PgConnection, Postgres, Transaction, query, query_scalar};

// Keep in sync with the standalone Socket transport's subscription.
const CHANNEL: &str = "galaris_chat_commit";

pub async fn notify_message(
    tx: &mut Transaction<'_, Postgres>,
    room: &str,
    round: &str,
    message: &str,
    published: bool,
) -> Result<(), Error> {
    let stage = if published { "output" } else { "input" };
    query("SELECT pg_catalog.pg_notify($1,$2)")
        .bind(CHANNEL)
        .bind(format!("{stage}:{room}:{round}:{message}"))
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// NOTIFY carries no authority. Confirm the real input or terminal output
/// against the committed round before a consumer can project the message.
pub async fn linked_message(
    db: &mut PgConnection,
    room: &str,
    round: &str,
    message: &str,
    published: bool,
) -> Result<bool, Error> {
    let role = if published { "output" } else { "input" };
    query_scalar(
        "SELECT EXISTS (
           SELECT 1 FROM public.conversation_rounds r
           JOIN public.conversation_round_messages l ON l.round_id=r.id
           WHERE r.room_id=$1::text::uuid AND r.id=$2::text::uuid AND r.voice_session_id IS NULL
             AND r.driver_code='internal' AND l.message_id=$3::text::uuid AND l.role=$4
             AND (NOT $5 OR (r.status='SUCCEEDED' AND r.delivery_state='DELIVERED'
                AND EXISTS (SELECT 1 FROM public.llm_calls c
                    WHERE c.conversation_round_id=r.id AND c.status='completed')))
         )",
    )
    .bind(room)
    .bind(round)
    .bind(message)
    .bind(role)
    .bind(published)
    .fetch_one(db)
    .await
}
