//! Shared room defaults and explicit journal overrides.

use super::{Membership, Tx, Uuid};
use serde_json::json;

/// Serialize default changes before either viewer assertion takes a share lock.
pub(crate) async fn lock_room(db: &mut Tx<'_>, room: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(
        "SELECT id FROM public.messenger_rooms
         WHERE id=$1 AND deleted_at IS NULL AND conversation_type='text' FOR NO KEY UPDATE",
    )
    .bind(room)
    .fetch_optional(&mut **db)
    .await?;
    Ok(())
}

pub(crate) async fn change_default(
    db: &mut Tx<'_>,
    mut member: Membership,
    topic: Option<Uuid>,
) -> Result<Membership, sqlx::Error> {
    let room = member.room_id;
    sqlx::query(
        "UPDATE public.messenger_rooms SET topic_id=$2, updated_at=now(), updated_by=$3
         WHERE id=$1 AND topic_id IS DISTINCT FROM $2",
    )
    .bind(room)
    .bind(topic)
    .bind(member.viewer_id)
    .execute(&mut **db)
    .await?;
    member.topic_id = topic;
    crate::core::websocket::notify(
        db,
        "chat.message",
        Some(&format!("ChatRoom:{room}")),
        json!({"room_id":room,"is_new":false}),
    )
    .await?;
    Ok(member)
}

pub(crate) async fn reassign(
    db: &mut Tx<'_>,
    room: Uuid,
    message: Uuid,
    topic: Uuid,
    following: bool,
    actor: i32,
) -> Result<Option<u64>, sqlx::Error> {
    // The caller holds a share lock on the room. Keep its default constant
    // while comparing inherited and explicitly overridden topics.
    let anchor = sqlx::query_as::<_, (Option<Uuid>, bool)>(
        "SELECT topic_id,topic_overridden FROM public.messenger_messages
         WHERE messenger_room_id=$1 AND id=$2 AND deleted_at IS NULL FOR NO KEY UPDATE",
    )
    .bind(room)
    .bind(message)
    .fetch_optional(&mut **db)
    .await?;
    let Some((original, overridden)) = anchor else {
        return Ok(None);
    };
    if overridden && original == Some(topic) {
        return Ok(Some(0));
    }
    let count = sqlx::query(
        "WITH candidates AS (
           SELECT m.id FROM public.messenger_messages m
           JOIN public.messenger_rooms r ON r.id=m.messenger_room_id
           JOIN public.messenger_messages anchor ON anchor.id=$2 AND anchor.messenger_room_id=r.id
           WHERE r.id=$1 AND m.deleted_at IS NULL AND (m.id=$2 OR (
             $4 AND (m.created_at,m.id)>(anchor.created_at,anchor.id)
             AND (CASE WHEN m.topic_overridden THEN m.topic_id ELSE coalesce(r.topic_id,m.topic_id) END)
               IS NOT DISTINCT FROM
                 (CASE WHEN anchor.topic_overridden THEN anchor.topic_id ELSE coalesce(r.topic_id,anchor.topic_id) END)
           ))
           ORDER BY m.created_at,m.id FOR NO KEY UPDATE OF m
         )
         UPDATE public.messenger_messages m
         SET topic_id=$3,topic_overridden=true,updated_at=now(),updated_by=$5
         FROM candidates WHERE m.id=candidates.id",
    ).bind(room).bind(message).bind(topic).bind(following).bind(actor)
    .execute(&mut **db).await?.rows_affected();
    if count > 0 {
        super::super::notify_message(db, room, message, false).await?;
    }
    Ok(Some(count))
}
