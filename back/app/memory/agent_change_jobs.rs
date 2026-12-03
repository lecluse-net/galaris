//! Queue the existing Agent profile refresh when its creation commits.

use galaris_database::{Error, PgConnection, query};

pub async fn enqueue_agent_update(db: &mut PgConnection, agent: i32) -> Result<(), Error> {
    query(
        "INSERT INTO public.memory_automation_jobs (id,kind,idempotency_key,payload)
         VALUES (pg_catalog.gen_random_uuid(),'source_projection',
              encode(sha256(convert_to('source_projection:agent:' || $1::integer::text || ':upsert:' ||
                    pg_catalog.gen_random_uuid()::text,'UTF8')),'hex'),
              jsonb_build_object('source_kind','agent','source_id',$1::integer::text,'action','upsert'))",
    )
    .bind(agent)
    .execute(db)
    .await?;
    Ok(())
}
