use super::*;
use crate::app::plugin::provider_tests::{fixture_archive, fixture_policy};
use sha2::{Digest, Sha256};

#[tokio::test]
async fn local_mirror_rechecks_archive_identity_and_rejects_conflicting_versions() {
    let policy = fixture_policy();
    let directory = &policy.catalogue_directory;
    let release = |host: &str| fixture_archive("synthetic.mirror", "1.0.0", host, "api_key");
    let bytes = release("https://first.example.invalid/v1");
    let digest = hex::encode(Sha256::digest(&bytes));
    fs::create_dir(directory).unwrap();
    for index in 0..65 {
        fs::write(directory.join(format!("invalid-{index}.zip")), b"broken").unwrap();
    }
    fs::write(directory.join("first.zip"), &bytes).unwrap();
    fs::write(directory.join("copy.zip"), &bytes).unwrap();
    assert_eq!(list(policy.clone()).await.unwrap().len(), 1);
    assert_eq!(
        download(policy.clone(), digest.clone()).await.unwrap(),
        Some(bytes)
    );
    let other = release("https://second.example.invalid/v1");
    fs::write(directory.join("copy.zip"), &other).unwrap();
    assert!(list(policy.clone()).await.is_err());
    fs::remove_file(directory.join("first.zip")).unwrap();
    assert!(download(policy.clone(), digest).await.unwrap().is_none());
    fs::remove_dir_all(directory).unwrap();
}
