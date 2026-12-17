//! Push observations use the journal identity directly, without a polling cursor.
use super::{IngressError, ObservedText, Scope, Tx, append, lock_scope, valid_key};
use sqlx::Acquire;
use uuid::Uuid;

pub(crate) struct Media {
    pub id: String,
    pub name: String,
    pub mime: String,
    pub kind: &'static str,
}

pub(crate) async fn has_media(
    db: &mut Tx<'_>,
    scope: Scope,
    source: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.messenger_message_files link
          JOIN public.messenger_files f ON f.id=link.file_id
          WHERE link.message_id=$1 AND f.connection_id=$2 AND f.deleted_at IS NULL)",
    )
    .bind(source)
    .bind(scope.connection_id)
    .fetch_one(&mut **db)
    .await
}

pub(crate) async fn record(
    db: &mut Tx<'_>,
    scope: Scope,
    message: ObservedText<'_>,
    media: Option<Media>,
) -> Result<Uuid, IngressError> {
    record_with_size(db, scope, message, media, None).await
}

pub(crate) const MAX_RECEIVED_FILES: usize = 20;

#[derive(Debug, PartialEq, serde::Serialize)]
pub(crate) struct ReceivedFile {
    pub id: String,
    pub name: String,
    pub mime: String,
    pub url: Option<String>,
    pub size: Option<i64>,
    pub kind: &'static str,
}

pub(in crate::app::messenger) async fn attachment(
    tx: &mut Tx<'_>,
    connection: i32,
    token: &str,
    id: Uuid,
    position: i32,
    file: &ReceivedFile,
) -> Result<(), sqlx::Error> {
    let stored: Uuid = sqlx::query_scalar(include_str!("attachment.sql"))
        .bind(connection)
        .bind(id)
        .bind(position)
        .bind(&file.id)
        .bind(&file.name)
        .bind(&file.mime)
        .bind(file.size)
        .bind(file.kind)
        .bind(&file.url)
        .fetch_one(&mut **tx)
        .await?;
    let mut projection = tx.begin().await?;
    if crate::app::file_share::observe_received_resource(
        &mut projection,
        connection,
        token,
        stored,
        &file.name,
        &file.mime,
    )
    .await
    .is_ok()
    {
        projection.commit().await?;
    } else {
        projection.rollback().await?;
        tracing::warn!("Messenger attachment catalogue observation failed");
    }
    Ok(())
}

/// Preserve all attachment positions in the same transaction as the event.
/// Replays reuse the original links and never requeue catalogue observations.
pub(crate) async fn record_files(
    db: &mut Tx<'_>,
    scope: Scope,
    message: ObservedText<'_>,
    files: &[ReceivedFile],
) -> Result<Uuid, IngressError> {
    if !matches!(scope.protocol, "nextcloud_talk" | "one_bot") {
        return Err(IngressError::Invalid);
    }
    lock_scope(db, scope).await?;
    Ok(append_files(db, scope, message, files).await?.0)
}

/// Caller holds the account lock. A poller also needs the insertion flag
/// and must commit the file links and offset in the same savepoint.
pub(super) async fn append_files(
    db: &mut Tx<'_>,
    scope: Scope,
    message: ObservedText<'_>,
    files: &[ReceivedFile],
) -> Result<(Uuid, bool), IngressError> {
    if files.len() > MAX_RECEIVED_FILES {
        return Err(IngressError::Invalid);
    }
    let token = message.room_id;
    let (source, inserted) = append(db, scope, message, !files.is_empty()).await?;
    if inserted && !files.is_empty() {
        sqlx::query("UPDATE messenger_messages SET attachments=$2,metadata=CASE WHEN platform='one_bot'
            THEN metadata||jsonb_build_object('one_bot_archive',(SELECT protocol_cursors->>'one_bot_archive'
                FROM messenger_listener_state WHERE connection_id=messenger_messages.connection_id))
            ELSE metadata END WHERE id=$1")
            .bind(source)
            .bind(sqlx::types::Json(files))
            .execute(&mut **db)
            .await?;
        for (index, file) in files.iter().enumerate() {
            attachment(
                db, scope.connection_id, token, source, index as i32, file,
            )
            .await?;
        }
    }
    Ok((source, inserted))
}

pub(crate) async fn record_with_size(
    db: &mut Tx<'_>,
    scope: Scope,
    message: ObservedText<'_>,
    media: Option<Media>,
    size: Option<i64>,
) -> Result<Uuid, IngressError> {
    lock_scope(db, scope).await?;
    let room = message.room_id;
    let (source, inserted) = append(db, scope, message, media.is_some()).await?;
    if let Some(media) = media.filter(|_| inserted) {
        if !valid_key(&media.id) {
            return Err(IngressError::Invalid);
        }
        let name: String = media.name.chars().take(512).collect();
        let mime: String = media.mime.chars().take(255).collect();
        let file: Uuid = sqlx::query_scalar(
            "WITH file AS (
               INSERT INTO public.messenger_files(id,connection_id,external_identifier,name,mime_type,kind)
               VALUES(gen_random_uuid(),$1,$2,$3,$4,$5)
               ON CONFLICT(connection_id,external_identifier) DO UPDATE SET
                 name=excluded.name, mime_type=excluded.mime_type, kind=excluded.kind
               WHERE messenger_files.deleted_at IS NULL RETURNING id
             ), link AS (
               INSERT INTO public.messenger_message_files(message_id,position,file_id)
               SELECT $6,0,id FROM file RETURNING message_id
             )
             UPDATE public.messenger_messages SET attachments=$7
             WHERE id=(SELECT message_id FROM link) RETURNING (SELECT id FROM file)",
        )
        .bind(scope.connection_id)
        .bind(&media.id)
        .bind(&name)
        .bind(&mime)
        .bind(media.kind)
        .bind(source)
        .bind(serde_json::json!([{"id":media.id,"name":name,"mime":mime,"kind":media.kind,
            "size":size,"url":(scope.protocol=="matrix").then_some(&media.id)}]))
        .fetch_one(&mut **db)
        .await?;
        // A secondary catalogue failure must not discard the canonical attachment.
        let mut projection = db.begin().await?;
        if crate::app::file_share::observe_received_resource(
            &mut projection, scope.connection_id, room, file, &name, &mime,
        ).await.is_ok() {
            projection.commit().await?;
        } else {
            projection.rollback().await?;
            tracing::warn!("Messenger attachment catalogue observation failed");
        }
    }
    Ok(source)
}

fn advance(current: &str, next: &str) -> bool {
    let order = ["accepted", "sent", "delivered", "read"];
    let rank = |value: &str| order.iter().position(|&item| item == value);
    match (current, rank(current), rank(next)) {
        ("failed" | "deleted", _, _) => current == next,
        (_, Some(old), Some(new)) => new >= old,
        (_, Some(old), None) => next == "failed" && old < 2,
        _ => true,
    }
}

/// Caller holds the exact account lock for the batch.
pub(crate) async fn delivery(
    db: &mut Tx<'_>,
    scope: Scope,
    remote: &str,
    status: &str,
    error: Option<&str>,
) -> Result<(), sqlx::Error> {
    if remote.is_empty() {
        return Ok(());
    }
    let row: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT id,status FROM public.messenger_messages
         WHERE connection_id=$1 AND remote_message_id=$2 AND direction='outbound'
           AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(scope.connection_id)
    .bind(remote)
    .fetch_optional(&mut **db)
    .await?;
    if let Some((id, current)) = row && advance(&current, status) {
        sqlx::query("UPDATE public.messenger_messages SET status=left($2,50),last_error=nullif(left($3,2000),'') WHERE id=$1")
            .bind(id)
            .bind(status)
            .bind(error)
            .execute(&mut **db)
            .await?;
    }
    Ok(())
}

#[test]
fn late_receipts_preserve_delivery_and_terminal_states() {
    assert!(advance("sent", "failed"));
    assert!(advance("delivered", "read"));
    assert!(!advance("read", "delivered"));
    assert!(!advance("failed", "sent"));
    assert!(!advance("delivered", "failed"));
    assert!(!advance("sent", "unknown"));
}
