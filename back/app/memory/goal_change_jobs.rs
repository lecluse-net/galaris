//! Durable request to refresh the Memory projection of a changed Goal.

use galaris_database::{Error, PgConnection, query};

/// Enqueue the existing fail-open observer after its Goal mutation commits.
/// A separate nonce allows every committed source change to be observed.
pub async fn enqueue_goal_update(db: &mut PgConnection, goal: &str) -> Result<(), Error> {
    query(
        "INSERT INTO public.memory_automation_jobs (id,kind,idempotency_key,payload)
         VALUES (pg_catalog.gen_random_uuid(),'source_projection',
              encode(sha256(convert_to('source_projection:goal:' || $1 || ':upsert:' ||
                    pg_catalog.gen_random_uuid()::text,'UTF8')),'hex'),
              jsonb_build_object('source_kind','goal','source_id',$1::text,'action','upsert'))",
    ).bind(goal).execute(db).await?;
    Ok(())
}

/// Stage the existing source-projection job without changing its worker
/// contract. Each decided cycle is an immutable deduplication identity.
pub async fn stage_forced_cycle(
    db: &mut PgConnection,
    goal: &str,
    cycle: &str,
) -> Result<(), Error> {
    query(
        "INSERT INTO public.memory_automation_jobs (id,kind,idempotency_key,payload)
         VALUES (pg_catalog.gen_random_uuid(),'source_projection',
              encode(sha256(convert_to('source_projection:goal:' || $1 || ':forced_cycle:' || $2,'UTF8')),'hex'),
              jsonb_build_object('source_kind','goal','source_id',$1::text,'action','upsert'))
         ON CONFLICT (idempotency_key) DO NOTHING",
    ).bind(goal).bind(cycle).execute(db).await?;
    Ok(())
}
