use uuid::Uuid;

/// A Chat classification leaves the goal, attempts and running revision intact.
/// A replacement with its own Chat input inherits from that input.
pub(crate) async fn apply_live_topic(
    db: &mut sqlx::PgConnection,
    message: Uuid,
    rounds: &[Uuid],
    agent: i32,
    requester: i32,
    topic: Uuid,
) -> Result<(), sqlx::Error> {
    let mut updated = sqlx::query_scalar::<_, Uuid>(
        "WITH roots(id) AS (
             SELECT work_id FROM public.conversation_work_links WHERE round_id=ANY($2)
             UNION ALL
             SELECT w.id FROM public.work w WHERE w.messenger_message_id=$1
               AND NOT EXISTS (SELECT FROM public.conversation_work_links l WHERE l.work_id=w.id)
         )
         UPDATE public.work w SET topic_id=$5 FROM roots
         WHERE w.id=roots.id AND w.agent_id=$3 AND w.requester_user_id=$4
           AND w.topic_id IS NULL AND w.deleted_at IS NULL RETURNING w.id",
    )
    .bind(message)
    .bind(rounds)
    .bind(agent)
    .bind(requester)
    .bind(topic)
    .fetch_all(&mut *db)
    .await?;
    // Read each generation after updating its parents. This also sees a
    // child committed while we waited for the parent lock. Only newly
    // classified rows advance the traversal, even if both edges match.
    while !updated.is_empty() {
        let next = sqlx::query_scalar::<_, Uuid>(
            "UPDATE public.work w SET topic_id=$2
             WHERE (parent_id=ANY($1) OR source_work_id=ANY($1))
               AND topic_id IS NULL AND deleted_at IS NULL AND messenger_message_id IS NULL
               AND NOT EXISTS (SELECT FROM public.conversation_work_links l WHERE l.work_id=w.id)
             RETURNING id",
        )
        .bind(&updated)
        .bind(topic)
        .fetch_all(&mut *db)
        .await?;
        let notices = updated
            .into_iter()
            .map(|id| serde_json::json!({"id":id}))
            .collect();
        crate::core::websocket::notify_many(db, "task.update", None, notices).await?;
        updated = next;
    }
    Ok(())
}

/// A selective move edits the visible Work, but never changes the revision
/// held by a running attempt. Topic locks and validates both endpoints.
pub(crate) async fn move_topic_items(
    db: &mut sqlx::PgConnection,
    source: Uuid,
    target: Uuid,
    agent: i32,
    ids: &[Uuid],
) -> Result<u64, sqlx::Error> {
    let updated = sqlx::query(
        "UPDATE public.work
         SET topic_id=$2, revision=revision+CASE WHEN lease_token IS NULL THEN 1 ELSE 0 END
         WHERE topic_id=$1 AND id=ANY($3) AND deleted_at IS NULL AND agent_id=$4",
    )
    .bind(source)
    .bind(target)
    .bind(ids)
    .bind(agent)
    .execute(db)
    .await?;
    Ok(updated.rows_affected())
}

/// Retiring a topic relinks even historical references without editing the
/// Work or changing a revision, including when there is no replacement.
pub(crate) async fn reassign_retired_topic(
    db: &mut sqlx::PgConnection,
    source: Uuid,
    replacement: Option<Uuid>,
) -> Result<u64, sqlx::Error> {
    let updated = sqlx::query("UPDATE public.work SET topic_id=$2 WHERE topic_id=$1")
        .bind(source)
        .bind(replacement)
        .execute(db)
        .await?;
    Ok(updated.rows_affected())
}

/// A merge moves only visible links. Forgetting a contact must also break
/// references on archived Work so restoration cannot reattach the contact.
pub(crate) async fn replace_contact_reference(
    db: &mut sqlx::PgConnection,
    from: Uuid,
    to: Option<Uuid>,
) -> Result<u64, sqlx::Error> {
    let updated = sqlx::query(
        "UPDATE public.work SET contact_memory_item_id=$2
         WHERE contact_memory_item_id=$1 AND ($2::uuid IS NULL OR deleted_at IS NULL)",
    )
    .bind(from)
    .bind(to)
    .execute(db)
    .await?;
    Ok(updated.rows_affected())
}
