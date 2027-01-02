//! The goal owner must own the protected tracking Document. Only export
//! the fields needed by its private Memory projection.
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

pub async fn detail(
    db: &mut PgConnection,
    id: Uuid,
) -> Result<Option<(i32, Option<Uuid>, bool, Value)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT g.agent_id,g.memory_item_id,g.deleted_at IS NOT NULL,
            jsonb_build_object('id',g.id,'title',g.title,'description',g.description,
              'tracking',d.content,'revision',g.revision,'status',g.status,
              'agent',jsonb_build_object('id',a.id,'first_name',a.first_name,'last_name',a.last_name),
              'referrer_type',g.referrer_type,'referrer_name',g.referrer_display_name,'platform',g.referrer_platform,
              'referrer',jsonb_build_object('id',g.referrer_agent_id,'first_name',r.first_name,'last_name',r.last_name),
              'delay',g.cycle_delay_seconds,'next_cycle_at',g.next_cycle_at,'completed_at',g.completed_at,
              'pause_reason',g.pause_reason,'last_error',g.last_error,'created_at',g.created_at,'updated_at',g.updated_at)
         FROM public.goals g
         JOIN public.agents a ON a.id=g.agent_id
         LEFT JOIN public.agents r ON r.id=g.referrer_agent_id AND r.deleted_at IS NULL
         LEFT JOIN public.documents d ON d.id=g.tracking_document_id AND d.owner_agent_id=g.agent_id
           AND d.deletion_protected AND d.deleted_at IS NULL AND d.content IS NOT NULL AND d.media_type='text/html'
         WHERE g.id=$1 AND (g.deleted_at IS NOT NULL OR a.deleted_at IS NULL)
         FOR UPDATE OF g FOR SHARE OF a"
    ).bind(id).fetch_optional(db).await
}

pub async fn attach(db: &mut PgConnection, id: Uuid, item: Option<Uuid>) -> Result<(), sqlx::Error> {
    // Derived references do not revise a Goal or invalidate its open editor.
    sqlx::query(
        "UPDATE public.goals SET memory_item_id=$2 WHERE id=$1 AND memory_item_id IS DISTINCT FROM $2",
    )
    .bind(id)
    .bind(item)
    .execute(db)
    .await?;
    Ok(())
}

// Read-only relation for set operations in the caller's snapshot. Keep the
// physical tables, deletion predicate and pointer columns private to Goal.
pub const ACTIVE: &str = "(SELECT id, agent_id, tracking_document_id, revision,
    created_at, memory_item_id AS item_id FROM public.goals WHERE deleted_at IS NULL)";
