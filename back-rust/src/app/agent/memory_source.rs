//! Professional fields only. Runtime, credentials and manager identity never
//! enter the durable profile. Lock the owner until its pointer is attached.
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

pub(crate) async fn profile(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<(Option<Uuid>, bool, Value)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT a.memory_item_id,a.deleted_at IS NOT NULL,
            jsonb_build_object('id',a.id,'code',a.code,'first_name',a.first_name,'last_name',a.last_name,
              'title',t.label,'job_title',a.job_title,'job_description',a.job_description,
              'personality',a.personality,'driver',a.agent_driver,'created_at',a.created_at,
              'updated_at',a.updated_at,'teams',(SELECT string_agg(g.name,', ' ORDER BY g.id)
                 FROM public.agent_teams m JOIN public.agent_groups g ON g.id=m.team_id
                 WHERE m.agent_id=a.id AND g.deleted_at IS NULL))
         FROM public.agents a LEFT JOIN public.titles t ON t.id=a.title_id
         WHERE a.id=$1 FOR UPDATE OF a",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

pub(crate) async fn attach(db: &mut PgConnection, id: i32, item: Option<Uuid>) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.agents SET memory_item_id=$2 WHERE id=$1 AND memory_item_id IS DISTINCT FROM $2",
    )
    .bind(id)
    .bind(item)
    .execute(db)
    .await?;
    Ok(())
}
