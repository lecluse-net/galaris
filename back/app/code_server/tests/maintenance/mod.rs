use super::*;
use crate::app::console::ssh::release_error;

#[test]
fn editor_update_diagnostics_keep_failure_identity_without_remote_output() {
    let root = std::env::temp_dir().join(format!("synthetic-editor-{}", Uuid::new_v4()));
    let mut progress = Progress::new();
    progress.stage("deploy");
    let error = release_error(
        &["editor", "preflight", "edit"],
        5,
        b"Creating the editor user namespace: synthetic-private-credential",
    );
    progress.remote(&error);
    diagnostics::report(&root, Some(12), &progress, Some(502));
    let file = std::fs::read_dir(&root)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let result = std::fs::read_to_string(file).unwrap();
    assert!(!result.contains("synthetic-private-credential"));
    let payload: Value = serde_json::from_str(&result).unwrap();
    assert_eq!(payload["details"]["exit_code"], 5);
    assert_eq!(payload["details"]["command"], "editor preflight edit");
    assert_eq!(payload["causes"][0]["message"], "native_namespaces");
    std::fs::remove_dir_all(&root).unwrap();
}
