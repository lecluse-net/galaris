//! Private draft aliases are scoped by human, room, session and client key.

use super::*;
use crate::core::storage::{configured_file_root, purge_retired_file, retire_file_reference};
use axum::{http::StatusCode, routing::delete};

pub(super) fn routes(chat_root: Option<std::path::PathBuf>) -> Router<AppState> {
    Router::new().route(
        "/api/chat/rooms/{room_id}/draft/files/{key}",
        delete(discard)
            .post(super::upload::receive)
            .layer(axum::extract::DefaultBodyLimit::max(1_000_131_072)),
    ).layer(axum::Extension(chat_root))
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
    let retired = retire(&mut db, scope, key).await?;
    db.commit().await?;
    purge(&state.pool, retired).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn retire(db: &mut Tx<'_>, scope: Scope<'_>, key: Uuid) -> Result<Vec<Uuid>, Rejection> {
    let id = sqlx::query_scalar::<_,Uuid>(
        "DELETE FROM public.chat_draft_files WHERE user_id=$1 AND room_id=$2 AND session_key=$3 AND id=$4 RETURNING file_id",
    ).bind(scope.user).bind(scope.room).bind(scope.family).bind(key)
        .fetch_optional(&mut **db).await?;
    let Some(id) = id else {
        return Ok(vec![]);
    };
    let uri = alias(scope, key);
    let linked = sqlx::query_scalar::<_, Uuid>(
        "SELECT file_id FROM public.file_aliases WHERE uri=$1 FOR SHARE",
    )
    .bind(&uri)
    .fetch_optional(&mut **db)
    .await?;
    if linked != Some(id) {
        return Err(unavailable());
    }
    let root = configured_file_root().ok_or(Rejection::Unavailable)?;
    retire_file_reference(db, &root, &uri, Some(scope.user))
        .await
        .map_err(|_| Rejection::Unavailable)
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
    selected: &[File],
    retired: &mut Vec<Uuid>,
) -> Result<(), Rejection> {
    let mut keys = std::collections::HashSet::new();
    for file in selected {
        if !keys.insert(file.key) {
            return Err(Rejection::Invalid("Duplicate Chat attachment."));
        }
        if file.uploaded && lookup(db, scope, file.key).await?.as_ref() != Some(file) {
            return Err(unavailable());
        }
    }
    for file in previous {
        if !keys.contains(&file.key) {
            retired.extend(retire(db, scope, file.key).await?);
        }
    }
    Ok(())
}

pub(super) async fn lookup(
    db: &mut Tx<'_>,
    scope: Scope<'_>,
    key: Uuid,
) -> Result<Option<File>, Rejection> {
    let row = sqlx::query_as::<_, (String, i64, String)>(
        "SELECT f.name,f.size_bytes,f.media_type FROM public.chat_draft_files d
         JOIN public.files f ON f.id=d.file_id AND f.deleted_at IS NULL AND f.purged_at IS NULL
         JOIN public.file_aliases a ON a.file_id=f.id AND a.uri=$5
         WHERE d.user_id=$1 AND d.room_id=$2 AND d.session_key=$3 AND d.id=$4 FOR SHARE OF d,f,a",
    )
    .bind(scope.user)
    .bind(scope.room)
    .bind(scope.family)
    .bind(key)
    .bind(alias(scope, key))
    .fetch_optional(&mut **db)
    .await?;
    Ok(row.map(|(name, size, mime)| File {
        key,
        name,
        size: size as u64,
        mime,
        uploaded: true,
    }))
}
