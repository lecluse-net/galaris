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
