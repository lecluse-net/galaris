#[test]
fn legacy_memory_resource_rejects_mismatches_and_unsafe_paths() {
    use std::{fs, os::unix::fs::symlink};
    let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let id = Uuid::new_v4();
    let marker = Uuid::new_v4();
    let payload = b"\0\xffrevision";
    let hash = hex::encode(Sha256::digest(payload));
    let shard = root.join(&id.to_string()[..2]);
    let path = shard.join(id.to_string());
    fs::create_dir_all(&shard).unwrap();
    let read = |marker, limit| legacy_bytes(&root, marker, id, &hash, limit);
    assert!(read(None, 100).unwrap().is_none());
    fs::write(&path, payload).unwrap();
    assert_eq!(read(None, 100).unwrap().unwrap(), payload);
    assert!(matches!(read(Some(marker), 100), Err(DiskError::Mismatch)));
    fs::write(root.join(".memory-store-uuid"), marker.to_string()).unwrap();
    assert_eq!(read(Some(marker), 100).unwrap().unwrap(), payload);
    assert!(matches!(read(Some(marker), 1), Err(DiskError::Mismatch)));
    fs::write(&path, b"corrupted").unwrap();
    assert!(matches!(read(Some(marker), 100), Err(DiskError::Mismatch)));
    fs::remove_file(&path).unwrap();
    fs::write(root.join("other"), payload).unwrap();
    symlink(root.join("other"), path).unwrap();
    assert!(read(Some(marker), 100).is_err());
    fs::remove_dir_all(root).unwrap();
}
