//! Withdraw pending Chat prompts whose authorization has disappeared.
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

pub(crate) async fn withdraw(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    request: Uuid,
) -> Result<(), sqlx::Error> {
    let prompts = sqlx::query_as::<_, (Option<String>, Option<String>)>(
        "UPDATE public.messenger_interactions SET expires_at=clock_timestamp()
         WHERE agent_id=$1 AND kind='tool_action_authorization' AND metadata->>'idempotency_key'=$2
           AND status='PENDING' AND (expires_at IS NULL OR expires_at>clock_timestamp())
         RETURNING room_id,prompt_message_id",
    )
    .bind(agent)
    .bind(format!("authorization:{request}"))
    .fetch_all(&mut **db)
    .await?;
    for (room, message) in prompts {
        if let (Some(room), Some(message)) = (room, message)
            && let Ok(room) = Uuid::parse_str(&room)
            && !message.is_empty()
        {
            super::notify_chat_message(db, room, &message, false).await?;
        }
    }
    Ok(())
}
