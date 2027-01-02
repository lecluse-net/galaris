use super::*;

#[test]
fn synthesis_encodes_the_selected_voice_language_and_settings() {
    let mut endpoint = Url::parse("https://example.invalid/v1").unwrap();
    let options = Options {
        voice: "voice:alternate",
        language: "fr-FR",
        speed: Some(1.1),
        stability: Some(0.7),
        similarity_boost: Some(0.8),
        style: Some(0.2),
        use_speaker_boost: Some(true),
        ..Default::default()
    };
    let (_, body) = options.synthesis(&mut endpoint, "test", "Hello").unwrap();
    assert_eq!(endpoint.path(), "/v1/text-to-speech/alternate");
    assert_eq!(
        body,
        json!({"text":"Hello","model_id":"eleven_multilingual_v2","language_code":"fr-FR","voice_settings":{"speed":1.1,"stability":0.7,"similarity_boost":0.8,"style":0.2,"use_speaker_boost":true}})
    );
}
