#[test]
fn invocation_identity_preserves_existing_keys_and_distinguishes_long_unicode_keys() {
    assert_eq!(
        invocation_identity("sound_generate", "same"),
        "sound_generate:same"
    );
    let key = "語".repeat(321);
    let first = invocation_identity("sound_generate", &key);
    assert!(first.chars().count() <= 320);
    assert_eq!(first, invocation_identity("sound_generate", &key));
    assert_ne!(first, invocation_identity("music_generate", &key));
    assert_ne!(
        first,
        invocation_identity("sound_generate", &format!("{key}a"))
    );
}
