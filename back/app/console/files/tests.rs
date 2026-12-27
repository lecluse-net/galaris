use super::*;

#[tokio::test]
#[ignore = "requires the isolated OpenSSH fixture"]
async fn official_ssh_files_preserve_boundaries_pages_and_published_bytes() {
    let root = PathBuf::from(std::env::var("GALARIS_TEST_SFTP_FIXTURE").unwrap());
    let read = |file: &str| std::fs::read_to_string(root.join(file)).unwrap();
    let files = ConsoleFiles(ConsoleCredentials {
        connect_timeout: None,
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

    // One unrepresentable name must not hide the rest of the SSH home.
    let invalid = root.join("code-home/invalid\nname");
    std::fs::write(&invalid, b"synthetic").unwrap();
    let home = files.file_list(".".into(), false, 50, None).await.unwrap();
    assert!(home.entries.iter().any(|e| e.path == ".ssh" && e.is_dir));
    assert!(!home.entries.iter().any(|entry| entry.path.contains('\n')));
    std::fs::remove_file(invalid).unwrap();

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
    let entry = files
        .file_info(first.replace('/', "\\"), true, 128)
        .await
        .unwrap();
    assert!(matches!(
        files.file_info("..\\outside".into(), false, 0).await,
        Err(FileError::Ssh(ReadError::UnsafePath))
    ));
    // A previous batch quota rejected the valid last path before opening it.
    let mut batch = vec!["../excluded".to_owned(); 1_000];
    batch.push(first.clone());
    let sums = files.media_file_checksums(batch).await.unwrap();
    assert!(matches!(
        sums.first(),
        Some(Err(FileError::Ssh(ReadError::UnsafePath)))
    ));
    assert_eq!(sums.last().unwrap().as_ref().unwrap(), &entry.sha256);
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
    let large_cursor = format!("{}{}", " ".repeat(8193), cursor.as_ref().unwrap());
    let tail = files
        .file_list(base.into(), false, 1, Some(large_cursor))
        .await
        .unwrap();
    assert_eq!(tail.entries[0].path, second);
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
    let unsafe_child = root.join("code-home").join(base).join("invalid\nname");
    std::fs::write(&unsafe_child, b"synthetic").unwrap();
    assert!(matches!(
        files.resource_delete_collection(base.into()).await,
        Err(FileError::Ssh(ReadError::UnsafePath))
    ));
    assert!(root.join("code-home").join(&first).exists());
    std::fs::remove_file(unsafe_child).unwrap();
    files.resource_delete_collection(base.into()).await.unwrap();
    assert!(matches!(
        files.file_info(first, false, 0).await,
        Err(FileError::Missing)
    ));
}
