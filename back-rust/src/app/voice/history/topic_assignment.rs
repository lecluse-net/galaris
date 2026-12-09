use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::app::topic;

pub(super) enum Change {
    MissingTurn,
    MissingTopic,
    Saved,
}

pub(super) async fn change(
    tx: &mut Transaction<'_, Postgres>,
    owner: Option<i32>,
    turn: Uuid,
    new_topic: Option<Uuid>,
) -> Result<Change, sqlx::Error> {
    // Authorize before inspecting the requested topic. Topic merge locks topics
    // before touching rooms and rounds, so acquire that lock before pinning the
    // authoritative ownership chain. Recheck the chain after waiting for it.
    let topic_exists = if let Some(topic_id) = new_topic {
        if target_session(tx, owner, turn, false).await?.is_none() {
            return Ok(Change::MissingTurn);
        }
        topic::lock_existing(tx, topic_id).await?
    } else {
        true
    };
    let Some(session) = target_session(tx, owner, turn, true).await? else {
        return Ok(Change::MissingTurn);
    };
    let current = sqlx::query_scalar::<_, Option<Uuid>>(
        "SELECT topic_id FROM public.conversation_rounds
         WHERE id=$1 AND voice_session_id=$2 FOR NO KEY UPDATE",
    )
    .bind(turn)
    .bind(session)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(current) = current else {
        return Ok(Change::MissingTurn);
    };
    if !topic_exists {
        return Ok(Change::MissingTopic);
    }
    if current != new_topic {
        sqlx::query("UPDATE public.conversation_rounds SET topic_id=$2 WHERE id=$1")
            .bind(turn)
            .bind(new_topic)
            .execute(&mut **tx)
            .await?;
    }
    Ok(Change::Saved)
}

async fn target_session(
    tx: &mut Transaction<'_, Postgres>,
    owner: Option<i32>,
    turn: Uuid,
    lock: bool,
) -> Result<Option<Uuid>, sqlx::Error> {
    let mut query = sqlx::QueryBuilder::<Postgres>::new(
        "SELECT s.id FROM public.conversation_rounds t
         JOIN public.voice_sessions s ON s.id=t.voice_session_id
         JOIN public.messenger_rooms r ON r.id=s.messenger_room_id
         JOIN public.connections c ON c.id=r.connection_id
         JOIN public.agents a ON a.id=c.agent_id
         WHERE t.id=",
    );
    query.push_bind(turn);
    if let Some(owner) = owner {
        query
            .push(" AND a.deleted_at IS NULL AND a.user_id=")
            .push_bind(owner);
    }
    if lock {
        query.push(" FOR SHARE OF s,r,c,a");
    }
    query.build_query_scalar().fetch_optional(&mut **tx).await
}
