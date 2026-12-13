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
        let root = std::env::temp_dir().join(format!("legacy-memory-forget-{}", Uuid::new_v4()));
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
            user: None,
            agent,
            id: contact,
            source_ref: &format!("legacy-filter-fixture:{contact}"),
            title: "Contact synthétique".into(),
            metadata: json!({"display_name":"Contact synthétique"}),
            html: "Contact synthétique".into(),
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
    assert!(unlink_legacy_uuid(root, historical, None).unwrap());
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

pub(in crate::app::memory) async fn verify_storage(
    state: &crate::core::http::AppState,
    agent: i32,
    owner: i32,
    token: &str,
    client: &reqwest::Client,
    unconfigured: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::app::memory::CleanupRoots;
    use crate::core::storage::{file_key, retire_file_reference};

    let pool = &state.pool;
    prepare_cleanup_fixture(pool).await?;
    let legacy = Scratch::new()?;
    let managed = Scratch::new()?;
    let roots = CleanupRoots {
        legacy: legacy.0.clone(),
        managed: managed.0.clone(),
        legacy_binding: None,
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/api/memory/items", listener.local_addr()?);
    let routes = crate::app::memory::coexist_routes()
        .layer(axum::Extension(roots.clone()))
        .with_state(state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, routes).await });
    let erase = |base: &str, item| {
        client
            .delete(format!("{base}/{item}?actor_agent_id={agent}"))
            .bearer_auth(token)
    };

    let mut tx = pool.begin().await?;
    let [owned, shared, retired, broken] = std::array::from_fn(|_| Uuid::new_v4());
    let owned_path = legacy.file(owned)?;
    let shared_path = legacy.file(shared)?;
    let current = locator(&mut tx, agent, owner, owned, Some(shared)).await?;
    locator(&mut tx, agent, owner, Uuid::new_v4(), Some(shared)).await?;
    let inaccessible = locator(&mut tx, agent, owner, broken, None).await?;
    let sentinel = legacy.0.join("sentinel");
    fs::write(&sentinel, "Untouched")?;
    let link = legacy.locator(broken);
    fs::create_dir_all(link.parent().unwrap())?;
    symlink(&sentinel, &link)?;

    sqlx::query("INSERT INTO public.file_stores(id,code) VALUES(gen_random_uuid(),'disk') ON CONFLICT(code) DO NOTHING")
        .execute(&mut *tx).await?;
    let store: Uuid = sqlx::query_scalar("SELECT id FROM public.file_stores WHERE code='disk'")
        .fetch_one(&mut *tx)
        .await?;
    fs::write(managed.0.join(".store-uuid"), store.to_string())?;
    let alias = format!("document://{}/attachments/{retired}", Uuid::new_v4());
    managed_files::registered(&mut tx, &managed.0, retired, &alias).await?;
    assert_eq!(
        retire_file_reference(&mut tx, &managed.0, &alias, Some(owner))
            .await
            .unwrap(),
        [retired]
    );
    let managed_note = locator(&mut tx, agent, owner, retired, None).await?;
    for (table, key) in [("memory_items", "id"), ("memory_revisions", "item_id")] {
        sqlx::query(&format!(
            "UPDATE public.{table} SET content_hash=$2 WHERE {key}=$1"
        ))
        .bind(managed_note)
        .bind(digest(managed_files::CONTENT))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;

    assert_eq!(erase(unconfigured, current).send().await?.status(), 409);
    assert!(owned_path.is_file());
    for (item, expected) in [(current, 1), (managed_note, 1), (inaccessible, 0)] {
        let response: Value = erase(&endpoint, item)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        assert_eq!(
            response,
            json!({"memory_id":item,"resources_deleted":expected})
        );
    }
    assert!(!owned_path.exists());
    assert!(shared_path.is_file());
    assert!(!managed.0.join(file_key(retired)).exists());
    assert!(link.is_symlink());
    assert_eq!(fs::read_to_string(&sentinel)?, "Untouched");

    // Repair the synthetic legacy store and resume the exact pending receipt.
    let job: Uuid = sqlx::query_scalar(
        "UPDATE galaris_memory_runtime.storage_cleanup SET available_at=now()
         WHERE resource_ref=$1 AND status='pending' AND attempts=1 RETURNING id",
    )
    .bind(broken)
    .fetch_one(pool)
    .await?;
    fs::remove_file(link)?;
    let restored = legacy.file(broken)?;
    assert_eq!(
        roots.process_legacy(pool, Some(job)).await?,
        LegacyCleanup::Removed
    );
    assert_eq!(
        roots.process_legacy(pool, Some(job)).await?,
        LegacyCleanup::Idle
    );
    assert!(!restored.exists());
    assert_eq!(fs::read_to_string(sentinel)?, "Untouched");
    server.abort();
    Ok(())
}
