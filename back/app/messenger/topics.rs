//! Journal updates in the same transaction as the Topic change. The caller
//! checks the affected count before it commits a selection.
use sqlx::PgConnection;
use uuid::Uuid;

pub(crate) async fn move_topic_items(
    db: &mut PgConnection,
    source: Uuid,
    target: Uuid,
    agent: i32,
    ids: &[Uuid],
) -> Result<u64, sqlx::Error> {
    if ids.is_empty() {
        return Ok(0);
    }
    let updated = sqlx::query(
        "UPDATE public.messenger_messages SET topic_id=$2
         WHERE topic_id=$1 AND id=ANY($3) AND deleted_at IS NULL
           AND connection_id IN (SELECT id FROM public.connections WHERE agent_id=$4 AND active)",
    )
    .bind(source)
    .bind(target)
    .bind(ids)
    .bind(agent)
    .execute(db)
    .await?;
    Ok(updated.rows_affected())
}

/// Retire the topic across all historical rows, including soft-deleted ones.
pub(crate) async fn reassign_retired_topic(
    db: &mut PgConnection,
    source: Uuid,
    replacement: Option<Uuid>,
) -> Result<u64, sqlx::Error> {
    let updated = sqlx::query(
        "WITH rooms AS (
             UPDATE public.messenger_rooms SET topic_id=$2 WHERE topic_id=$1
         )
         UPDATE public.messenger_messages
         SET topic_id=$2,topic_overridden=topic_overridden AND $2::uuid IS NOT NULL
         WHERE topic_id=$1",
    )
    .bind(source)
    .bind(replacement)
    .execute(db)
    .await?;
    Ok(updated.rows_affected())
}

/// Live classification never replaces a topic selected by a user.
pub(crate) async fn apply_live_topic(
    db: &mut PgConnection,
    message: Uuid,
    topic: Option<Uuid>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.messenger_messages SET topic_id=$2
         WHERE id=$1 AND NOT topic_overridden AND topic_id IS NULL",
    )
    .bind(message)
    .bind(topic)
    .execute(db)
    .await?;
    Ok(())
}

pub(crate) async fn apply_round_output_topic(
    db: &mut PgConnection,
    rounds: &[Uuid],
    topic: Option<Uuid>,
) -> Result<(), sqlx::Error> {
    if rounds.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "UPDATE public.messenger_messages m SET topic_id=$2 FROM public.conversation_round_messages link
         WHERE link.message_id=m.id AND link.role='output' AND link.round_id=ANY($1)
           AND NOT m.topic_overridden AND m.topic_id IS NULL AND m.deleted_at IS NULL",
    )
    .bind(rounds)
    .bind(topic)
    .execute(db)
    .await?;
    Ok(())
}
