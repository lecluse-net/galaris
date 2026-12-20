//! Publish without copying bytes. The room lock covers both the snapshot and
//! the transfer; the transaction must create the permanent alias before release.

use super::*;

pub(super) fn alias(scope: Scope<'_>, key: Uuid) -> String {
    format!("chat-draft://{}/{}/{key}", scope.user, scope.room)
}

/// Always match the user, room, browser family and exact alias together. A
/// claim also requires that the underlying file has never been published.
pub(super) async fn stored_files(
    db: &mut Tx<'_>,
    scope: Scope<'_>,
    keys: &[Uuid],
    claim: bool,
) -> Result<Vec<(Uuid, File)>, sqlx::Error> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let aliases: Vec<_> = keys.iter().map(|key| alias(scope, *key)).collect();
    let rows = sqlx::query_as::<_, (Uuid, Uuid, String, i64, String)>(
        "SELECT d.id,f.id,f.name,f.size_bytes,f.media_type
         FROM unnest($4::uuid[],$5::text[]) WITH ORDINALITY AS item(key,uri,position)
         JOIN public.chat_draft_files d ON d.id=item.key
         JOIN public.files f ON f.id=d.file_id AND f.deleted_at IS NULL AND f.purged_at IS NULL
         JOIN public.file_aliases a ON a.file_id=f.id AND a.uri=item.uri
         WHERE d.user_id=$1 AND d.room_id=$2 AND d.session_key=$3
           AND (NOT $6 OR (f.backend='disk' AND NOT EXISTS (
               SELECT FROM public.messenger_files published WHERE published.id=f.id)))
         ORDER BY item.position FOR SHARE OF d,f,a",
    )
    .bind(scope.user)
    .bind(scope.room)
    .bind(scope.family)
    .bind(keys)
    .bind(&aliases)
    .bind(claim)
    .fetch_all(&mut **db)
    .await?;
    Ok(rows.into_iter().map(|(key, id, name, size, mime)| {
        (id, File { key, name, size: size as u64, mime, uploaded: true })
    }).collect())
}

pub(in crate::app::chat::message_router) struct Publication {
    pub(in crate::app::chat::message_router) ids: Vec<Uuid>,
    pub(in crate::app::chat::message_router) image: Option<Uuid>,
    private: Vec<(Uuid, Uuid)>,
    #[cfg(target_os = "linux")]
    batch: Vec<(Incoming, Uuid, crate::core::storage::DiskIdentity)>,
}

pub(in crate::app::chat::message_router) async fn prepare_files(
    db: &mut Tx<'_>,
    actor: &Actor,
    room: Uuid,
    selection: &[Selection],
    #[cfg(target_os = "linux")] incoming: Vec<Incoming>,
) -> Result<Publication, Rejection> {
    let scope = Scope::for_actor(actor, room);
    let mut keys = Vec::new();
    #[cfg(target_os = "linux")]
    let mut incoming: Vec<_> = incoming.into_iter().map(Some).collect();
    #[cfg(target_os = "linux")]
    let mut files = Vec::new();
    for item in selection {
        match *item {
            Selection::Private(key) => keys.push(key),
            #[cfg(target_os = "linux")]
            Selection::Upload(index) => files.push(
                incoming.get_mut(index).and_then(Option::take)
                    .ok_or(Rejection::DraftFileUnavailable)?,
            ),
            #[cfg(not(target_os = "linux"))]
            Selection::Upload(_) => return Err(Rejection::Unsupported),
        }
    }
    let stored = stored_files(db, scope, &keys, true).await?;
    if !stored.iter().map(|(_, file)| file.key).eq(keys) {
        return Err(Rejection::DraftFileUnavailable);
    }
    #[cfg(target_os = "linux")]
    let batch = Incoming::register_batch(db, files).await?;
    #[cfg(target_os = "linux")]
    let mut uploads = batch.iter();
    let mut claimed = stored.iter();
    let mut ids = Vec::with_capacity(selection.len());
    let mut image = None;
    let mut private = Vec::with_capacity(stored.len());
    // Restore the composer's interleaving, even when a pending HTTP upload
    // finished privately while the request was in flight.
    for item in selection {
        let (id, mime) = match *item {
            Selection::Private(key) => {
                let (id, file) = claimed.next().ok_or(Rejection::DraftFileUnavailable)?;
                private.push((key, *id));
                (*id, file.mime.as_str())
            }
            #[cfg(target_os = "linux")]
            Selection::Upload(_) => {
                let (file, id, _) = uploads.next().ok_or(Rejection::DraftFileUnavailable)?;
                (*id, file.mime())
            }
            #[cfg(not(target_os = "linux"))]
            Selection::Upload(_) => return Err(Rejection::Unsupported),
        };
        if ids.contains(&id) {
            return Err(Rejection::DraftFileUnavailable);
        }
        if selection.len() == 1 && matches!(mime, "image/png" | "image/jpeg") {
            image = Some(id);
        }
        ids.push(id);
    }
    Ok(Publication {
        ids,
        image,
        private,
        #[cfg(target_os = "linux")]
        batch,
    })
}

impl Publication {
    pub(in crate::app::chat::message_router) async fn release(
        &self,
        db: &mut Tx<'_>,
        actor: &Actor,
        room: Uuid,
    ) -> Result<(), Rejection> {
        if self.private.is_empty() {
            return Ok(());
        }
        let scope = Scope::for_actor(actor, room);
        let (keys, ids): (Vec<_>, Vec<_>) = self.private.iter().copied().unzip();
        let aliases: Vec<_> = keys.iter().map(|key| alias(scope, *key)).collect();
        let removed = sqlx::query(
            "WITH drafts AS (
                DELETE FROM public.chat_draft_files d
                USING unnest($4::uuid[],$5::uuid[],$6::text[]) AS item(key,id,uri)
                WHERE d.user_id=$1 AND d.room_id=$2 AND d.session_key=$3
                  AND d.id=item.key AND d.file_id=item.id
                RETURNING d.file_id,item.uri
             )
             DELETE FROM public.file_aliases a USING drafts
             WHERE a.file_id=drafts.file_id AND a.uri=drafts.uri",
        )
        .bind(scope.user)
        .bind(scope.room)
        .bind(scope.family)
        .bind(&keys)
        .bind(&ids)
        .bind(&aliases)
        .execute(&mut **db)
        .await?;
        // A missing reference rolls the whole transaction back, including
        // the permanent aliases just created by Messenger.
        if removed.rows_affected() != self.private.len() as u64 {
            return Err(Rejection::DraftFileUnavailable);
        }
        Ok(())
    }

    pub(in crate::app::chat::message_router) async fn commit(
        self,
        db: Tx<'static>,
    ) -> Result<(), Rejection> {
        #[cfg(target_os = "linux")]
        if !self.batch.is_empty() {
            return Incoming::commit_batch(db, self.batch).await;
        }
        db.commit().await?;
        Ok(())
    }
}
