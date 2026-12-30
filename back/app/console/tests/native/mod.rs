use super::*;
use ed25519_dalek::Signature;

#[test]
fn signed_release_keeps_its_python_scope_and_binds_the_exact_challenge() {
    let ssh = ConsoleCredentials {
        connect_timeout: None,
        host: "console.example".into(),
        port: 2222,
        username: "opérateur".into(),
        private_key: "synthetic".into(),
        passphrase: None,
        known_host_key: "ssh-ed25519 synthetic".into(),
    };
    let scope = scope(73, &ssh);
    // Python json.dumps(..., separators=(",", ":")) uses ASCII escapes.
    assert_eq!(
        scope,
        "ed216a4a4c3c8de408f652e98164ee0dd9dfc6401868b551113927162574d376"
    );
    let key = Installation {
        id: Uuid::new_v4(),
        scope: hex::decode(scope).unwrap().try_into().unwrap(),
        signing: SigningKey::from_bytes(&[42; 32]),
    };
    assert_eq!(key.identity().len(), 88);
    assert!(key.token(b"invalid", &["status"], b"").is_err());
    let challenge = "v".repeat(43);
    let token = key
        .token(challenge.as_bytes(), &["editor", "prepare"], &[7; 32])
        .unwrap();
    let (signed, signature) = token.trim_end().rsplit_once('.').unwrap();
    let signature = Signature::from_slice(&B64.decode(signature).unwrap()).unwrap();
    key.signing
        .verifying_key()
        .verify_strict(signed.as_bytes(), &signature)
        .unwrap();
    let (header, claims) = signed.split_once('.').unwrap();
    assert_eq!(
        B64.decode(header).unwrap(),
        br#"{"alg":"EdDSA","typ":"galaris-exec+jwt"}"#
    );
    let claims: Value = serde_json::from_slice(&B64.decode(claims).unwrap()).unwrap();
    assert_eq!(claims["aud"], json!(key.id));
    assert_eq!(claims["jti"], challenge);
    assert_eq!(claims["argv"], json!(["editor", "prepare"]));
    assert_eq!(
        B64.decode(claims["stdin"].as_str().unwrap()).unwrap(),
        [7; 32]
    );
    assert_eq!(
        claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap(),
        30
    );
}
