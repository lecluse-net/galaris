use super::safe_text;

#[test]
fn prose_and_placeholders_do_not_mask_real_credentials() {
    for value in [
        "I can keep a secret: surprise",
        "api-key=Example",
        "secret: [redacted]",
    ] {
        assert!(safe_text(value), "unexpected refusal for {value}");
    }
    for value in [
        "Password: SyntheticOnly",
        "hello\nsecret: SyntheticOnly",
        "Bearer abcdef0123456",
        "-----BEGIN OPENSSH PRIVATE KEY-----",
    ] {
        assert!(!safe_text(value));
    }
}

#[test]
fn masks_assignments_and_bearer_tokens_but_declines_private_keys() {
    assert_eq!(
        super::redact_secrets("password=SyntheticOnly, Bearer abcdef0123456").as_deref(),
        Some("password=[redacted], Bearer [redacted]")
    );
    assert_eq!(super::redact_secrets("-----BEGIN PRIVATE KEY-----"), None);
}
