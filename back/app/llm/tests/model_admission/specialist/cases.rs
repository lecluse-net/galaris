#[test]
fn specialist_selection_keeps_the_available_catalogue_transports() {
    assert!(Specialty::Transcription.supports("groq"));
    assert!(Specialty::Transcription.supports("huggingface"));
    assert!(Specialty::ImageGenerate.supports("mammouth"));
    assert!(!Specialty::Transcription.supports("mammouth"));
}
