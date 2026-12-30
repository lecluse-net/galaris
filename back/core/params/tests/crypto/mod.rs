use super::*;

#[test]
fn decrypts_tokens_created_by_python_for_both_supported_master_key_forms() {
    let legacy =
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false)
            .unwrap();
    let direct = Encryption::from_master_key(
        Some("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8="),
        false,
    )
    .unwrap();
    assert_eq!(legacy.decrypt("gAAAAABrFDXnUCCPTwvEAHSvFUTISFUoEyexAtLqD4TdxlFyg4m4iVEkLLhhl6MuZSge-rNAYPHs6Gcmdqm2BM0WE_H3hfoVubC4p3I2Eodr78Se-uNIviK_nsqzUjF4ALHVt1PZig2I").unwrap(), "synthetic-signing-key-for-interop-tests-01");
    assert_eq!(direct.decrypt("gAAAAABrFDXnt0CBoKmMAShUqv-aPCEe10PainOeFulsw1hrPK35UYgGoaMKjQnu8OntlAEds1Ro6K3Ws3uQ5BNmeAyEB55KH1WnQ1C8c5-8FYhKCpbkc8U=").unwrap(), "synthetic encrypted parameter");
}

#[test]
fn decrypts_python_fernet_with_a_standard_base64_master_key() {
    // Synthetic key and token from Python cryptography.fernet.Fernet.
    let key = "+//7//v/+//7//v/+//7//v/+//7//v/+//7//v/+/8=";
    let encryption = Encryption::from_master_key(Some(key), false).unwrap();
    let token = "gAAAAABrGSJvqR9yITOD2eBNtxbIhPpZ-TAXGNkJkkpVZ4K0j7Mlt8JWWKdoNZIAY0Xquz9W4IoCCvTutzuAds9Jgu4_7oarBzkboRZTbOPRnOJnktOPmfj8e-cd0kBqavf-mNVPpI4x";
    assert_eq!(
        encryption.decrypt(token).unwrap(),
        "synthetic legacy alphabet parameter"
    );
    let normalized = key.replace('+', "-").replace('/', "_");
    let url_safe = Encryption::from_master_key(Some(&normalized), false).unwrap();
    assert_eq!(encryption.decrypt(token), url_safe.decrypt(token));
    assert_ne!(
        encryption.authenticate(b"domain", b"message"),
        url_safe.authenticate(b"domain", b"message")
    );
}

#[test]
fn wrong_keys_and_invalid_values_never_return_plaintext() {
    let encryption =
        Encryption::from_master_key(Some("synthetic passphrase for legacy test"), false)
            .unwrap();
    let value = encryption.encrypt("Paramètre synthétique");
    assert_eq!(encryption.decrypt(&value).unwrap(), "Paramètre synthétique");
    let wrong =
        Encryption::from_master_key(Some("different synthetic passphrase for test"), false)
            .unwrap();
    assert!(wrong.decrypt(&value).is_err());
    assert!(encryption.decrypt("plaintext").is_err());
    assert!(Encryption::from_master_key(Some("short"), false).is_err());
}

#[test]
fn action_authentication_preserves_the_configured_key_spelling() {
    let canonical = r#"["team_list",{"limit":50,"offset":0,"search":"Équipe"}]"#;
    for (key, fingerprint) in [
        (
            "synthetic legacy master passphrase 01",
            "341c06ef43c952921bdc49933803b29803196a61d740d3ab7de9a60838a6b3f6",
        ),
        (
            "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=",
            "2946e5a22593f249abc8f024aab9bb00e0d4260e6cc7901291ee0d06fed4b93c",
        ),
    ] {
        let encryption = Encryption::from_master_key(Some(key), false).unwrap();
        let tag = encryption.authenticate(b"galaris-action-v1:", canonical.as_bytes());
        assert_eq!(hex::encode(tag), fingerprint);
        assert_ne!(
            tag,
            encryption.authenticate(b"another-domain:", canonical.as_bytes())
        );
    }
}
