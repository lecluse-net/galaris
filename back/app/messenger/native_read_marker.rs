//! Advance a personal Chat membership's cursor through the visible journal.

use serde_json::json;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::native_history::{VISIBLE_MESSAGES, membership_for_update};
use super::native_preferences::external_membership;
use crate::core::websocket::notify;

pub(crate) enum ReadMarker {
    Acknowledged,
    RoomDenied,
    MessageNotFound,
}

pub(crate) async fn mark_read(
    db: &mut Transaction<'_, Postgres>,
    viewer: i32,
    role: Option<i32>,
    room_id: Uuid,
    message_id: Option<Uuid>,
) -> Result<ReadMarker, sqlx::Error> {
    let (identity, external, anchor) = if let Some(member) =
        membership_for_update(db, room_id, viewer).await?
    {
        let anchor = sqlx::query_as::<_, (Uuid, i64)>(sqlx::AssertSqlSafe(format!(
            "SELECT message.id, message.journal_position FROM public.messenger_messages message
             WHERE {VISIBLE_MESSAGES} AND ($4::uuid IS NULL OR message.id = $4)
             ORDER BY message.journal_position DESC LIMIT 1 FOR SHARE OF message"
        )))
        .bind(room_id)
        .bind(member.connection_id)
        .bind(member.service_id)
        .bind(message_id)
        .fetch_optional(&mut **db)
        .await?;
        (member.identity_id, false, anchor)
    } else if let Some((identity, _)) = external_membership(db, room_id, viewer, true).await? {
        let anchor = sqlx::query_as::<_, (Uuid, i64)>(
            "SELECT m.id, m.journal_position FROM public.messenger_messages m
             JOIN public.messenger_rooms r ON r.id=m.messenger_room_id
             JOIN public.connections c ON c.id=r.connection_id
             WHERE r.id=$1 AND m.connection_id=c.id AND (m.service_id=c.service_id OR m.service_id IS NULL)
               AND m.deleted_at IS NULL
               AND m.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
               AND ($2::uuid IS NULL OR m.id=$2)
             ORDER BY m.journal_position DESC LIMIT 1 FOR SHARE OF m",
        )
        .bind(room_id)
        .bind(message_id)
        .fetch_optional(&mut **db)
        .await?;
        (identity, true, anchor)
    } else {
        return Ok(ReadMarker::RoomDenied);
    };
    let Some((id, position)) = anchor else {
        return Ok(if message_id.is_some() {
            ReadMarker::MessageNotFound
        } else {
            ReadMarker::Acknowledged
        });
    };
    // Both cursor fields advance as one value. A delayed or retried marker
    // acknowledges the existing cursor without moving it backwards.
    let updated = sqlx::query(
        "UPDATE public.messenger_room_users
         SET last_read_message_id = $3, read_through_position = $4
         WHERE room_id = $1 AND user_id = $2
           AND (read_through_position IS NULL OR read_through_position < $4)",
    )
    .bind(room_id)
    .bind(identity)
    .bind(id)
    .bind(position)
    .execute(&mut **db)
    .await?;
    if updated.rows_affected() == 1 {
        notify(db, "chat.scope_changed", None, json!({"user_id": viewer})).await?;
        if external {
            // Python resolves provider identifiers from the committed cursor.
            notify(
                db,
                "chat.read_marker",
                None,
                json!({"user_id":viewer, "role_id":role, "room_id":room_id, "message_id":id}),
            )
            .await?;
        }
    }
    Ok(ReadMarker::Acknowledged)
}
