//! Publish without copying bytes. The room lock covers both the snapshot and
//! the transfer; the transaction must create the permanent alias before release.

use super::*;

pub(super) fn alias(scope: Scope<'_>, key: Uuid) -> String {
    format!("chat-draft://{}/{}/{key}", scope.user, scope.room)
}

pub(in crate::app::chat::message_router) async fn claim_image(
    db: &mut Tx<'_>,
    actor: &Actor,
    room: Uuid,
    key: Uuid,
) -> Result<Uuid, Rejection> {
    let scope = Scope::for_actor(actor, room);
    // Replays with the same client ID already have a receipt. A different
    // message cannot register an already published file UUID a second time.
    sqlx::query_scalar(
        "SELECT f.id FROM public.chat_draft_files d
         JOIN public.files f ON f.id=d.file_id AND f.backend='disk'
           AND f.media_type IN ('image/png','image/jpeg') AND f.deleted_at IS NULL AND f.purged_at IS NULL
         JOIN public.file_aliases a ON a.file_id=f.id AND a.uri=$5
         WHERE d.user_id=$1 AND d.room_id=$2 AND d.session_key=$3 AND d.id=$4
           AND NOT EXISTS (SELECT FROM public.messenger_files published WHERE published.id=f.id)
         FOR SHARE OF d,f,a",
    ).bind(scope.user).bind(scope.room).bind(scope.family).bind(key).bind(alias(scope,key))
        .fetch_optional(&mut **db).await?.ok_or(Rejection::DraftFileUnavailable)
}

pub(in crate::app::chat::message_router) async fn release_image(
    db: &mut Tx<'_>,
    actor: &Actor,
    room: Uuid,
    key: Uuid,
    image: Uuid,
) -> Result<(), Rejection> {
    let scope = Scope::for_actor(actor, room);
    let drafts = sqlx::query(
        "DELETE FROM public.chat_draft_files WHERE user_id=$1 AND room_id=$2 AND session_key=$3 AND id=$4 AND file_id=$5",
    ).bind(scope.user).bind(scope.room).bind(scope.family).bind(key).bind(image).execute(&mut **db).await?;
    let aliases = sqlx::query("DELETE FROM public.file_aliases WHERE uri=$1 AND file_id=$2")
        .bind(alias(scope, key))
        .bind(image)
        .execute(&mut **db)
        .await?;
    if drafts.rows_affected() != 1 || aliases.rows_affected() != 1 {
        return Err(Rejection::DraftFileUnavailable);
    }
    Ok(())
}
