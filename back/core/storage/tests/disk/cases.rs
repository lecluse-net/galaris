#[test]
fn remove_thumbnail_is_confined_to_one_resource_and_skips_missing_derivatives() {
    use std::{fs, os::unix::fs::symlink};
    let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let uri = "document://synthetic/attachments/item";
    let key = hex::encode(Sha256::digest(uri));
    let shard = root.join(&key[..2]).join(&key[2..4]);
    fs::create_dir_all(&shard).unwrap();
    let preview = shard.join(format!("{key}.webp"));
    let legacy = root.join(format!("{key}.json"));
    let unrelated = root.join("unrelated");
    fs::write(&preview, "derived").unwrap();
    fs::write(&legacy, "legacy").unwrap();
    fs::write(&unrelated, "keep").unwrap();
    remove_thumbnail(&root, uri).unwrap();
    remove_thumbnail(&root, uri).unwrap();
    assert!(!preview.exists() && !legacy.exists());
    symlink(&unrelated, &preview).unwrap();
    assert!(remove_thumbnail(&root, uri).is_err());
    assert_eq!(fs::read_to_string(unrelated).unwrap(), "keep");
    fs::remove_dir_all(root).unwrap();
}
