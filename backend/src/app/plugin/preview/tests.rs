use super::*;
use crate::app::plugin::{
    archive,
    provider_tests::{fixture_archive, fixture_policy, signed_zip},
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

fn signed_python_bundle(policy: &ProviderPolicy, requirements: &[&str]) -> VerifiedArchive {
    let source = b"raise RuntimeError('preview must never load this code')";
    let label = json!({"en":"Fixture","fr":"Test"});
    let manifest = serde_json::to_vec(&json!({
        "format_version":2, "code":"synthetic.report", "version":"1.0.0",
        "label":label, "description":label,
        "minimum_galaris_version":"0.1.0", "maximum_galaris_version_exclusive":"0.3.0",
        "contributions":[{
            "family":"llm_provider", "code":"synthetic.report", "label":label,
            "contract_version":1, "sha256":hex::encode(Sha256::digest(source))
        }],
        "python_requirements":requirements
    })).unwrap();
    let data = signed_zip(&manifest, &[("backend/synthetic.report.py", source)], false);
    archive::read(&data, &policy.publishers).unwrap()
}

#[tokio::test]
async fn signed_preview_depends_on_the_running_python_host_and_exact_versions() {
    let mut policy = fixture_policy();
    policy.is_dev = true;
    let bundle = signed_python_bundle(&policy, &["Test.__Package==2.1+local"]);
    let report = async |policy: &ProviderPolicy| {
        serde_json::to_value(inspect(&bundle, policy).await.unwrap()).unwrap()
    };
    fs::DirBuilder::new().mode(0o700).create(&policy.catalogue_directory).unwrap();
    let path = policy.catalogue_directory.join(".python-host.json");
    let mut publisher = OpenOptions::new().create_new(true).write(true).mode(0o600)
        .open(&path).unwrap();
    publisher.lock().unwrap();
    let identity = "d".repeat(64);
    let status = json!({
        "environment":std::env::var("APP_ENV").unwrap_or_else(|_| "prod".into()),
        "version":policy.host_version, "revision":policy.revision, "host_identity":identity,
        "packages":{"test-package":"2.1+local"}
    });
    publisher.write_all(status.to_string().as_bytes()).unwrap();
    let current = python_policy(policy.clone());
    let preview = report(&current).await;
    assert_eq!(preview["compatibility"], "supported");
    assert_eq!(preview["host_identity"], identity);
    assert_eq!(preview["digest"], bundle.digest);
    let incompatible = signed_python_bundle(&current, &["test-package==2.1"]);
    assert_eq!(compatibility(&incompatible.manifest, &current, true), "missing_dependency");
    assert_eq!(compatibility(&bundle.manifest, &current, false), "unsupported_service");
    let mut unsupported = current.clone();
    unsupported.host_version = "0.3.0".into();
    assert_eq!(report(&unsupported).await["can_force"], true);
    unsupported.executable.clear();
    let refused = report(&unsupported).await;
    assert_eq!(refused["compatibility"], "native_publisher_required");
    assert_eq!(refused["can_force"], false);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(python_policy(policy.clone()).python_packages.is_none());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    drop(publisher);
    let stale = report(&python_policy(policy.clone())).await;
    assert_eq!(stale["compatibility"], "missing_dependency");
    assert_eq!(stale["can_force"], false);
    assert_ne!(stale["host_identity"], identity);
    fs::remove_dir_all(policy.catalogue_directory).unwrap();
}

#[tokio::test]
async fn native_provider_format_cannot_be_submitted_to_the_python_loader() {
    let policy = fixture_policy();
    let archive = fixture_archive("synthetic.native", "1.0.0", "https://provider.example.invalid/v1", "api_key");
    let bundle = archive::read(&archive, &policy.publishers).unwrap();
    assert!(matches!(inspect(&bundle, &policy).await, Err(Error::Archive(InvalidArchive::Invalid))));
}

#[test]
fn runtime_requires_the_pinned_image_and_a_credential_free_endpoint() {
    let image = format!("registry.invalid/worker@sha256:{}", "a".repeat(64));
    let mut binding = Binding { image:image.clone(), url:"https://worker.example.invalid/worker/".into() };
    assert!(configured(&binding, &image));
    assert!(!configured(&binding, "other"));
    for url in [
        "https://user@worker.example.invalid",
        "https://worker.example.invalid/path?query",
        "http://worker.example.invalid/path#fragment",
        "ftp://worker.example.invalid",
        "http:///missing-host",
    ] {
        binding.url = url.into();
        assert!(!configured(&binding, &image));
    }
}
