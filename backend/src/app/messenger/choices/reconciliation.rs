//! Project only committed domain decisions. Never submit the choice again:
//! the caller may already have resumed the operation or recorded its receipt.
use super::{Tx, Uuid};

pub(crate) async fn sync_authorizations(
    tx: &mut Tx<'_>,
    request: Option<Uuid>,
) -> Result<(), sqlx::Error> {
    let prompts =
        sqlx::query_as::<_, (Option<String>, Option<String>)>(include_str!("reconciliation.sql"))
            .bind(request)
            .fetch_all(&mut **tx)
            .await?;
    for (room, message) in prompts {
        if let (Some(room), Some(message)) = (room, message)
            && let Ok(room) = Uuid::parse_str(&room)
            && !message.is_empty()
        {
            super::super::notify_chat_message(tx, room, &message, false).await?;
        }
    }
    Ok(())
}
