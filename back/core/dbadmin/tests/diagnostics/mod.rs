use super::*;

#[test]
fn preserves_entire_diagnostic_and_masks_credentials() {
    let secret = "synthetic-only-dbadmin-credential";
    let message = format!(
        "SQLSTATE GX001 {secret}\0 {} rollback failed {secret}",
        "ç".repeat(5_000)
    );
    let safe = DiagnosticPolicy::new(secret).sanitize(&message);
    assert_eq!(
        safe,
        format!("SQLSTATE GX001 *** {} rollback failed ***", "ç".repeat(5_000))
    );
    assert!(safe.starts_with("SQLSTATE GX001 ***"));
    assert!(safe.ends_with("rollback failed ***"));
    assert!(!safe.contains(secret) && !safe.contains('\0'));
}
