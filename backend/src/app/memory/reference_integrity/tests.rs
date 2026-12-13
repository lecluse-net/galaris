use sqlx::Acquire;
use uuid::Uuid;

use super::*;
use crate::{
    app::memory::router::tests::seed_agent,
    core::{database, settings::Settings},
};

#[test]
fn selects_only_definitions_requiring_memory_reference_preparation() {
    let active = Some("target");
    for (table_name, object_name, kind, target_definition, expected) in [
        (
            "memory_urls",
            "uq_memory_urls_node_url",
            DefinitionKind::Index,
            active,
            true,
        ),
        (
            "memory_items",
            "fk_memory_items_primary_url",
            DefinitionKind::ForeignKey,
            active,
            true,
        ),
        (
            "memory_usages",
            "memory_usages_work_id_fkey",
            DefinitionKind::ForeignKey,
            active,
            true,
        ),
        (
            "memory_usages",
            "memory_usages_work_id_fkey",
            DefinitionKind::ForeignKey,
            None,
            false,
        ),
        (
            "memory_usages",
            "ix_memory_usages_work_id",
            DefinitionKind::Index,
            active,
            false,
        ),
        (
            "memory_items",
            "memory_items_owner_agent_id_fkey",
            DefinitionKind::ForeignKey,
            active,
            false,
        ),
    ] {
        assert_eq!(
            activates(&DefinitionChange {
                table_name,
                object_name,
                kind,
                live_definition: Some("current"),
                target_definition,
            }),
            expected,
        );
    }
}

async fn node(db: &mut PgConnection, agent: i32, primary: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO public.memory_items(id,owner_agent_id,resource_id,primary_url,content_hash)
         VALUES(gen_random_uuid(),$1,'synthetic',$2,repeat('0',64)) RETURNING id",
    )
    .bind(agent)
    .bind(primary)
    .fetch_one(db)
    .await
}

async fn location(
    db: &mut PgConnection,
    id: Uuid,
    item: Uuid,
    url: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO public.memory_urls(id,memory_node_id,url) VALUES($1,$2,$3)")
        .bind(id)
        .bind(item)
        .bind(url)
        .execute(db)
        .await?;
    Ok(())
}

async fn catalog(
    db: &mut PgConnection,
    agent: i32,
    location: Uuid,
    uri: &str,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO public.file_catalog_entries
           (id,agent_id,binding_stamp,runtime,uri,uri_key,generation,descriptor,notes,enrichment_text,
            present,operation_started_at,last_seen_at,memory_url_id)
         VALUES(gen_random_uuid(),$1,'fixture','console',$2,$2,1,'{}','','',true,now(),now(),$3)
         RETURNING id",
    )
    .bind(agent)
    .bind(uri)
    .bind(location)
    .fetch_one(db)
    .await
}

async fn catalog_location(db: &mut PgConnection, id: Uuid) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT memory_url_id FROM public.file_catalog_entries WHERE id=$1")
        .bind(id)
        .fetch_one(db)
        .await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_reference_preparation_preserves_urls_usage_and_replay()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    // Keep both fixture data and DDL in the outer rollback so the ordinary
    // disposable Rust integration runner can continue on its original schema.
    sqlx::raw_sql(
        "SET CONSTRAINTS ALL IMMEDIATE;
         ALTER TABLE public.memory_items DROP CONSTRAINT fk_memory_items_primary_url;
         DROP INDEX public.uq_memory_urls_node_url;
         ALTER TABLE public.memory_urls DROP CONSTRAINT ck_memory_urls_nonempty;
         ALTER TABLE public.memory_usages DROP CONSTRAINT memory_usages_work_id_fkey;
         ALTER TABLE public.memory_usages RENAME COLUMN work_id TO task_id;
         ALTER TABLE public.work RENAME TO tasks;
         CREATE SCHEMA IF NOT EXISTS galaris_migration;
         DROP TABLE IF EXISTS galaris_migration.memory_usage_orphan_tasks;
         CREATE TABLE galaris_migration.memory_usage_orphan_tasks
             (usage_id uuid PRIMARY KEY,task_ref uuid NOT NULL);",
    )
    .execute(&mut *tx)
    .await?;
    let (agent, _, _) = seed_agent(&mut tx).await?;
    let first = node(&mut tx, agent, "console://primary").await?;
    let second = node(&mut tx, agent, "   ").await?;
    let lower = Uuid::from_u128(21);
    let higher = Uuid::from_u128(22);
    let blank = Uuid::from_u128(23);
    location(&mut tx, lower, first, "console://copy").await?;
    location(&mut tx, higher, first, "console://copy").await?;
    location(&mut tx, blank, second, "   ").await?;
    let duplicate_entry = catalog(&mut tx, agent, higher, "console://copy").await?;
    let empty_entry = catalog(&mut tx, agent, blank, "console://empty-fixture").await?;

    let live_work: Uuid = sqlx::query_scalar(
        "INSERT INTO public.tasks(id,label,status,ai,cost,data)
         VALUES(gen_random_uuid(),'Synthetic memory reference','SUCCESS',true,0,'{}') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await?;
    let missing_task = Uuid::new_v4();
    let unknown_usage: Uuid = sqlx::query_scalar(
        "INSERT INTO public.memory_usages(id,item_id,agent_id,task_id,access_kind)
         VALUES(gen_random_uuid(),$1,$2,$3,'read') RETURNING id",
    )
    .bind(first)
    .bind(agent)
    .bind(missing_task)
    .fetch_one(&mut *tx)
    .await?;
    let known_usage: Uuid = sqlx::query_scalar(
        "INSERT INTO public.memory_usages(id,item_id,agent_id,task_id,access_kind)
         VALUES(gen_random_uuid(),$1,$2,$3,'search') RETURNING id",
    )
    .bind(first)
    .bind(agent)
    .bind(live_work)
    .fetch_one(&mut *tx)
    .await?;
    let prior_usage = Uuid::new_v4();
    let prior_ref = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO galaris_migration.memory_usage_orphan_tasks(usage_id,task_ref)
         VALUES($1,$2),($3,$4)",
    )
    .bind(prior_usage)
    .bind(prior_ref)
    .bind(unknown_usage)
    .bind(Uuid::new_v4())
    .execute(&mut *tx)
    .await?;
    assert!(!repair(&mut tx, false).await?);
    let mut rejected = tx.begin().await?;
    assert!(matches!(
        repair(&mut rejected, true).await,
        Err(DbAdminError::Message(_))
    ));
    rejected.rollback().await?;
    assert_eq!(
        catalog_location(&mut tx, duplicate_entry).await?,
        Some(higher)
    );
    sqlx::query("DELETE FROM galaris_migration.memory_usage_orphan_tasks WHERE usage_id=$1")
        .bind(unknown_usage)
        .execute(&mut *tx)
        .await?;

    let mut trial = tx.begin().await?;
    assert!(repair(&mut trial, true).await?);
    assert_eq!(
        catalog_location(&mut trial, duplicate_entry).await?,
        Some(lower)
    );
    trial.rollback().await?;
    assert!(!repair(&mut tx, false).await?);
    assert_eq!(
        catalog_location(&mut tx, duplicate_entry).await?,
        Some(higher)
    );

    for _ in 0..2 {
        assert!(repair(&mut tx, true).await?);
        assert!(repair(&mut tx, false).await?);
        assert_eq!(
            catalog_location(&mut tx, duplicate_entry).await?,
            Some(lower)
        );
        assert_eq!(catalog_location(&mut tx, empty_entry).await?, None);
        let locations: Vec<String> = sqlx::query_scalar(
            "SELECT url FROM public.memory_urls WHERE memory_node_id=$1 ORDER BY url",
        )
        .bind(first)
        .fetch_all(&mut *tx)
        .await?;
        assert_eq!(locations, ["console://copy", "console://primary"]);
        let blank_preserved: bool = sqlx::query_scalar(
            "SELECT primary_url IS NULL AND NOT EXISTS(SELECT FROM public.memory_urls WHERE memory_node_id=$1)
             FROM public.memory_items WHERE id=$1",
        )
        .bind(second)
        .fetch_one(&mut *tx)
        .await?;
        assert!(blank_preserved);
        let orphan: Option<Uuid> =
            sqlx::query_scalar("SELECT task_id FROM public.memory_usages WHERE id=$1")
                .bind(unknown_usage)
                .fetch_one(&mut *tx)
                .await?;
        assert_eq!(orphan, None);
        let valid: Uuid =
            sqlx::query_scalar("SELECT task_id FROM public.memory_usages WHERE id=$1")
                .bind(known_usage)
                .fetch_one(&mut *tx)
                .await?;
        assert_eq!(valid, live_work);
        let archived: Vec<(Uuid, Uuid)> =
            sqlx::query_as("SELECT id,task_ref FROM galaris_migration.memory_usage_orphan_tasks")
                .fetch_all(&mut *tx)
                .await?;
        assert_eq!(archived.len(), 2);
        assert!(archived.contains(&(unknown_usage, missing_task)));
        assert!(archived.contains(&(prior_usage, prior_ref)));
    }

    // The Work action has renamed the original table/column. A later real
    // Work FK delta must still archive a newly encountered historical orphan.
    sqlx::raw_sql(
        "ALTER TABLE public.tasks RENAME TO work;
         ALTER TABLE public.memory_usages RENAME COLUMN task_id TO work_id;",
    )
    .execute(&mut *tx)
    .await?;
    let missing_work = Uuid::new_v4();
    sqlx::query("UPDATE public.memory_usages SET work_id=$2 WHERE id=$1")
        .bind(unknown_usage)
        .bind(missing_work)
        .execute(&mut *tx)
        .await?;
    // Use a different Usage id; the archive of the first observation remains immutable.
    let modern_usage: Uuid = sqlx::query_scalar(
        "UPDATE public.memory_usages SET id=gen_random_uuid() WHERE id=$1 RETURNING id",
    )
    .bind(unknown_usage)
    .fetch_one(&mut *tx)
    .await?;
    assert!(!repair(&mut tx, false).await?);
    assert!(repair(&mut tx, true).await?);
    let snapshot: (Option<Uuid>, Uuid, Uuid) = sqlx::query_as(
        "SELECT usage.work_id,audit.task_ref,valid.work_id FROM public.memory_usages usage
         JOIN galaris_migration.memory_usage_orphan_tasks audit ON audit.id=usage.id
         JOIN public.memory_usages valid ON valid.id=$2 WHERE usage.id=$1",
    )
    .bind(modern_usage)
    .bind(known_usage)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(snapshot, (None, missing_work, live_work));
    tx.rollback().await?;
    Ok(())
}
