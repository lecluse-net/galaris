use std::{fs, path::PathBuf};

use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{cache::CatalogueCache, *};

fn time(value: &str) -> DateTime<Utc> {
    value.parse().unwrap()
}

fn signing_key() -> SigningKey {
    SigningKey::from_bytes(&[3; 32])
}

fn verify(key: &SigningKey, index: &Value) -> Result<VerifiedIndex, InvalidIndex> {
    VerifiedIndex::read(&sign(key, index), key.verifying_key().as_bytes())
}

fn sign(key: &SigningKey, index: &Value) -> Vec<u8> {
    let bytes = serde_json::to_vec(index).unwrap();
    [key.sign(&bytes).to_bytes().as_slice(), &bytes].concat()
}

fn index(sequence: u64) -> Value {
    json!({
        "format_version": 1,
        "sequence": sequence,
        "issued_at": "2026-01-01T10:00:00Z",
        "expires_at": "2026-01-01T11:00:00Z",
        "releases": [{
            "manifest": {
                "format_version": 1,
                "code": "example.studio",
                "label": {"fr": "Studio de test", "en": "Synthetic studio"},
                "description": {"fr": "Fixture", "en": "Fixture"},
                "version": "1.0.0",
                "minimum_galaris_version": "0.1.0",
                "maximum_galaris_version_exclusive": "1.0.0",
                "contributions": [{
                    "family": "service_preset",
                    "code": "synthetic-preset",
                    "label": {"fr": "Service de test", "en": "Synthetic preset"},
                    "contract_version": 1,
                    "sha256": "c".repeat(64)
                }]
            },
            "digest": "a".repeat(64),
            "signer": "b".repeat(64)
        }],
        "revoked": []
    })
}

#[test]
fn verifies_exact_signed_bytes_before_interpreting_contents() {
    let key = signing_key();
    let original = index(1);
    let mut envelope = sign(&key, &original);
    let qualified = verify(&key, &original).unwrap();
    let mut releases = qualified.available(time("2026-01-01T10:30:00Z"));
    let release = releases.next().unwrap();
    assert_eq!(release.manifest.code, "example.studio");
    assert_eq!(release.digest, "a".repeat(64));
    assert!(releases.next().is_none());
    let public = key.verifying_key();
    assert_eq!(VerifiedIndex::read(&envelope[..64], public.as_bytes()).unwrap_err(), InvalidIndex::Size);
    let mut extended = index(1_u64 << 53);
    extended["expires_at"] = json!("2026-03-01T10:00:00Z");
    extended["releases"][0]["manifest"]["description"]["en"] = json!("x".repeat(1_048_577));
    extended["revoked"] = json!((0..2049).map(|id| format!("{id:064x}")).collect::<Vec<_>>());
    let verified = verify(&key, &extended).unwrap();
    assert_eq!(verified.available(time("2026-02-01T10:00:00Z")).count(), 1);
    assert!(verified.is_revoked(&format!("{:064x}", 2048)));
    envelope.push(b' ');
    assert_eq!(VerifiedIndex::read(&envelope, public.as_bytes()).unwrap_err(), InvalidIndex::Signature);
    assert_eq!(
        VerifiedIndex::read(&sign(&key, &original), &[12; 32]).unwrap_err(),
        InvalidIndex::Signature
    );
}

#[test]
fn rejects_duplicate_identities_malformed_manifests_and_shared_publisher_authority() {
    let key = signing_key();
    let mut repeated_release = index(1);
    let mut release = repeated_release["releases"][0].clone();
    release["digest"] = json!("d".repeat(64));
    repeated_release["releases"].as_array_mut().unwrap().push(release);
    assert_eq!(verify(&key, &repeated_release).unwrap_err(), InvalidIndex::Contents);

    let mut legacy = index(1);
    legacy["releases"][0]["manifest"]["format_version"] = json!(2);
    legacy["releases"][0]["manifest"]["runtime_requirements"] = json!([]);
    assert!(verify(&key, &legacy).is_ok());
    legacy["releases"][0]["manifest"]["python_requirements"] = json!(["synthetic==1"]);
    assert_eq!(verify(&key, &legacy).unwrap_err(), InvalidIndex::Contents);

    let mut native = index(1);
    native["releases"][0]["manifest"]["contributions"][0] = json!({
        "family": "document_format",
        "code": "example.studio.design",
        "label": {"en": "Test format", "fr": "Format de test"},
        "contract_version": 1,
        "version": 1,
        "sha256": "b".repeat(64),
        "frontend_sha256": "e".repeat(64)
    });
    native["releases"][0]["manifest"]["format_version"] = json!(2);
    assert_eq!(verify(&key, &native).unwrap_err(), InvalidIndex::Contents);
    native["releases"][0]["manifest"]["format_version"] = json!(1);
    assert!(verify(&key, &native).is_ok());
    native["releases"][0]["manifest"]["contributions"][0]["code"] = json!("other.studio.design");
    assert_eq!(verify(&key, &native).unwrap_err(), InvalidIndex::Contents);

    let mut reused_authority = index(1);
    reused_authority["releases"][0]["signer"] =
        json!(hex::encode(Sha256::digest(key.verifying_key().as_bytes())));
    assert_eq!(
        verify(&key, &reused_authority).unwrap_err(),
        InvalidIndex::PublisherAuthority
    );
}

#[test]
fn expired_catalogue_keeps_revocations_and_requires_a_newer_complete_series() {
    let key = signing_key();
    let current = time("2026-01-01T10:30:00Z");
    let expiry = time("2026-01-01T11:00:00Z");
    let revoked = "a".repeat(64);
    let mut first = index(1);
    first["revoked"] = json!([revoked]);
    let accepted = verify(&key, &first).unwrap();
    assert!(accepted.supersedes(None, current));
    assert_eq!(accepted.available(current).count(), 0);
    assert!(accepted.is_revoked(&revoked));
    assert!(!accepted.supersedes(Some(&accepted), current));
    assert!(accepted.is_revoked(&revoked));
    assert!(!accepted.supersedes(None, expiry));

    let no_revocation = verify(&key, &index(2)).unwrap();
    assert_eq!(no_revocation.available(current).count(), 1);
    assert_eq!(no_revocation.available(expiry).count(), 0);
    assert!(!no_revocation.supersedes(Some(&accepted), current));

    let mut replacement = index(3);
    replacement["issued_at"] = json!("2026-01-01T11:00:00Z");
    replacement["expires_at"] = json!("2026-01-01T12:00:00Z");
    replacement["revoked"] = json!([revoked]);
    let replacement = verify(&key, &replacement).unwrap();
    assert!(!replacement.supersedes(Some(&accepted), current));
    assert!(replacement.supersedes(Some(&accepted), expiry));
    assert!(replacement.is_revoked(&revoked));
}

#[test]
fn cache_reads_the_signed_envelope_and_keeps_revocations_across_reopening() {
    struct Fixture(PathBuf);

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let fixture = Fixture(
        std::env::var_os("GALARIS_FILE_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("target"))
            .join(format!("plugin-catalogue-{}", Uuid::new_v4())),
    );
    let root = fixture.0.join(".remote");
    fs::create_dir_all(&root).unwrap();
    let key = signing_key();
    let public = key.verifying_key().to_bytes();
    let origin = "https://catalogue.example.test/plugins/";
    let disk_path = root.join(hex::encode(Sha256::digest(
        [origin.as_bytes(), public.as_slice()].concat(),
    )));
    let digest = "a".repeat(64);
    let mut previous = index(2);
    previous["revoked"] = json!([digest]);
    let signed_envelope = sign(&key, &previous);
    fs::write(&disk_path, &signed_envelope).unwrap();

    let current = time("2026-01-01T10:30:00Z");
    let cache = CatalogueCache::new(&fixture.0, origin.trim_end_matches('/'), public);
    let snapshot = cache.accept(&sign(&key, &index(1)), || current).unwrap().unwrap();
    assert!(snapshot.is_revoked(&digest));
    let snapshot = cache.accept(&sign(&key, &index(3)), || current).unwrap().unwrap();
    assert!(snapshot.is_revoked(&digest));
    assert_eq!(fs::read(&disk_path).unwrap(), signed_envelope);

    let mut next = index(4);
    next["issued_at"] = json!("2026-01-01T11:00:00Z");
    next["expires_at"] = json!("2026-01-01T12:00:00Z");
    next["revoked"] = json!([digest, "b".repeat(64)]);
    let next_envelope = sign(&key, &next);
    let refreshed = cache
        .accept(&next_envelope, || time("2026-01-01T11:00:00Z"))
        .unwrap()
        .unwrap();
    assert!(refreshed.is_revoked(&digest));
    assert_eq!(fs::read(&disk_path).unwrap(), next_envelope);

    let reopened = CatalogueCache::new(&fixture.0, origin, public);
    let persisted = reopened.load().unwrap().unwrap();
    assert!(persisted.is_revoked(&"b".repeat(64)));
    assert_eq!(persisted.available(time("2026-01-01T13:00:00Z")).count(), 0);
    let fallback = reopened
        .accept(b"unavailable", || time("2026-01-01T13:00:00Z"))
        .unwrap()
        .unwrap();
    assert!(fallback.is_revoked(&digest));
}
