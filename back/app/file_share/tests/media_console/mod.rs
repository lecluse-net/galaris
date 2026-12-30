use super::*;

#[test]
fn console_media_checks_normalized_locators_without_query_or_root() {
    assert_eq!(
        media_path("console://~/audio%20%C3%A9.wav").as_deref(),
        Some("~/audio é.wav")
    );
    for invalid in [
        "console://",
        "console://audio/",
        "console://../other/audio.wav",
        "console://audio.wav?token=synthetic",
        "https://example.invalid/audio.wav",
    ] {
        assert!(media_path(invalid).is_none());
    }
}

#[test]
fn media_proof_distinguishes_denial_from_transport_failure() {
    assert_eq!(result_fields(Err(&FileError::PermissionDenied)), (0, None));
    assert_eq!(
        result_fields(Err(&FileError::Ssh(ConsoleReadError::Timeout))),
        (3, None)
    );
    assert_eq!(
        result_fields(Err(&FileError::Ssh(ConsoleReadError::TooLarge))),
        (3, None)
    );
}
