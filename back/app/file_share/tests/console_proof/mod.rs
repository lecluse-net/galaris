use super::*;
#[test]
fn console_proof_requires_an_exact_canonical_file_reference() {
    assert_eq!(
        locator("console://project/son%20%C3%A9.mp3").as_deref(),
        Some("project/son é.mp3")
    );
    for bad in [
        "console://project/",
        "console://",
        "console://project/../recording.mp3",
        "console://project/%2e%2e",
        "console://project/a?b",
        "file://something",
    ] {
        assert!(locator(bad).is_none());
    }
}
