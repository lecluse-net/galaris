use std::{fs, path::PathBuf, time::Duration};

use sha2::{Digest, Sha256};

use super::*;

const BYTES: &[u8] = b"synthetic immutable attachment";

struct FixtureRoot(PathBuf);

impl FixtureRoot {
    fn new(store: Uuid) -> Self {
        // Cargo's isolated target directory also works when no scratch mount was
        // passed by a developer running the disposable PostgreSQL test.
        let parent = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .filter(|path| !path.starts_with("/tmp") && !path.starts_with("/var/tmp"))
            .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("target"));
        let root = parent.join(format!("storage-lifecycle-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join(".store-uuid"), store.to_string()).unwrap();
        Self(root)
    }

    fn path(&self, id: Uuid) -> PathBuf {
        self.0.join(file_key(id))
    }
}

impl Drop for FixtureRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn pool_and_root() -> (PgPool, FixtureRoot) {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    sqlx::query("INSERT INTO public.file_stores(id,code) VALUES(gen_random_uuid(),'disk') ON CONFLICT(code) DO NOTHING")
        .execute(&pool).await.unwrap();
    let store = sqlx::query_scalar("SELECT id FROM public.file_stores WHERE code='disk'")
        .fetch_one(&pool)
        .await
        .unwrap();
    (pool, FixtureRoot::new(store))
}

async fn registered(pool: &PgPool, root: &FixtureRoot, aliases: &[String]) -> Uuid {
    let id = Uuid::new_v4();
    register_with_id(pool, root, id, aliases).await;
    id
}

async fn register_with_id(pool: &PgPool, root: &FixtureRoot, id: Uuid, aliases: &[String]) {
    let path = root.path(id);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, BYTES).unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO public.files(id,name,media_type,size_bytes,sha256,backend,storage_key)
        VALUES($1,'Synthetic file','text/plain',$2,$3,'disk',$4)",
    )
    .bind(id)
    .bind(BYTES.len() as i64)
    .bind(hex::encode(Sha256::digest(BYTES)))
    .bind(file_key(id))
    .execute(&mut *tx)
    .await
    .unwrap();
    for alias in aliases {
        sqlx::query(
            "INSERT INTO public.file_aliases(id,file_id,uri) VALUES(gen_random_uuid(),$1,$2)",
        )
        .bind(id)
        .bind(alias)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
}

async fn state(pool: &PgPool, id: Uuid) -> (bool, bool, i64, i64) {
    sqlx::query_as(
        "SELECT deleted_at IS NOT NULL,purged_at IS NOT NULL,
        (SELECT count(*) FROM public.file_aliases a WHERE a.file_id=f.id),
        (SELECT count(*) FROM public.file_derivatives d WHERE d.file_id=f.id)
        FROM public.files f WHERE f.id=$1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn clear(pool: &PgPool, ids: &[Uuid]) {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("DELETE FROM public.file_aliases WHERE file_id=ANY($1)")
        .bind(ids)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("DELETE FROM public.files WHERE id=ANY($1)")
        .bind(ids)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and a synthetic file store"]
async fn postgres_storage_purges_only_committed_unreferenced_tombstones_and_recovers() {
    let (pool, root) = pool_and_root().await;
    let group = Uuid::new_v4();
    let prefix = format!("document://{group}/attachments_%/");
    let shared_aliases = [
        format!("{prefix}shared"),
        format!("archive-file://{group}/shared"),
        format!("agent-file://{group}/shared"),
    ];
    let shared = registered(&pool, &root, &shared_aliases).await;
    let retired_alias = format!("{prefix}retired");
    let retired = registered(&pool, &root, &[retired_alias.clone()]).await;
    let adjacent = registered(
        &pool,
        &root,
        &[format!("document://{group}/attachmentsxy/other")],
    )
    .await;
    use crate::core::storage::{
        DerivativeWrite::{ChangedPayload, NewFingerprint}, FileRegistration, derivative,
        derivative_status, lock_manifest, store_derivative,
    };
    let hash = hex::encode(Sha256::digest(BYTES));
    // One conflicting alias aborts the entire batch. Neither fresh manifest
    // may survive a failed import and the existing owner stays authoritative.
    let new_file = |id| FileRegistration {
        id,
        name: "Batch fixture",
        media_type: "text/plain",
        size_bytes: BYTES.len() as u64,
        sha256: &hash,
        created_by: None,
    };
    let fresh = [Uuid::new_v4(), Uuid::new_v4()];
    let batch = [
        (new_file(fresh[0]), format!("{prefix}fresh")),
        (new_file(fresh[1]), shared_aliases[0].clone()),
    ];
    let mut tx = pool.begin().await.unwrap();
    let conflict = FileRegistration::register_many(&mut tx, &batch).await.unwrap_err();
    assert!(conflict.as_database_error().is_some_and(|e| e.is_unique_violation()));
    tx.rollback().await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    for file in fresh {
        assert!(lock_manifest(&mut tx, file).await.unwrap().is_none());
    }
    assert!(lock_manifest(&mut tx, shared).await.unwrap().is_some());
    let payload = serde_json::json!({"page": 1});
    let changed = serde_json::json!({"page": 2});
    let first = store_derivative(&mut tx, shared, "fixture", &hash, &payload, NewFingerprint)
        .await.unwrap().unwrap();
    assert!(derivative_status(&mut tx, shared, Some("fixture")).await.unwrap().3);
    assert!(store_derivative(&mut tx, shared, "fixture", &hash, &changed, NewFingerprint)
        .await.unwrap().is_none());
    assert_eq!(derivative(&mut tx, shared, "fixture", &hash, 100).await.unwrap(), Some(payload));
    assert_eq!(store_derivative(&mut tx, shared, "fixture", &hash, &changed, ChangedPayload)
        .await.unwrap(), Some(first));
    assert!(store_derivative(&mut tx, shared, "fixture", &hash, &changed, ChangedPayload)
        .await.unwrap().is_none());
    assert!(derivative(&mut tx, shared, "fixture", &hash, 2).await.unwrap().is_none());
    tx.commit().await.unwrap();

    let mut tx = pool.begin().await.unwrap();
    assert!(matches!(
        retire_file_references(&mut tx, &root.0, "document://", None).await,
        Err(PurgeError::InvalidReference)
    ));
    assert_eq!(
        retire_file_reference(&mut tx, &root.0, &retired_alias, None)
            .await
            .unwrap(),
        [retired]
    );
    assert_eq!(fs::read(root.path(retired)).unwrap(), BYTES);
    tx.rollback().await.unwrap();
    assert_eq!(state(&pool, retired).await, (false, false, 1, 0));

    let mut tx = pool.begin().await.unwrap();
    let mut exact = [
        (shared, shared_aliases[0].clone()),
        (shared, retired_alias.clone()),
    ];
    assert!(matches!(
        retire_aliases(&mut tx, &root.0, &exact, None).await,
        Err(PurgeError::InvalidReference)
    ));
    // A mismatched second entry cannot remove the first alias. After
    // correcting it, the shared file still has two independent references.
    exact[1].0 = retired;
    assert_eq!(retire_aliases(&mut tx, &root.0, &exact, None).await.unwrap(), [retired]);
    tx.rollback().await.unwrap();
    assert_eq!(state(&pool, shared).await, (false, false, 3, 1));
    assert_eq!(
        purge_retired_file(&pool, &root.0, retired).await.unwrap(),
        PurgeOutcome::NotRetired
    );

    let mut tx = pool.begin().await.unwrap();
    assert_eq!(
        retire_file_references(&mut tx, &root.0, &prefix, None)
            .await
            .unwrap(),
        [retired]
    );
    assert_eq!(fs::read(root.path(retired)).unwrap(), BYTES);
    let mut writer = pool.begin().await.unwrap();
    let pid = sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()")
        .fetch_one(&mut *writer)
        .await
        .unwrap();
    let writer = tokio::spawn(async move {
        // Same initial transaction lock and live registry predicate used by
        // the historical publisher when registering another alias.
        lock_volume(&mut writer).await.unwrap();
        let live = sqlx::query_scalar::<_, bool>(
            "SELECT deleted_at IS NULL FROM public.files WHERE id=$1 FOR SHARE",
        )
        .bind(retired)
        .fetch_one(&mut *writer)
        .await
        .unwrap();
        writer.rollback().await.unwrap();
        live
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_locks WHERE pid=$1 AND NOT granted)",
            )
            .bind(pid)
            .fetch_one(&pool)
            .await
            .unwrap()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("competing registration must wait for the domain transaction");
    assert!(!writer.is_finished());
    tx.commit().await.unwrap();
    assert!(
        !writer.await.unwrap(),
        "retirement must fence alias resurrection"
    );
    assert_eq!(state(&pool, shared).await, (false, false, 2, 0));
    assert_eq!(state(&pool, adjacent).await, (false, false, 1, 0));
    assert_eq!(state(&pool, retired).await, (true, false, 0, 0));
    assert_eq!(
        purge_retired_file(&pool, &root.0, shared).await.unwrap(),
        PurgeOutcome::NotRetired
    );

    // Real unlink, then roll back the acknowledgement to model interruption
    // between physical deletion and the durable registry update.
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(
        purge(&mut tx, &root.0, retired, None).await.unwrap(),
        Some(PurgeOutcome::Removed)
    );
    assert!(!root.path(retired).exists());
    tx.rollback().await.unwrap();
    assert_eq!(state(&pool, retired).await, (true, false, 0, 0));
    assert_eq!(
        purge_retired_file(&pool, &root.0, retired).await.unwrap(),
        PurgeOutcome::AlreadyAbsent
    );
    assert_eq!(
        purge_retired_file(&pool, &root.0, retired).await.unwrap(),
        PurgeOutcome::AlreadyPurged
    );

    let twice_alias = format!("{prefix}twice");
    let twice = registered(&pool, &root, &[twice_alias.clone()]).await;
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(
        retire_file_reference(&mut tx, &root.0, &twice_alias, None)
            .await
            .unwrap(),
        [twice]
    );
    tx.commit().await.unwrap();
    let (one, two) = tokio::join!(
        purge_retired_file(&pool, &root.0, twice),
        purge_retired_file(&pool, &root.0, twice)
    );
    let pair = [one.unwrap(), two.unwrap()];
    assert!(pair.contains(&PurgeOutcome::Removed) && pair.contains(&PurgeOutcome::AlreadyPurged));
    assert_eq!(state(&pool, twice).await, (true, true, 0, 0));
    assert_eq!(fs::read(root.path(shared)).unwrap(), BYTES);
    assert_eq!(fs::read(root.path(adjacent)).unwrap(), BYTES);
    clear(&pool, &[shared, retired, adjacent, twice]).await;
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and a synthetic file store"]
async fn postgres_storage_rejects_bad_identity_integrity_and_links_before_unlink() {
    use std::os::unix::fs::symlink;

    let (pool, root) = pool_and_root().await;
    let tag = Uuid::new_v4();
    let alias = format!("document://{tag}/attachments/one");
    let file = registered(&pool, &root, &[alias.clone()]).await;
    let mut tx = pool.begin().await.unwrap();
    retire_file_reference(&mut tx, &root.0, &alias, None)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let wrong = FixtureRoot::new(Uuid::new_v4());
    fs::create_dir_all(wrong.path(file).parent().unwrap()).unwrap();
    fs::write(wrong.path(file), BYTES).unwrap();
    assert!(matches!(
        purge_retired_file(&pool, &wrong.0, file).await,
        Err(PurgeError::Disk(DiskError::Unavailable))
    ));
    assert_eq!(fs::read(wrong.path(file)).unwrap(), BYTES);

    sqlx::query("UPDATE public.files SET storage_key=$2 WHERE id=$1")
        .bind(file)
        .bind(file_key(Uuid::new_v4()))
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        purge_retired_file(&pool, &root.0, file).await,
        Err(PurgeError::Disk(DiskError::Mismatch))
    ));
    sqlx::query("UPDATE public.files SET storage_key=$2 WHERE id=$1")
        .bind(file)
        .bind(file_key(file))
        .execute(&pool)
        .await
        .unwrap();

    sqlx::query("INSERT INTO public.file_aliases(id,file_id,uri) VALUES(gen_random_uuid(),$1,$2)")
        .bind(file)
        .bind(format!("archive-file://{tag}/retained"))
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        purge_retired_file(&pool, &root.0, file).await,
        Err(PurgeError::Referenced)
    ));
    sqlx::query("DELETE FROM public.file_aliases WHERE file_id=$1")
        .bind(file)
        .execute(&pool)
        .await
        .unwrap();

    let path = root.path(file);
    let wrong_bytes = vec![b'X'; BYTES.len()];
    fs::write(&path, &wrong_bytes).unwrap();
    assert!(matches!(
        purge_retired_file(&pool, &root.0, file).await,
        Err(PurgeError::Disk(DiskError::Mismatch))
    ));
    assert_eq!(fs::read(&path).unwrap(), wrong_bytes);
    let borrowed = wrong.path(file);
    fs::remove_file(&path).unwrap();
    symlink(&borrowed, &path).unwrap();
    assert!(purge_retired_file(&pool, &root.0, file).await.is_err());
    assert!(fs::symlink_metadata(&path).unwrap().is_symlink());
    assert_eq!(fs::read(&borrowed).unwrap(), BYTES);
    fs::remove_file(&path).unwrap();
    fs::hard_link(&borrowed, &path).unwrap();
    assert!(matches!(
        purge_retired_file(&pool, &root.0, file).await,
        Err(PurgeError::Disk(DiskError::Mismatch))
    ));
    assert_eq!(state(&pool, file).await, (true, false, 0, 0));
    assert_eq!(fs::read(&path).unwrap(), BYTES);
    fs::remove_file(&path).unwrap();
    fs::write(&path, BYTES).unwrap();
    assert_eq!(
        purge_retired_file(&pool, &root.0, file).await.unwrap(),
        PurgeOutcome::Removed
    );
    assert_eq!(fs::read(&borrowed).unwrap(), BYTES);
    assert_eq!(state(&pool, file).await, (true, true, 0, 0));
    clear(&pool, &[file]).await;
}

fn fixture_domain_intent(
    db: &mut PgConnection,
    id: Uuid,
) -> BoxFuture<'_, Result<bool, sqlx::Error>> {
    Box::pin(async move {
        // A table already owned by this disposable fixture supplies evidence
        // for its synthetic policy. The Memory integration uses its real job.
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.file_derivatives WHERE file_id=$1 AND namespace='fixture_domain_intent')",
        ).bind(id).fetch_one(db).await
    })
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and a synthetic file store"]
async fn postgres_storage_orphan_page_serializes_reservations_and_continues_after_failure() {
    let (pool, root) = pool_and_root().await;
    // Fixture-only range at the very end of the keyset. Other UUIDs in the
    // combined test database must not be retired by this page.
    let after = Uuid::from_u128(u128::MAX - 4);
    let broken = Uuid::from_u128(u128::MAX - 3);
    let reserved = Uuid::from_u128(u128::MAX - 2);
    let orphan = Uuid::from_u128(u128::MAX - 1);
    let group = format!("document://{}/attachments/", Uuid::new_v4());
    for id in [broken, reserved, orphan] {
        register_with_id(&pool, &root, id, &[format!("{group}{id}")]).await;
    }
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(
        retire_file_references(&mut tx, &root.0, &group, None)
            .await
            .unwrap(),
        [broken, reserved, orphan]
    );
    tx.commit().await.unwrap();
    fs::write(root.path(broken), b"wrong synthetic bytes").unwrap();

    let mut producer = pool.begin().await.unwrap();
    let pid = sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()")
        .fetch_one(&mut *producer)
        .await
        .unwrap();
    sqlx::query("SELECT id FROM public.files WHERE id=$1 FOR SHARE")
        .bind(reserved)
        .fetch_one(&mut *producer)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.file_derivatives(id,file_id,namespace,fingerprint,payload)
        VALUES(gen_random_uuid(),$1,'fixture_domain_intent',repeat('0',64),'{}')",
    )
    .bind(reserved)
    .execute(&mut *producer)
    .await
    .unwrap();
    let sweeper = tokio::spawn({
        let pool = pool.clone();
        let path = root.0.clone();
        async move {
            purge_orphaned_page(&pool, &path, Some(after), fixture_domain_intent)
                .await
                .unwrap()
        }
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM pg_stat_activity a
                WHERE a.query LIKE 'SELECT backend,storage_key,%' AND $1=ANY(pg_blocking_pids(a.pid)))")
                .bind(pid).fetch_one(&pool).await.unwrap()
            { break; }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await.expect("orphan sweeper must wait for the domain producing its reservation");
    assert!(!sweeper.is_finished());
    producer.commit().await.unwrap();
    let page = sweeper.await.unwrap();
    assert_eq!(
        (
            page.removed,
            page.protected,
            page.deferred,
            page.completed_without_bytes,
            page.next_cursor
        ),
        (1, 1, 1, 0, None)
    );
    assert_eq!(state(&pool, reserved).await, (true, false, 0, 1));
    assert_eq!(fs::read(root.path(reserved)).unwrap(), BYTES);
    assert_eq!(state(&pool, orphan).await, (true, true, 0, 0));
    assert!(!root.path(orphan).exists());
    assert_eq!(
        fs::read(root.path(broken)).unwrap(),
        b"wrong synthetic bytes"
    );
    assert_eq!(state(&pool, broken).await, (true, false, 0, 0));
    assert_eq!(
        purge_retired_file(&pool, &root.0, reserved).await.unwrap(),
        PurgeOutcome::Removed
    );
    clear(&pool, &[broken, reserved, orphan]).await;
}
