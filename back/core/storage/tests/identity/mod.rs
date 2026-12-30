use std::{os::unix::fs::symlink, path::PathBuf};

use super::*;

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        let parent = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .filter(|path| !path.starts_with("/tmp") && !path.starts_with("/var/tmp"))
            .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("target"));
        let path = parent.join(format!("storage-binding-{}", Uuid::new_v4()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn binds_only_fresh_paths_and_accepts_a_known_python_marker() {
    let sandbox = Sandbox::new();
    let path = sandbox.0.join("new").join("not-yet-created");
    let id = bind(&path, None, false).unwrap();
    let marker = path.join(".store-uuid");
    assert_eq!(fs::read_to_string(&marker).unwrap(), id.to_string());
    assert_eq!(bind(&path, Some(id), true).unwrap(), id);
    assert_eq!(bind(&path, None, false).unwrap(), id);
    let other = Uuid::new_v4();
    fs::write(&marker, format!("{other}\n")).unwrap();
    assert!(matches!(
        bind(&path, Some(id), true),
        Err(BindError::Replaced)
    ));
    assert_eq!(fs::read_to_string(&marker).unwrap(), format!("{other}\n"));
    fs::remove_file(&marker).unwrap();
    assert!(matches!(
        bind(&path, Some(id), true),
        Err(BindError::Replaced)
    ));
    assert!(matches!(bind(&path, None, true), Err(BindError::Ambiguous)));
    assert!(!marker.exists());
}

#[test]
fn refuses_unclaimed_bytes_and_does_not_follow_links() {
    let sandbox = Sandbox::new();
    let path = sandbox.0.join("existing");
    fs::create_dir(&path).unwrap();
    let unknown = path.join("old-bytes");
    fs::write(&unknown, b"unclaimed synthetic bytes").unwrap();
    assert!(matches!(
        bind(&path, None, false),
        Err(BindError::Ambiguous)
    ));
    assert_eq!(fs::read(&unknown).unwrap(), b"unclaimed synthetic bytes");
    assert!(!path.join(".store-uuid").exists());
    let traversal = sandbox.0.join("not-the-mounted-volume");
    symlink(&path, &traversal).unwrap();
    assert!(bind(&traversal.join("absent"), None, false).is_err());
    assert!(!path.join("absent").exists());
    let id = Uuid::new_v4();
    fs::write(&unknown, id.to_string()).unwrap();
    symlink(&unknown, path.join(".store-uuid")).unwrap();
    assert!(bind(&path, None, false).is_err());
    assert!(matches!(
        bind(&path, Some(id), true),
        Err(BindError::Replaced)
    ));
    assert!(
        fs::symlink_metadata(path.join(".store-uuid"))
            .unwrap()
            .is_symlink()
    );
}

#[test]
fn resumes_the_same_uuid_after_partial_marker_staging() {
    let sandbox = Sandbox::new();
    let id = Uuid::new_v4();
    let draft = sandbox.0.join(format!("{DRAFT_PREFIX}{id}.part"));
    let value = id.to_string();
    fs::write(&draft, &value.as_bytes()[..12]).unwrap();
    assert_eq!(bind(&sandbox.0, None, false).unwrap(), id);
    assert_eq!(
        fs::read_to_string(sandbox.0.join(".store-uuid")).unwrap(),
        value
    );
    assert!(!draft.exists());

    // A crash after linking the marker and before the SQL commit likewise
    // must not replace the identity when the next transaction adopts it.
    assert_eq!(bind(&sandbox.0, None, false).unwrap(), id);
}
