use super::*;

/// A completed receipt remains readable only against its exact tombstone.
pub(super) async fn tombstone(
    tx: &mut Tx<'_>,
    id: Uuid,
    user: i32,
    global: bool,
) -> Result<Value, InferenceError> {
    let state:Value=sqlx::query_scalar("SELECT jsonb_build_object('deleted_at',deleted_at,'deleted_by',deleted_by,'revision',revision,'agent_id',agent_id,'referrer_agent_id',referrer_agent_id)
        FROM public.goals WHERE id=$1 AND deleted_at IS NOT NULL FOR SHARE")
         .bind(id).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
    read::deleted_event(tx, id, user, global)
        .await
        .map_err(storage)?
        .ok_or(DENIED)?;
    Ok(state)
}

pub(super) async fn available(tx: &mut Tx<'_>, id: Uuid) -> Result<bool, InferenceError> {
    sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT FROM public.goal_cycles WHERE goal_id=$1 AND verdict IS NULL)
        AND NOT EXISTS(SELECT FROM public.goals WHERE parent_goal_id=$1 AND deleted_at IS NULL)",
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await
    .map_err(storage)
}

pub(super) async fn apply(tx: &mut Tx<'_>, id: Uuid, user: i32) -> Result<Value, InferenceError> {
    if !commands::remove(tx, id, user).await.map_err(storage)? {
        return Err(DENIED);
    }
    Ok(json!({"goal_id":id,"deleted":true}))
}
