use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
};

use super::*;
use crate::{
    app::memory::{LegacyCleanup, process_legacy_cleanup},
    core::storage::unlink_legacy_uuid,
};

pub(super) struct Scratch(pub(super) PathBuf);

impl Scratch {
    pub(super) fn new() -> std::io::Result<Self> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|root| root.is_absolute())
            .ok_or_else(|| std::io::Error::other("An absolute test HOME is required"))?;
        let parent = home.join(".codex/tmp/assistant");
        fs::create_dir_all(&parent)?;
        let root = parent.join(format!("legacy-memory-forget-{}", Uuid::new_v4()));
        fs::create_dir(&root)?;
        Ok(Self(root))
    }

    fn locator(&self, id: Uuid) -> PathBuf {
        let id = id.to_string();
        self.0.join(&id[..2]).join(id)
    }

    fn file(&self, id: Uuid) -> std::io::Result<PathBuf> {
        let path = self.locator(id);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(&path, "Synthetic immutable payload")?;
        Ok(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn no_external_references(_: &mut PgConnection, _: i32, _: Uuid) -> Result<(), sqlx::Error> {
    Ok(())
}

async fn locator(
    db: &mut PgConnection,
    agent: i32,
    user: i32,
    id: Uuid,
    older: Option<Uuid>,
) -> Result<Uuid, sqlx::Error> {
    let item = items::create(db, agent, user, &draft("Souvenir synthétique"), false).await?;
    sqlx::query("UPDATE public.memory_items SET resource_id=$2,content=NULL WHERE id=$1")
        .bind(item)
        .bind(id.to_string())
        .execute(&mut *db)
        .await?;
    sqlx::query("UPDATE public.memory_revisions SET resource_id=$2,content=NULL WHERE item_id=$1")
        .bind(item)
        .bind(older.unwrap_or(id).to_string())
        .execute(db)
        .await?;
    Ok(item)
}

#[tokio::test]
#[ignore = "requires synchronized disposable Rust integration PostgreSQL and synthetic scratch"]
async fn postgres_memory_contact_forget_purges_only_committed_owned_legacy_resources()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    prepare_cleanup_fixture(&pool).await?;
    let scratch = Scratch::new()?;
    let root: &Path = &scratch.0;
    let mut tx = pool.begin().await?;
    let (agent, owner, email) = seed_agent(&mut tx).await?;
    let role = role(&mut tx, owner, &["CONTACT_EDIT", "MEMORY_EDIT"], true).await?;
    let editor = actor(owner, email, role);
    let contact = Uuid::new_v4();
    sync_contact_projection(
        &mut tx,
        ContactProjection {
            agent,
            id: contact,
            source_ref: &format!("legacy-filter-fixture:{contact}"),
            title: "Contact synthétique".into(),
            metadata: json!({"display_name":"Contact synthétique"}),
            search_text: "Contact synthétique".into(),
            keywords: Vec::new(),
        },
        true,
    )
    .await?;
    let contact_ref: String =
        sqlx::query_scalar("SELECT resource_id FROM public.memory_items WHERE id=$1")
            .bind(contact)
            .fetch_one(&mut *tx)
            .await?;
    let contact_bytes = Uuid::parse_str(&contact_ref)?;
    let owned = Uuid::new_v4();
    let historical = Uuid::new_v4();
    let shared = Uuid::new_v4();
    let archived = Uuid::new_v4();
    let symlinked = Uuid::new_v4();
    let unrelated = Uuid::new_v4();
    for (index, (current, older)) in [
        (owned, Some(historical)),
        (shared, None),
        (archived, None),
        (symlinked, None),
    ]
    .into_iter()
    .enumerate()
    {
        let item = locator(&mut tx, agent, owner, current, older).await?;
        seal(&mut tx, agent, contact, item, &format!("fixture:{index}")).await?;
    }
    let survivor = locator(&mut tx, agent, owner, unrelated, Some(shared)).await?;
    sqlx::query("CREATE SCHEMA IF NOT EXISTS galaris_migration")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS galaris_migration.memory_text_contents (
          table_name text NOT NULL,row_key uuid NOT NULL,resource_ref text NOT NULL,
          content text NOT NULL,sha256 text NOT NULL,size_bytes bigint NOT NULL,
          created_at timestamptz NOT NULL DEFAULT now(),PRIMARY KEY(table_name,row_key))",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO galaris_migration.memory_text_contents
          (table_name,row_key,resource_ref,content,sha256,size_bytes)
         VALUES('memory_revisions',$1,$2,'Synthetic archive',$3,17)",
    )
    .bind(archived)
    .bind(archived.to_string())
    .bind(digest("Synthetic archive"))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    for id in [
        owned,
        historical,
        shared,
        archived,
        unrelated,
        contact_bytes,
    ] {
        scratch.file(id)?;
    }
    let sentinel = root.join("fixture-sentinel");
    fs::write(&sentinel, "Synthetic unrelated bytes")?;
    let link = scratch.locator(symlinked);
    fs::create_dir_all(link.parent().unwrap())?;
    symlink(&sentinel, &link)?;

    let mut trial = pool.begin().await?;
    let preview =
        forget_contact_memories(&mut trial, &editor, contact, no_external_references).await?;
    assert_eq!(preview.legacy_cleanup_jobs.len(), 6);
    for job in preview.legacy_cleanup_jobs {
        assert_eq!(
            process_legacy_cleanup(&pool, root, Some(job)).await?,
            LegacyCleanup::Idle,
        );
    }
    assert!(scratch.locator(owned).is_file() && scratch.locator(historical).is_file());
    trial.rollback().await?;
    let mut tx = pool.begin().await?;
    let result = forget_contact_memories(&mut tx, &editor, contact, no_external_references).await?;
    assert_eq!(
        (result.forgotten_memories, result.resources_deleted),
        (4, 0)
    );
    assert_eq!(result.legacy_cleanup_jobs.len(), 6);
    tx.commit().await?;

    let jobs: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT id,resource_ref FROM galaris_memory_runtime.storage_cleanup WHERE id=ANY($1)",
    )
    .bind(&result.legacy_cleanup_jobs)
    .fetch_all(&pool)
    .await?;
    let job_for = |id: Uuid| jobs.iter().find(|(_, value)| *value == id).unwrap().0;
    assert_eq!(
        process_legacy_cleanup(&pool, root, Some(job_for(owned))).await?,
        LegacyCleanup::Removed,
    );
    assert_eq!(
        process_legacy_cleanup(&pool, root, Some(job_for(contact_bytes))).await?,
        LegacyCleanup::Removed,
    );
    // Simulate process loss after unlink/fsync but before recording completion.
    assert!(unlink_legacy_uuid(root, historical).unwrap());
    assert_eq!(
        process_legacy_cleanup(&pool, root, Some(job_for(historical))).await?,
        LegacyCleanup::Absent,
    );
    assert_eq!(
        process_legacy_cleanup(&pool, root, Some(job_for(historical))).await?,
        LegacyCleanup::Idle,
    );
    for id in [shared, archived] {
        assert_eq!(
            process_legacy_cleanup(&pool, root, Some(job_for(id))).await?,
            LegacyCleanup::Retained,
        );
        assert!(scratch.locator(id).is_file());
    }
    assert_eq!(
        process_legacy_cleanup(&pool, root, Some(job_for(symlinked))).await?,
        LegacyCleanup::Deferred,
    );
    assert!(link.is_symlink());
    assert_eq!(fs::read_to_string(&sentinel)?, "Synthetic unrelated bytes");
    assert!(scratch.locator(unrelated).is_file());
    let revisions: Vec<String> =
        sqlx::query_scalar("SELECT resource_id FROM public.memory_revisions WHERE item_id=$1")
            .bind(survivor)
            .fetch_all(&pool)
            .await?;
    assert_eq!(revisions, [shared.to_string()]);
    assert!(!scratch.locator(owned).exists());
    assert!(!scratch.locator(contact_bytes).exists());
    assert!(!scratch.locator(historical).exists());
    let mut retry = pool.begin().await?;
    assert!(matches!(
        forget_contact_memories(&mut retry, &editor, contact, must_not_clear).await,
        Err(ContactForgetError::NotFound)
    ));
    retry.rollback().await?;
    Ok(())
}
