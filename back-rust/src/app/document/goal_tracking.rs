//! The Document checkpoint consumed by Goal judgement.

use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

#[derive(FromRow)]
pub(crate) struct GoalTrackingSnapshot {
    pub(crate) revision: i32,
    pub(crate) lock_version: i32,
    pub(crate) content: String,
}

/// Read the exact protected tracking Document as its live Agent owner.
/// The caller locks resource sharing before Goal/cycle/Work, then calls this
/// inside the same transaction so owner/archive and document policy stay live.
pub(crate) async fn load_goal_tracking_for_judgement(
    db: &mut PgConnection,
    goal: Uuid,
    agent: i32,
    document: Uuid,
) -> Result<Option<GoalTrackingSnapshot>, sqlx::Error> {
    // Ownership is already a live read grant. A third party grant cannot
    // substitute another Document (or another Goal) for this private input.
    sqlx::query_as(
        "SELECT d.revision,d.lock_version,d.content
         FROM public.documents d
         JOIN public.share_configs s ON s.id=d.share_id AND s.resource_kind='document'
         JOIN public.agents owner ON owner.id=d.owner_agent_id AND owner.deleted_at IS NULL
         WHERE d.id=$3 AND owner.id=$2 AND d.owner_user_id IS NULL
           AND d.deleted_at IS NULL AND s.deleted_at IS NULL
           AND d.deletion_protected AND d.metadata->>'goal_document_kind'='tracking'
           AND d.metadata->>'goal_id'=$1::uuid::text
           AND d.document_format='text' AND d.provider_code='native' AND d.storage_kind='text'
           AND d.content_type='text' AND d.media_type='text/html' AND d.content_profile_version=1
           AND d.content IS NOT NULL
         FOR SHARE OF d,s",
    )
    .bind(goal)
    .bind(agent)
    .bind(document)
    .fetch_optional(db)
    .await
}
