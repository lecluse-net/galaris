use super::*;

#[tokio::test]
#[ignore = "requires the isolated OpenSSH fixture"]
async fn official_ssh_files_preserve_boundaries_pages_and_published_bytes() {
    let root = PathBuf::from(std::env::var("GALARIS_TEST_SFTP_FIXTURE").unwrap());
    let read = |file: &str| std::fs::read_to_string(root.join(file)).unwrap();
    let files = ConsoleFiles(ConsoleCredentials {
        host: "127.0.0.1".into(),
        port: read("port").trim().parse().unwrap(),
        username: "fixture-code".into(),
        private_key: read("client").trim().into(),
        passphrase: Some("synthetic-secret".into()),
        known_host_key: read("server.pub"),
    });
    let base = "synthetic-files";
    let first = format!("{base}/a.txt");
    let second = format!("{base}/b.txt");
    let moved = format!("{base}/c.txt");

    files
        .file_write_text(first.clone(), "été\n".into(), false)
        .await
        .unwrap();
    files
        .file_append_text(first.clone(), "stable".into())
        .await
        .unwrap();
    assert!(matches!(
        files
            .file_write_text(first.clone(), "wrong".into(), false)
            .await,
        Err(FileError::Exists)
    ));
    assert!(matches!(
        files
            .upload_from(first.clone(), std::io::Cursor::new(b"too large"), 2, true)
            .await,
        Err(FileError::Ssh(ReadError::TooLarge))
    ));
    let text = files.file_read_text(first.clone(), 1, 3).await.unwrap();
    assert_eq!(
        (text.content.as_str(), text.start, text.end, text.total),
        ("té\n", 1, 4, 10)
    );
    let entry = files.file_info(first.clone(), true, 128).await.unwrap();
    assert_eq!(entry.sha256, hex::encode(Sha256::digest("été\nstable")));
    let (slice, size) = files
        .download_to(first.clone(), Vec::new(), 0, Some(2), 128, true)
        .await
        .unwrap();
    assert_eq!((slice, size), ("é".as_bytes().to_vec(), 2));
    files
        .file_write_text(second.clone(), "old bytes".into(), false)
        .await
        .unwrap();

    files
        .file_copy(first.clone(), second.clone(), 128)
        .await
        .unwrap();
    assert_eq!(
        files
            .file_read_text(second.clone(), 0, 20)
            .await
            .unwrap()
            .content,
        "été\nstable"
    );
    let page = files.file_list(base.into(), false, 1, None).await.unwrap();
    assert!(page.truncated);
    assert_eq!(page.entries[0].path, first);
    let cursor = page.next_cursor;
    let page = files
        .file_list(base.into(), false, 1, cursor.clone())
        .await
        .unwrap();
    assert!(!page.truncated);
    assert_eq!(page.entries[0].path, second);
    assert!(matches!(
        files.file_list(".".into(), false, 1, cursor).await,
        Err(FileError::InvalidCursor)
    ));
    assert!(matches!(
        files
            .file_info("~/../outside/CLAUDE.md".into(), false, 0)
            .await,
        Err(FileError::Ssh(ReadError::UnsafePath))
    ));

    files
        .file_move(second.clone(), moved.clone(), false)
        .await
        .unwrap();
    files.file_delete(moved.clone()).await.unwrap();
    assert!(matches!(
        files.file_info(moved, false, 0).await,
        Err(FileError::Missing)
    ));
    assert!(matches!(
        files.resource_delete_collection(".".into()).await,
        Err(FileError::Ssh(ReadError::UnsafePath))
    ));
    files.resource_delete_collection(base.into()).await.unwrap();
    assert!(matches!(
        files.file_info(first, false, 0).await,
        Err(FileError::Missing)
    ));
}
