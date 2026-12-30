#[cfg(test)]
#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and a disposable file store"]
async fn postgres_staged_upload_preserves_uncertain_commits_and_prior_links() {
    use std::fs;

    let pool = sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let store = Uuid::new_v4();
    let path = std::path::PathBuf::from(std::env::var_os("GALARIS_FILE_ROOT").unwrap())
        .join(store.to_string());
    fs::create_dir(&path).unwrap();
    fs::write(path.join(".store-uuid"), store.to_string()).unwrap();
    let disk = || DiskIdentity { path: path.clone(), id: store };
    let stage = async |bytes: &[u8]| {
        let mut file = disk().stage(128).await.unwrap();
        file.write(bytes).await.unwrap();
        file
    };
    let previous = Uuid::new_v4();
    let pending = stage(b"original").await.link(disk(), previous).await.unwrap();
    let uncertain = finish(vec![pending], async {
        Err(sqlx::Error::Io(io::ErrorKind::ConnectionReset.into()))
    }).await;
    assert!(matches!(uncertain, Err(sqlx::Error::Io(_))));
    let original = path.join(file_key(previous));
    assert_eq!(fs::read(&original).unwrap(), b"original");

    let fresh = Uuid::new_v4();
    // Only fill the isolated 32 MiB tmpfs supplied to the unit container.
    let mount = path.parent().unwrap().to_str().unwrap();
    assert!(fs::read_to_string("/proc/mounts").unwrap().lines().any(|line| {
        let mut fields = line.split_whitespace();
        fields.nth(1) == Some(mount) && fields.next() == Some("tmpfs")
    }));
    let chunk = vec![1_u8; 1024 * 1024];
    let mut large = disk().stage(33 * 1024 * 1024).await.unwrap();
    let result: Result<(), DiskError> = async {
        for _ in 0..33 {
            large.write(&chunk).await?;
        }
        large.publish(disk(), fresh).await
    }.await;
    assert!(matches!(result, Err(DiskError::Io(ref e)) if e.raw_os_error() == Some(libc::ENOSPC)),
        "expected the isolated store to run out of space, got {result:?}");
    assert!(!path.join(file_key(fresh)).exists());
    assert_eq!(fs::read(&original).unwrap(), b"original");

    let mut limited = disk().stage(chunk.len() as u64).await.unwrap();
    limited.write(&chunk).await.unwrap();
    assert!(matches!(limited.write(b"x").await, Err(DiskError::Mismatch)));
    assert!(matches!(limited.publish(disk(), fresh).await, Err(DiskError::Mismatch)));
    assert!(!path.join(file_key(fresh)).exists());

    let uploads = [
        (stage(b"partial").await, disk(), fresh),
        (stage(b"conflict").await, disk(), previous),
    ];
    let result = StagedFile::commit_uploads(pool.begin().await.unwrap(), uploads, |e| e).await;
    assert!(matches!(result, Err(DiskError::Io(ref e)) if e.kind() == io::ErrorKind::AlreadyExists));
    assert!(!path.join(file_key(fresh)).exists());
    assert_eq!(fs::read(&original).unwrap(), b"original");

    let pending = stage(b"discard").await.link(disk(), fresh).await.unwrap();
    let replaced = path.join(file_key(fresh));
    fs::remove_file(&replaced).unwrap();
    fs::write(&replaced, b"another owner").unwrap();
    discard(vec![pending.retain()]).await;
    assert_eq!(fs::read(&replaced).unwrap(), b"another owner");
    fs::remove_dir_all(&path).unwrap();
}
