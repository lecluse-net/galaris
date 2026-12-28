//! Private draft aliases are scoped by human, room, session and client key.

use super::*;
use crate::core::storage::{PurgeError, configured_file_root, purge_retired_file, retire_aliases};
use axum::{http::StatusCode, routing::delete};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/chat/rooms/{room_id}/draft/files/{key}",
        delete(discard)
            .post(super::upload::receive)
            .layer(axum::extract::DefaultBodyLimit::disable()),
    )
}

fn unavailable() -> Rejection {
    Rejection::DraftConflict("Attachment unavailable")
}

async fn discard(
    State(state): State<AppState>,
    actor: Actor,
    Path((room, key)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<StatusCode, DraftHttpError> {
    let mut db = authorize_draft(&state, &actor, room, &headers).await?;
    let scope = Scope::for_actor(&actor, room);
    if let Some(row) = lock_draft(&mut db, scope).await? {
        if row
            .content()?
            .is_some_and(|content| content.files.iter().any(|file| file.key == key))
        {
            return Err(Rejection::DraftConflict(
                "Save the attachment removal before discarding its bytes",
            )
            .into());
        }
    }
    let retired = retire(&mut db, scope, &[key]).await?;
    db.commit().await?;
    purge(&state.pool, retired).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn retire(
    db: &mut Tx<'_>,
    scope: Scope<'_>,
    keys: &[Uuid],
) -> Result<Vec<Uuid>, Rejection> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let removed = sqlx::query_as::<_, (Uuid, Uuid)>(
        "DELETE FROM public.chat_draft_files
         WHERE user_id=$1 AND room_id=$2 AND session_key=$3 AND id=ANY($4)
         RETURNING file_id,id",
    )
    .bind(scope.user)
    .bind(scope.room)
    .bind(scope.family)
    .bind(keys)
    .fetch_all(&mut **db)
    .await?;
    if removed.is_empty() {
        return Ok(Vec::new());
    }
    let entries: Vec<_> = removed.into_iter()
        .map(|(file, key)| (file, alias(scope, key)))
        .collect();
    let root = configured_file_root().ok_or(Rejection::AttachmentStorageUnavailable)?;
    retire_aliases(db, &root, &entries, Some(scope.user))
        .await
        .map_err(|error| match error {
            PurgeError::InvalidReference => unavailable(),
            _ => Rejection::AttachmentStorageUnavailable,
        })
}

pub(super) async fn purge(pool: &sqlx::PgPool, retired: Vec<Uuid>) {
    if retired.is_empty() {
        return;
    }
    let Some(root) = configured_file_root() else {
        return;
    };
    for file in retired {
        if purge_retired_file(pool, &root, file).await.is_err() {
            tracing::warn!(%file,"Chat draft file purge remains pending");
        }
    }
}

pub(super) async fn reconcile(
    db: &mut Tx<'_>,
    scope: Scope<'_>,
    previous: &[File],
    selected: &mut [File],
    retired: &mut Vec<Uuid>,
) -> Result<(), Rejection> {
    let keys: std::collections::HashSet<_> = selected.iter().map(|f| f.key).collect();
    let uploaded: Vec<_> = selected.iter().filter(|file| file.uploaded).map(|file| file.key).collect();
    let stored = promote::stored_files(db, scope, &uploaded, false).await?;
    // The scoped alias, not client-side display metadata, identifies the bytes.
    if stored.len() != uploaded.len() {
        return Err(unavailable());
    }
    for (selected, (_, canonical)) in selected.iter_mut().filter(|file| file.uploaded).zip(stored) {
        if selected.key != canonical.key {
            return Err(unavailable());
        }
        *selected = canonical;
    }
    let removed: Vec<_> = previous.iter()
        .filter(|file| !keys.contains(&file.key))
        .map(|file| file.key)
        .collect();
    retired.extend(retire(db, scope, &removed).await?);
    Ok(())
}

pub(super) async fn lookup(
    db: &mut Tx<'_>,
    scope: Scope<'_>,
    key: Uuid,
) -> Result<Option<File>, Rejection> {
    Ok(promote::stored_files(db, scope, &[key], false)
        .await?
        .pop()
        .map(|(_, file)| file))
}
