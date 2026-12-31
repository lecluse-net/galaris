//! Memory selects the capture policy. Work pins the exact requester,
//! visibility and terminal receipt before returning any private context.
use sqlx::PgConnection;
use uuid::Uuid;

pub(crate) async fn memory_scope(
    db: &mut PgConnection,
    agent: i32,
    work: Uuid,
) -> Result<Option<(Option<Uuid>, Option<Uuid>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT contact_memory_item_id,topic_id FROM public.work
         WHERE id=$1 AND agent_id=$2 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(work)
    .bind(agent)
    .fetch_optional(db)
    .await
}

/// File search and read exclude delegation. Existing contact resolution
/// checks only the human requester and does not grant file access.
pub(crate) async fn file_memory_scope(
    db: &mut PgConnection,
    agent: i32,
    work: Uuid,
    user: i32,
    strict: bool,
) -> Result<Option<(Option<Uuid>, Option<Uuid>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT contact_memory_item_id,topic_id FROM public.work
         WHERE id=$1 AND agent_id=$2 AND (requester_user_id=$3 OR
             (requester_user_id IS NULL AND contact_memory_item_id IS NULL))
           AND (NOT $4 OR requester_agent_id IS NULL OR requester_agent_id=$2)
           AND deleted_at IS NULL FOR SHARE",
    )
    .bind(work)
    .bind(agent)
    .bind(user)
    .bind(strict)
    .fetch_optional(db)
    .await
}

/// Independent requester check for consumers that need no contact details.
pub(crate) async fn file_memory_allowed(
    db: &mut PgConnection,
    agent: i32,
    work: Uuid,
    user: i32,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.work WHERE id=$1 AND agent_id=$2 AND deleted_at IS NULL
          AND (requester_user_id IS NULL OR requester_user_id=$3)
          AND (requester_agent_id IS NULL OR requester_agent_id=$2) FOR SHARE)",
    )
    .bind(work)
    .bind(agent)
    .bind(user)
    .fetch_one(db)
    .await
}
