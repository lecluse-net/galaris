//! Pin the canonical origin before presenting a resource in a human's room.
//! Resource grants remain the responsibility of Document and Code.
use super::{InferenceError, Postgres, Transaction, Uuid};

pub(crate) async fn lock_current_input(
    tx: &mut Transaction<'_, Postgres>,
    room: Uuid,
    round: Uuid,
    requester: i32,
) -> Result<bool, InferenceError> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.conversation_round_messages i
         JOIN public.messenger_messages m ON m.id=i.message_id AND m.messenger_room_id=$1
         WHERE i.round_id=$2 AND i.role='input' AND m.direction='inbound' AND m.deleted_at IS NULL
           AND m.requester_user_id=$3 AND m.platform='internal' AND m.status='admitted'
           AND NOT EXISTS(SELECT FROM public.messenger_messages n WHERE n.messenger_room_id=$1
             AND n.direction='inbound' AND n.deleted_at IS NULL AND n.journal_position>m.journal_position)
         FOR SHARE OF i,m)",
    )
    .bind(room)
    .bind(round)
    .bind(requester)
    .fetch_one(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)
}

pub(crate) async fn lock_repository_origin(
    tx: &mut Transaction<'_, Postgres>,
    work: Uuid,
    agent: i32,
    user: i32,
) -> Result<(Uuid, Uuid, i32), InferenceError> {
    sqlx::query_as(
        concat!("SELECT r.room_id,r.id,w.messenger_connection_id
         FROM public.work w JOIN public.conversation_work_links l ON l.work_id=w.id
         JOIN public.conversation_rounds r ON r.id=l.round_id AND r.requester_user_id=w.requester_user_id
         JOIN public.messenger_rooms m ON m.id=r.room_id AND m.connection_id=w.messenger_connection_id
         WHERE w.id=$1 AND w.agent_id=$2 AND w.requester_user_id=$3 AND w.message_platform='internal'
           AND w.parent_id IS NULL AND w.source_work_id IS NULL AND w.goal_id IS NULL
           AND ", crate::app::dream::live::topic_at_admission!("w.topic_id", "w.messenger_message_id", "r.id"),
           " IS NULL AND w.plan IS NULL
         ORDER BY r.created_at DESC,r.id DESC LIMIT 1 FOR SHARE OF w,l,r"),
    )
    .bind(work)
    .bind(agent)
    .bind(user)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)
}
