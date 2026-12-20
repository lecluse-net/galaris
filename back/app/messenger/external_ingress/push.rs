//! Push observations use the journal identity directly, without a polling cursor.
use super::{IngressError, ObservedText, Scope, Tx, append, lock_scope, valid_key};
use sqlx::Acquire;
use std::collections::HashSet;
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
    has_any_media(db, scope, &[source]).await
}

pub(crate) async fn has_any_media(
    db: &mut Tx<'_>,
    scope: Scope,
    sources: &[Uuid],
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.messenger_message_files link
          JOIN public.messenger_files f ON f.id=link.file_id
          WHERE link.message_id=ANY($1) AND f.connection_id=$2 AND f.deleted_at IS NULL)",
    )
    .bind(sources)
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
    lock_scope(db, scope).await?;
    record_locked_media(db, scope, message, media, None).await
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

#[derive(serde::Serialize)]
struct Attachment<'a> {
    message: Uuid,
    position: usize,
    #[serde(flatten)]
    file: &'a ReceivedFile,
}

/// A provider ID may recur across a page or album. Finish the preceding
/// batch first so the final descriptor still follows journal order, and so
/// one PostgreSQL upsert never needs to modify the same row twice.
pub(in crate::app::messenger) async fn attachments(
    tx: &mut Tx<'_>,
    connection: i32,
    token: &str,
    messages: &[(Uuid, &[ReceivedFile])],
) -> Result<(), sqlx::Error> {
    let mut batch = Vec::new();
    let mut identifiers = HashSet::new();
    let mut positions = HashSet::new();
    for &(message, files) in messages {
        for (position, file) in files.iter().enumerate() {
            if batch.len() == 128 || identifiers.contains(file.id.as_str())
                || positions.contains(&(message, position))
            {
                register(tx, connection, token, &batch).await?;
                batch.clear();
                identifiers.clear();
                positions.clear();
            }
            identifiers.insert(file.id.as_str());
            positions.insert((message, position));
            batch.push(Attachment { message, position, file });
        }
    }
    if !batch.is_empty() {
        register(tx, connection, token, &batch).await?;
    }
    Ok(())
}

async fn register(
    tx: &mut Tx<'_>,
    connection: i32,
    token: &str,
    batch: &[Attachment<'_>],
) -> Result<(), sqlx::Error> {
    let stored = sqlx::query_scalar::<_, Uuid>(include_str!("attachment.sql"))
        .bind(connection)
        .bind(sqlx::types::Json(batch))
        .fetch_all(&mut **tx)
        .await?;
    if stored.len() != batch.len() {
        // A retired provider identity cannot be reused.
        return Err(sqlx::Error::RowNotFound);
    }
    let files: Vec<_> = stored.into_iter().zip(batch)
        .map(|(id, item)| (id, item.file.name.as_str(), item.file.mime.as_str()))
        .collect();
    if !observe(tx, connection, token, &files).await? && files.len() > 1 {
        // Isolate a failing descriptor without losing the valid observations.
        for file in &files {
            observe(tx, connection, token, std::slice::from_ref(file)).await?;
        }
    }
    Ok(())
}

/// Catalogue repair is secondary. Its failure must not discard the canonical
/// attachment or prevent the cursor and journal from committing together.
async fn observe(
    tx: &mut Tx<'_>,
    connection: i32,
    token: &str,
    files: &[(Uuid, &str, &str)],
) -> Result<bool, sqlx::Error> {
    let mut projection = tx.begin().await?;
    let result = if let [(id, name, mime)] = files {
        crate::app::file_share::observe_received_resource(
            &mut projection, connection, token, *id, name, mime,
        ).await
    } else {
        crate::app::file_share::observe_received_resources(
            &mut projection, connection, token, files,
        ).await
    };
    if result.is_ok() {
        projection.commit().await?;
        Ok(true)
    } else {
        projection.rollback().await?;
        if files.len() == 1 {
            tracing::warn!("Messenger attachment catalogue observation failed");
        }
        Ok(false)
    }
}

/// Preserve all attachment positions in the same transaction as the event.
/// Replays reuse the original links and never requeue catalogue observations.
/// The receiver holds the exact account lock from its post-network check.
pub(crate) async fn record_locked_files(
    db: &mut Tx<'_>,
    scope: Scope,
    message: ObservedText<'_>,
    files: &[ReceivedFile],
) -> Result<(Uuid, bool), IngressError> {
    if !matches!(scope.protocol, "nextcloud_talk" | "one_bot") {
        return Err(IngressError::Invalid);
    }
    append_files(db, scope, message, files).await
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
        attachments(db, scope.connection_id, token, &[(source, files)]).await?;
    }
    Ok((source, inserted))
}

/// The receiver holds the exact account lock from its post-network check.
pub(crate) async fn record_locked_media(
    db: &mut Tx<'_>,
    scope: Scope,
    message: ObservedText<'_>,
    media: Option<Media>,
    size: Option<i64>,
) -> Result<Uuid, IngressError> {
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
        observe(db, scope.connection_id, room, &[(file, &name, &mime)]).await?;
    }
    Ok(source)
}

pub(crate) async fn defer_group_reply(db: &mut Tx<'_>, scope: Scope, id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.messenger_messages SET metadata=metadata||jsonb_build_object('one_bot_deferred',true)
         WHERE id=$1 AND connection_id=$2 AND platform='one_bot' AND status='received'
           AND metadata->'one_bot_deferred' IS DISTINCT FROM 'true'::jsonb",
    )
    .bind(id)
    .bind(scope.connection_id)
    .execute(&mut **db)
    .await?;
    Ok(())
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
        sqlx::query("UPDATE public.messenger_messages SET status=left($2,50),last_error=nullif(left($3,2000),'')
            WHERE id=$1 AND (status IS DISTINCT FROM left($2,50)
                OR last_error IS DISTINCT FROM nullif(left($3,2000),''))")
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
