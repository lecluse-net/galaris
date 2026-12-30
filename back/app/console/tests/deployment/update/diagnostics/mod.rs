use super::*;
use std::os::unix::fs::symlink;

#[test]
fn editor_update_diagnostics_are_private_bounded_and_reject_symlinks() {
    let root = std::env::temp_dir().join(format!("synthetic-editor-{}", Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    let link = root.join("redirect");
    symlink(&root, &link).unwrap();
    let payload = json!({"stage":"synthetic","exit_code":1});
    assert!(save(&link, &payload).is_err());
    for i in 0..105 {
        fs::write(root.join(format!("update-{i:04}.json")), b"{}").unwrap();
    }
    let path = save(&root, &payload).unwrap();
    assert_eq!(
        fs::metadata(&root).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(fs::read_dir(&root).unwrap().count(), 101);
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap(),
        payload
    );
    fs::remove_dir_all(&root).unwrap();
}
