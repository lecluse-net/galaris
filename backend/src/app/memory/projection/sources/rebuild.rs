//! Rebuild from canonical sources, independently of the automation queue.
//! A source and its recent cycles either all commit or all roll back.
use super::*;

pub(in crate::app::memory) async fn prune(
    db: &mut PgConnection,
) -> Result<(u64, u64), ProjectionError> {
    let obsolete:Vec<(Uuid,String,String,i32,bool)>=sqlx::query_as(
        "WITH active AS MATERIALIZED (
           SELECT 'agent' AS kind,'agent:'||a.id AS ref FROM public.agents a WHERE a.deleted_at IS NULL
           UNION ALL SELECT 'goal','goal:'||g.id FROM public.goals g WHERE g.deleted_at IS NULL
           UNION ALL SELECT 'goal_cycle','goal-cycle:'||c.id FROM public.goals g
           CROSS JOIN LATERAL (
                SELECT id FROM public.goal_cycles WHERE goal_id=g.id
                ORDER BY sequence DESC,id DESC LIMIT 100
           ) c WHERE g.deleted_at IS NULL
         )
         SELECT m.id,m.managed_source_kind,m.managed_source_ref,m.owner_agent_id,
           (m.managed_source_kind='goal_cycle' AND EXISTS (
              SELECT FROM public.goal_cycles c JOIN public.goals g ON g.id=c.goal_id
              WHERE c.memory_item_id=m.id AND g.deleted_at IS NULL
           ))
         FROM public.memory_items m
         WHERE m.source_managed AND m.deleted_at IS NULL AND m.managed_source_ref IS NOT NULL
           AND m.managed_source_kind IN ('agent','goal','goal_cycle')
           AND NOT EXISTS (SELECT FROM active WHERE kind=m.managed_source_kind AND ref=m.managed_source_ref)
         ORDER BY m.id FOR UPDATE OF m"
    ).fetch_all(&mut *db).await?;
    let mut stale = 0;
    let mut orphans = 0;
    for (id, kind, reference, owner, outside) in obsolete {
        let kind = match kind.as_str() {
            "agent" => "agent",
            "goal" => "goal",
            "goal_cycle" => "goal_cycle",
            _ => return Err(ProjectionError::Conflict),
        };
        Source {
            kind,
            reference,
            owner,
            pointer: Some(id),
        }
        .retire(db)
        .await?;
        if outside {
            stale += 1;
        } else {
            orphans += 1;
        }
    }
    Ok((stale, orphans))
}

pub(in crate::app::memory) async fn rebuild(
    pool: &PgPool,
    all: bool,
    recreate: bool,
) -> Result<Value, sqlx::Error> {
    let mut tx = pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await?;
    let (stale, orphans) = prune(&mut tx).await.map_err(|e| match e {
        ProjectionError::Storage(e) => e,
        ProjectionError::Conflict => {
            sqlx::Error::Protocol("Conflicting orphan memory projection".into())
        }
    })?;
    let sources = targets(&mut tx, all).await?;
    tx.commit().await?;
    let mut failures = Vec::new();
    let mut agents = 0;
    let mut goals = 0;
    let scanned = sources.iter().filter(|(k, _)| k == "agent").count();
    for (kind, id) in &sources {
        let mut tx = pool
            .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
            .await?;
        let source = json!({"source_kind":kind,"source_id":id});
        match sync(&mut tx, &source, recreate).await {
            Ok(()) => {
                tx.commit().await?;
                if kind == "agent" {
                    agents += 1;
                } else {
                    goals += 1;
                }
            }
            Err(error) => {
                tx.rollback().await?;
                let reason = match error {
                    ProjectionError::Conflict => "conflict".to_owned(),
                    ProjectionError::Storage(e) => e
                        .as_database_error()
                        .and_then(|d| d.code())
                        .map_or_else(|| "storage".to_owned(), |c| c.to_string()),
                };
                failures.push(format!("{kind}:{id} ({reason})"));
            }
        }
    }
    Ok(
        json!({"agents_scanned":scanned,"agents_synced":agents,"goals_scanned":sources.len()-scanned,"goals_synced":goals,
        "orphans_removed":orphans,"stale_cycles_removed":stale,"failures":failures}),
    )
}
pub(in crate::app::memory) async fn targets(
    db: &mut PgConnection,
    all: bool,
) -> Result<Vec<(String, String)>, sqlx::Error> {
    sqlx::query_as(
        "WITH stale AS MATERIALIZED (
            SELECT id FROM public.memory_items
            WHERE source_managed AND deleted_at IS NULL
            AND CASE WHEN pg_input_is_valid(metadata->>'projection_version','integer')
                     THEN (metadata->>'projection_version')::integer < 2 ELSE true END
         ), agents AS (
            SELECT id FROM public.agents WHERE deleted_at IS NULL AND
                ($1 OR memory_item_id IS NULL OR memory_item_id IN (SELECT id FROM stale))
         ), goals AS (
            SELECT g.id,g.created_at FROM public.goals g WHERE g.deleted_at IS NULL AND
                ($1 OR g.memory_item_id IS NULL OR g.memory_item_id IN (SELECT id FROM stale)
                 OR EXISTS (
                    SELECT FROM (SELECT memory_item_id FROM public.goal_cycles WHERE goal_id=g.id
                               ORDER BY sequence DESC,id DESC LIMIT 100) c WHERE c.memory_item_id IS NULL
                 ))
         )
         SELECT kind,reference FROM (
           SELECT 'agent' AS kind,id::text AS reference,id AS agent,NULL AS created FROM agents
           UNION ALL SELECT 'goal',id::text,NULL,created_at FROM goals
         ) targets ORDER BY kind,agent,created,reference"
    ).bind(all).fetch_all(db).await
}
