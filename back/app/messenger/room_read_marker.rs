//! Write a viewer's canonical journal position without invoking a transport.

use galaris_database::{Error, PgConnection, Row, query, query_scalar};

use crate::standalone_room_read::{Viewer, lock_text_room_member};

pub enum Marker {
    Marked,
    NotFound,
    BridgeRequired,
}

/// Called after authorization, within the caller's write transaction. Reads
/// lock the same personal membership as the legacy writer, so duplicate and
/// out-of-order browser requests cannot move the cursor backwards.
pub async fn mark(
    db: &mut PgConnection,
    user: i32,
    room: &str,
    message: Option<&str>,
) -> Result<Marker, Error> {
    let viewer = Viewer::Human {
        id: user,
        permission_decide: false,
        mail_edit: false,
    };
    let Some((service, member)) = lock_text_room_member(db, viewer, room).await? else {
        return Ok(Marker::NotFound);
    };
    if service != "chat" {
        return Ok(Marker::BridgeRequired);
    }

    // The member relation may have blocked behind a concurrent mutation.
    // Fence cross-table edits to that identity and recheck the same ACL in a
    // fresh statement. NOWAIT avoids inversion with legacy identity edits.
    let Some(_) = query_scalar::<_, i32>(
        "SELECT 1 FROM public.messenger_users WHERE id=$1::text::uuid FOR SHARE NOWAIT",
    )
    .bind(&member)
    .fetch_optional(&mut *db)
    .await?
    else {
        return Ok(Marker::NotFound);
    };
    if !matches!(lock_text_room_member(db, viewer, room).await?, Some((live_service, live_member)) if live_service == service && live_member == member)
    {
        return Ok(Marker::NotFound);
    }

    // This is the journal high-water mark, not a message projection. Like the
    // legacy marker, a null target includes any non-deleted journal entry.
    let current = if let Some(message) = message {
        let query = "SELECT id::text, journal_position FROM public.messenger_messages
                     WHERE messenger_room_id=$1::text::uuid AND id=$2::text::uuid AND deleted_at IS NULL";
        galaris_database::query(query)
            .bind(room)
            .bind(message)
            .fetch_optional(&mut *db)
            .await?
    } else {
        let query = "SELECT id::text, journal_position FROM public.messenger_messages
                     WHERE messenger_room_id=$1::text::uuid AND deleted_at IS NULL
                     ORDER BY journal_position DESC LIMIT 1";
        galaris_database::query(query)
            .bind(room)
            .fetch_optional(&mut *db)
            .await?
    };
    let Some(current) = current else {
        return Ok(if message.is_some() {
            Marker::NotFound
        } else {
            Marker::Marked
        });
    };
    let id: String = current.try_get("id")?;
    let position: i64 = current.try_get("journal_position")?;
    query(
        "UPDATE public.messenger_room_users
         SET last_read_message_id=$3::text::uuid, read_through_position=$4
         WHERE room_id=$1::text::uuid AND user_id=$2::text::uuid
           AND (read_through_position IS NULL OR read_through_position < $4)",
    )
    .bind(room)
    .bind(member)
    .bind(id)
    .bind(position)
    .execute(db)
    .await?;
    Ok(Marker::Marked)
}
