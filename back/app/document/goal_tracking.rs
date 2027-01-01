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

/// Transfer the protected tracking document before the Goal's first cycle.
/// The caller holds the sharing lock, both agent locks and the Goal row.
pub(crate) async fn transfer_goal_tracking(
    db: &mut PgConnection,
    goal: Uuid,
    document: Uuid,
    previous: i32,
    next: i32,
) -> Result<(), crate::core::http::ApiError> {
    use super::manager_projection::{DocumentOwner, OwnerTransfer, transfer_documents};
    use crate::core::http::ApiError;
    let conflict = || {
        ApiError::new(
            axum::http::StatusCode::CONFLICT,
            "Tracking document ownership changed.",
        )
    };
    let checkpoint = load_goal_tracking_for_judgement(db, goal, previous, document)
        .await?
        .ok_or_else(conflict)?;
    let (old_manager, new_manager): (Option<i32>, Option<i32>) = sqlx::query_as(
        "SELECT a.user_id,b.user_id FROM public.agents a CROSS JOIN public.agents b
         WHERE a.id=$1 AND b.id=$2 AND a.deleted_at IS NULL AND b.deleted_at IS NULL",
    )
    .bind(previous)
    .bind(next)
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(conflict)?;
    transfer_documents(
        db,
        &[OwnerTransfer {
            document,
            previous_manager: old_manager,
            owner: DocumentOwner::Agent {
                id: next,
                manager: new_manager,
            },
            editor: None,
        }],
    )
    .await?;
    sqlx::query(
        "UPDATE public.documents SET lock_version=greatest(lock_version,$2+1),
        updated_at=statement_timestamp() WHERE id=$1",
    )
    .bind(document)
    .bind(checkpoint.lock_version)
    .execute(&mut *db)
    .await?;
    crate::core::websocket::notify(db, crate::app::document::events::INVALIDATED, None, serde_json::json!({})).await?;
    Ok(())
}
