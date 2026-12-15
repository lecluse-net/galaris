//! Resolve a registered internal Chat attachment in its original room.

use serde::Serialize;
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use super::super::native_history::{VISIBLE_SCOPED_MESSAGES, encode_locator};
use crate::core::storage::file_key;

#[derive(FromRow, Serialize)]
pub(crate) struct Attachment {
    pub id: Uuid,
    room_id: Uuid,
    connection_id: i32,
    pub name: String,
    pub mime_type: String,
    size_bytes: Option<i64>,
    kind: String,
    #[serde(skip)]
    pub size: i64,
    #[serde(skip)]
    pub sha256: String,
    #[serde(skip)]
    message_id: Uuid,
}

/// Keep the journal, room and registered alias linked until the download
/// descriptor has been opened or the metadata update has committed.
pub(crate) async fn attachment(
    db: &mut Transaction<'_, Postgres>,
    room: Uuid,
    file: Uuid,
    user: i32,
    viewer_agent: Option<i32>,
    rename: Option<(String, i32)>,
) -> Result<Option<Attachment>, sqlx::Error> {
    let Some(locator) = sqlx::query_scalar::<_, String>(
        "SELECT external_id FROM public.messenger_rooms
         WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(room)
    .fetch_optional(&mut **db)
    .await? else {
        return Ok(None);
    };
    let uri = format!("chat://{}/{file}", encode_locator(locator.trim()));
    let lock = if rename.is_some() {
        "FOR NO KEY UPDATE OF stored"
    } else {
        "FOR SHARE OF stored"
    };
    let Some(mut item) = sqlx::query_as::<_,Attachment>(&format!(
        "SELECT f.id,scope.room_id,f.connection_id,stored.name,f.mime_type,f.size_bytes,f.kind,
              stored.size_bytes AS size,stored.sha256,message.id AS message_id
         FROM public.messenger_rooms r
         JOIN public.connections c ON c.id=r.connection_id
         JOIN public.services s ON s.id=c.service_id AND s.code='chat'
         CROSS JOIN LATERAL (SELECT r.id AS room_id,c.id AS connection_id,s.id AS service_id) scope
         JOIN public.messenger_messages message ON {VISIBLE_SCOPED_MESSAGES}
         JOIN public.messenger_message_files link ON link.message_id=message.id
         JOIN public.messenger_files f ON f.id=link.file_id AND f.connection_id=c.id AND f.deleted_at IS NULL
         JOIN public.file_aliases alias ON alias.file_id=f.id AND alias.uri=$4
         JOIN public.files stored ON stored.id=f.id AND stored.backend='disk' AND stored.storage_key=$3
             AND stored.deleted_at IS NULL AND stored.purged_at IS NULL
         WHERE r.id=$1 AND f.id=$2 AND r.deleted_at IS NULL AND r.conversation_type='text'
           AND EXISTS (SELECT FROM public.file_context_access rights
              WHERE rights.file_id=f.id AND rights.in_chat AND (rights.user_id=$5 OR rights.agent_id=$6))
         ORDER BY message.journal_position LIMIT 1
         FOR SHARE OF r,c,s,message,link,f,alias {lock}"
    )).bind(room).bind(file).bind(file_key(file)).bind(uri).bind(viewer_agent.is_none().then_some(user)).bind(viewer_agent).fetch_optional(&mut **db).await? else {
        return Ok(None);
    };
    if let Some((name, editor)) = rename {
        sqlx::query("UPDATE public.files SET name=$2,updated_at=now(),updated_by=$3 WHERE id=$1")
            .bind(file)
            .bind(&name)
            .bind(editor)
            .execute(&mut **db)
            .await?;
        item.name = name;
        super::super::notify_message(db, room, item.message_id, false).await?;
    }
    Ok(Some(item))
}

/// Shared durable quota for user uploads and copies sent by the Work agent.
pub(crate) async fn capacity(
    db: &mut Transaction<'_, Postgres>,
) -> Result<(u64, u64), sqlx::Error> {
    let (limit, max, used) = sqlx::query_as::<_, (Option<String>, Option<String>, i64)>(
        "SELECT (SELECT value FROM public.params WHERE name='MESSENGER_CONTENT_MAX_MB'),
                (SELECT value FROM public.params WHERE name='GALARIS_INTERNAL_MESSENGER_MAX_BYTES'),
                coalesce(sum(f.size_bytes),0)::bigint FROM public.files f
         WHERE f.backend='disk' AND f.purged_at IS NULL AND EXISTS(
             SELECT FROM public.file_aliases a WHERE a.file_id=f.id
                AND (starts_with(a.uri,'chat://') OR starts_with(a.uri,'chat-draft://'))
         )",
    )
    .fetch_one(&mut **db)
    .await?;
    let limit = limit
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| (1..=1000).contains(v))
        .unwrap_or(1000)
        * 1_000_000;
    let max = max
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v >= 1_000_000)
        .unwrap_or(10_000_000_000);
    Ok((limit, max.saturating_sub(used as u64)))
}
