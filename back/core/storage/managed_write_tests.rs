use std::{env, fs, time::Duration};

use super::*;
use galaris_database::Row;

const BODY: &[u8] = b"Synthetic text attachment.\n";

#[test]
#[ignore = "requires GALARIS_STORAGE_QUALIFICATION_DSN and a fresh synthetic volume"]
fn managed_publication_and_recovery() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(qualify());
}

async fn qualify() {
    let pool = PgPool::connect(&env::var("GALARIS_STORAGE_QUALIFICATION_DSN").unwrap())
        .await
        .unwrap();
    let database: String = query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(database.starts_with("test_storage_port_"));
    let path = PathBuf::from(env::var("GALARIS_STORAGE_QUALIFICATION_VOLUME").unwrap());
    assert!(path.is_absolute() && fs::read_dir(&path).unwrap().next().is_none());
    let volume: String =
        query_scalar("INSERT INTO public.file_stores (id, code) VALUES (gen_random_uuid(), 'disk') RETURNING id::text")
            .fetch_one(&pool)
            .await
            .unwrap();
    fs::write(path.join(".store-uuid"), &volume).unwrap();
    let source = path.join("synthetic-content");
    fs::write(&source, BODY).unwrap();
    assert!(matches!(
        Prepared::read(File::open(&source).unwrap(), BODY.len() as u64 - 1).await,
        Err(Fault::TooLarge)
    ));

    let result = publish(
        pool.clone(),
        path.clone(),
        prepared(&source).await,
        metadata(),
        |db, file| {
            Box::pin(async move {
                write_domain_marker(db, &file.id).await?;
                Ok::<_, Error>(Accepted {
                    value: file.id.clone(),
                    alias: Some(format!("document://synthetic/attachments/{}", file.id)),
                })
            })
        },
    )
    .await
    .unwrap();
    assert_eq!(result.file.id, result.value);
    assert_eq!(result.cleanup.unwrap(), Recovery::KeptRegistered);
    assert!(registered(&pool, &result.file.id, 2).await);
    assert_eq!(fs::read(path.join(key(&result.file.id))).unwrap(), BODY);
    assert!(!stage_path(&path, &result.file.id).exists());
    let row = query("SELECT size_bytes, sha256, name FROM public.files WHERE id = $1::text::uuid")
        .bind(&result.file.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(row.get::<i64, _>("size_bytes"), BODY.len() as i64);
    assert_eq!(
        row.get::<String, _>("sha256"),
        format!("{:x}", Sha256::digest(BODY))
    );
    assert_eq!(row.get::<String, _>("name"), "synthetic.txt");

    let mut tx = pool.begin().await.unwrap();
    assert_eq!(lock_volume(&mut tx).await.unwrap(), volume);
    let historical = Published {
        id: allocate(&mut tx).await,
        size: BODY.len() as u64,
    };
    let digest = format!("{:x}", Sha256::digest(BODY));
    register(&mut tx, &historical, &metadata(), &digest)
        .await
        .unwrap();
    query("UPDATE public.files SET deleted_at=now(), purged_at=now() WHERE id=$1::text::uuid")
        .bind(&historical.id)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(lock_volume(&mut tx).await.unwrap(), volume);
    let collision = register(&mut tx, &historical, &metadata(), &digest)
        .await
        .unwrap_err();
    assert_eq!(
        collision.as_database_error().unwrap().code().as_deref(),
        Some("23505")
    );
    tx.rollback().await.unwrap();
    assert!(!path.join(key(&historical.id)).exists());
    assert!(!stage_path(&path, &historical.id).exists());

    let rejected = publish(
        pool.clone(),
        path.clone(),
        prepared(&source).await,
        metadata(),
        |db, file| {
            Box::pin(async move {
                write_domain_marker(db, &file.id).await.unwrap();
                Err::<Accepted<()>, _>("live owner permission revoked")
            })
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(
        rejected.cause,
        Cause::Rejected("live owner permission revoked")
    ));
    assert_eq!(
        rejected.cleanup.unwrap().unwrap(),
        Recovery::RemovedUnregistered
    );
    let rejected_id = rejected.id.unwrap();
    assert_ne!(rejected_id, result.file.id);
    assert!(!stage_path(&path, &rejected_id).exists());
    assert!(!path.join(key(&rejected_id)).exists());
    assert!(!registered(&pool, &rejected_id, 0).await);

    let uncertain = publish(
        pool.clone(),
        path.clone(),
        prepared(&source).await,
        metadata(),
        |db, file| {
            Box::pin(async move {
                // This rejects COMMIT, not the domain operation or registration.
                query("CREATE TEMP TABLE fixture_parent (id int PRIMARY KEY) ON COMMIT DROP")
                    .execute(&mut *db)
                    .await?;
                query(
                    "CREATE TEMP TABLE fixture_child (
                         id int REFERENCES fixture_parent(id) DEFERRABLE INITIALLY DEFERRED
                     ) ON COMMIT DROP",
                )
                .execute(&mut *db)
                .await?;
                query("INSERT INTO fixture_child VALUES (42)")
                    .execute(&mut *db)
                    .await?;
                write_domain_marker(db, &file.id).await?;
                Ok::<_, Error>(Accepted {
                    value: (),
                    alias: None,
                })
            })
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(uncertain.cause, Cause::CommitUnknown(_)));
    assert!(uncertain.cleanup.is_none());
    let abandoned = uncertain.id.unwrap();
    assert!(stage_path(&path, &abandoned).exists());
    assert_eq!(fs::read(path.join(key(&abandoned))).unwrap(), BODY);
    assert!(!registered(&pool, &abandoned, 0).await);
    assert_eq!(
        recover(&pool, &path, &abandoned).await.unwrap(),
        Recovery::RemovedUnregistered
    );
    assert!(!path.join(key(&abandoned)).exists());
    assert_eq!(
        recover(&pool, &path, &abandoned).await.unwrap(),
        Recovery::NoReceipt
    );

    // Interrupt after a real commit and before the successful worker can
    // unlink staging. A competing reconciler must wait for this transaction.
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(lock_volume(&mut tx).await.unwrap(), volume);
    let retained = allocate(&mut tx).await;
    let input = prepared(&source).await;
    let previous = Published {
        id: retained.clone(),
        size: BODY.len() as u64,
    };
    register(&mut tx, &previous, &metadata(), &input.fingerprint.sha256)
        .await
        .unwrap();
    install(&path, &volume, &retained, input).unwrap();
    accept_and_link(&mut tx, &previous, |db, file| {
        Box::pin(async move {
            write_domain_marker(db, &file.id).await?;
            Ok::<_, Error>(Accepted {
                value: (),
                alias: None,
            })
        })
    })
    .await
    .unwrap();
    let (pool_copy, path_copy, receipt_id) = (pool.clone(), path.clone(), retained.clone());
    let waiter = tokio::spawn(async move { recover(&pool_copy, &path_copy, &receipt_id).await });
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let waiting: bool = query_scalar(
                "SELECT EXISTS (SELECT FROM pg_stat_activity WHERE datname=current_database()
                  AND wait_event_type='Lock' AND query='SELECT pg_advisory_xact_lock(4729182036851)')",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            if waiting {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("recovery waits for the unresolved PostgreSQL transaction");
    assert!(stage_path(&path, &retained).exists());
    tx.commit().await.unwrap();
    assert_eq!(waiter.await.unwrap().unwrap(), Recovery::KeptRegistered);
    assert!(registered(&pool, &retained, 1).await);
    assert!(!stage_path(&path, &retained).exists());
    assert_eq!(fs::read(path.join(key(&retained))).unwrap(), BODY);

    let mut tx = pool.begin().await.unwrap();
    let collision = allocate(&mut tx).await;
    tx.rollback().await.unwrap();
    let occupied = path.join(key(&collision));
    fs::create_dir_all(occupied.parent().unwrap()).unwrap();
    fs::write(&occupied, BODY).unwrap();
    let prior_inode = occupied.metadata().unwrap().ino();
    let rejected = install(&path, &volume, &collision, prepared(&source).await).unwrap_err();
    assert!(rejected.owns_stage);
    assert_eq!(rejected.error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(
        recover(&pool, &path, &collision).await.unwrap(),
        Recovery::RemovedUnregistered
    );
    assert_eq!(occupied.metadata().unwrap().ino(), prior_inode);
    assert_eq!(fs::read(&occupied).unwrap(), BODY);
    assert!(!registered(&pool, &collision, 0).await);

    let stale_source = prepared(&source).await;
    fs::write(&source, vec![b'x'; BODY.len()]).unwrap();
    let failed = publish::<(), ()>(
        pool.clone(),
        path.clone(),
        stale_source,
        metadata(),
        |_db, _file| unreachable!("different bytes must never reach the owning domain"),
    )
    .await
    .unwrap_err();
    assert!(matches!(failed.cause, Cause::<()>::Storage(Fault::Disk(_))));
    let stale = failed.id.unwrap();
    assert!(!path.join(key(&stale)).exists());
    assert!(!stage_path(&path, &stale).exists());
    assert!(!registered(&pool, &stale, 0).await);

    let mut tx = pool.begin().await.unwrap();
    assert_eq!(lock_volume(&mut tx).await.unwrap(), volume);
    let stranded = allocate(&mut tx).await;
    fs::write(&source, BODY).unwrap();
    install(&path, &volume, &stranded, prepared(&source).await).unwrap();
    tx.rollback().await.unwrap();
    fs::write(
        path.join(".store-uuid"),
        "00000000-0000-0000-0000-000000000000",
    )
    .unwrap();
    let wrong_volume = recover(&pool, &path, &stranded).await;
    assert!(matches!(wrong_volume, Err(Fault::Disk(_))));
    assert!(stage_path(&path, &stranded).exists());
    assert_eq!(fs::read(path.join(key(&stranded))).unwrap(), BODY);
    fs::write(path.join(".store-uuid"), &volume).unwrap();
    assert_eq!(
        recover(&pool, &path, &stranded).await.unwrap(),
        Recovery::RemovedUnregistered
    );
    assert!(!path.join(key(&stranded)).exists());
    assert!(!stage_path(&path, &stranded).exists());
}

fn metadata() -> FileMetadata {
    FileMetadata {
        name: "synthetic.txt".to_owned(),
        media_type: "text/plain".to_owned(),
        created_by: None,
    }
}

async fn prepared(path: &Path) -> Prepared {
    Prepared::read(File::open(path).unwrap(), BODY.len() as u64)
        .await
        .unwrap()
}

async fn allocate(db: &mut PgConnection) -> String {
    query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(db)
        .await
        .unwrap()
}

fn stage_path(path: &Path, id: &str) -> PathBuf {
    path.join(key(id)).with_file_name(stage_name(id))
}

async fn write_domain_marker(db: &mut PgConnection, id: &str) -> Result<(), Error> {
    query(
        "INSERT INTO public.file_aliases (id, uri, file_id)
         VALUES (gen_random_uuid(), 'synthetic-companion://' || $1, $1::text::uuid)",
    )
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

async fn registered(pool: &PgPool, id: &str, aliases: i64) -> bool {
    let row = query(
        "SELECT EXISTS (SELECT FROM public.files WHERE id = $1::text::uuid) AS registered,
             (SELECT count(*) FROM public.file_aliases WHERE file_id = $1::text::uuid) AS aliases",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(row.get::<i64, _>("aliases"), aliases);
    row.get("registered")
}
