//! Advance a personal Chat membership's cursor through the visible journal.

use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::native_history::{VISIBLE_MESSAGES, membership_for_read_marker};

pub(crate) enum ReadMarker {
    Acknowledged,
    RoomDenied,
    MessageNotFound,
}

pub(crate) async fn mark_read(
    db: &mut Transaction<'_, Postgres>,
    viewer: i32,
    room_id: Uuid,
    message_id: Option<Uuid>,
) -> Result<ReadMarker, sqlx::Error> {
    let Some(membership) = membership_for_read_marker(db, room_id, viewer).await? else {
        return Ok(ReadMarker::RoomDenied);
    };
    let anchor: Option<(Uuid, i64)> = sqlx::query_as(&format!(
        "SELECT message.id, message.journal_position FROM public.messenger_messages message
         WHERE {VISIBLE_MESSAGES} AND ($4::uuid IS NULL OR message.id = $4)
         ORDER BY message.journal_position DESC LIMIT 1 FOR SHARE OF message"
    ))
    .bind(membership.room_id)
    .bind(membership.connection_id)
    .bind(membership.service_id)
    .bind(message_id)
    .fetch_optional(&mut **db)
    .await?;
    let Some((id, position)) = anchor else {
        return Ok(if message_id.is_some() {
            ReadMarker::MessageNotFound
        } else {
            ReadMarker::Acknowledged
        });
    };
    // Both cursor fields advance as one value. A delayed or retried marker
    // acknowledges the existing cursor without moving it backwards.
    sqlx::query(
        "UPDATE public.messenger_room_users
         SET last_read_message_id = $3, read_through_position = $4
         WHERE room_id = $1 AND user_id = $2
           AND (read_through_position IS NULL OR read_through_position < $4)",
    )
    .bind(membership.room_id)
    .bind(membership.identity_id)
    .bind(id)
    .bind(position)
    .execute(&mut **db)
    .await?;
    Ok(ReadMarker::Acknowledged)
}
