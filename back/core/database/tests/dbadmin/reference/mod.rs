use super::*;
use crate::modules::database::{PATH, CHECKSUM, reference};

#[test]
fn valid_json_with_altered_target_is_rejected() {
    let bytes = std::fs::read(PATH).unwrap();
    let digest = std::fs::read_to_string(CHECKSUM).unwrap();
    Reference::decode(&bytes, digest.trim()).unwrap();
    {
        let mut reference: Reference = serde_json::from_slice(&bytes).unwrap();
        assert!(reference.target.tables.remove("users").is_some());
        let changed = serde_json::to_vec(&reference).unwrap();
        assert!(matches!(
            Reference::decode(&changed, digest.trim()),
            Err(DbAdminError::Message("DbAdmin reference checksum mismatch"))
        ));
    }
}

/// Compare the entire packaged catalogue to the former PostgreSQL compiler
/// on the test server, including nullable expansion.
pub(in crate::core::dbadmin) async fn compare_compilers(db: &mut PgConnection) {
    let active = catalogue(ACTIVE).unwrap();
    let data = reference().unwrap();
    assert!(data.matches(&active.engine));
    let mut tx = db.begin().await.unwrap();
    prepare_extensions(&mut tx, active.config.extensions).await.unwrap();
    for staged in [
        StagedColumns::new(),
        StagedColumns::from([("users".into(), "email".into())]),
    ] {
        let previous = compile_models(
            "dbadmin_rust_comparison", &mut tx, &active.models, &active.enums,
            &active.objects, &active.row_security, &staged,
        ).await.unwrap();
        let packaged = model_target(&mut tx, &active.engine, &staged).await.unwrap();
        assert_eq!(packaged, previous);
    }
    tx.rollback().await.unwrap();
}
