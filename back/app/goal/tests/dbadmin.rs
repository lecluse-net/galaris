use crate::app::goal::fixtures::{agent, goal};
use crate::core::{database, settings::Settings};
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires an empty disposable PostgreSQL database named dbadmin_goal_test"]
async fn retire_cycle_memory_pointer() -> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "dbadmin_goal_test");
    let pool = database::pool(&settings.database);
    let sync = || Box::pin(crate::modules::database::synchronize(&pool, &settings, "test", false));
    let fresh = sync().await?;
    assert_eq!(fresh.verdict, "converged", "{:?}", fresh.issues);
    let owner = agent(&pool).await;
    let objective = goal(&pool, owner, None, "ACTIVE", Some(600)).await;

    sqlx::raw_sql(
        "ALTER TABLE goal_cycles ADD COLUMN memory_item_id uuid
             CONSTRAINT fk_goal_cycles_memory_item_id REFERENCES memory_items(id) ON DELETE SET NULL,
             ADD COLUMN local_note text;
         CREATE UNIQUE INDEX ix_goal_cycles_memory_item_id ON goal_cycles(memory_item_id)",
    )
    .execute(&pool)
    .await?;
    let item: Uuid = sqlx::query_scalar(
        "INSERT INTO memory_items
            (id,owner_agent_id,resource_id,content_hash,media_type,content)
         VALUES (gen_random_uuid(),$1,gen_random_uuid()::text,repeat('0',64),'text/html','Synthetic')
         RETURNING id",
    )
    .bind(owner)
    .fetch_one(&pool)
    .await?;
    let cycle: Uuid = sqlx::query_scalar(
        "INSERT INTO goal_cycles(id,goal_id,sequence,progress_summary,memory_item_id,local_note)
         VALUES (gen_random_uuid(),$1,1,'Original report',$2,'Local') RETURNING id",
    )
    .bind(objective)
    .bind(item)
    .fetch_one(&pool)
    .await?;

    for pass in 0..2 {
        let result = sync().await?;
        assert_eq!(result.verdict, "converged", "{:?}", result.issues);
        assert_eq!(result.schema_changed, pass == 0);
        assert!(sqlx::query_scalar::<_, bool>(
            "SELECT NOT EXISTS (SELECT FROM information_schema.columns WHERE table_schema='public'
                    AND table_name='goal_cycles' AND column_name='memory_item_id')
                AND to_regclass('public.ix_goal_cycles_memory_item_id') IS NULL
                AND NOT EXISTS (SELECT FROM pg_constraint WHERE conrelid='goal_cycles'::regclass
                    AND conname='fk_goal_cycles_memory_item_id')
                AND EXISTS (SELECT FROM goal_cycles c JOIN goals g ON g.id=c.goal_id
                    WHERE c.id=$1 AND g.id=$2 AND g.memory_item_id IS NULL
                    AND c.progress_summary='Original report' AND c.local_note='Local')
                AND EXISTS (SELECT FROM memory_items WHERE id=$3)",
        )
        .bind(cycle)
        .bind(objective)
        .bind(item)
        .fetch_one(&pool)
        .await?);
    }
    Ok(())
}
