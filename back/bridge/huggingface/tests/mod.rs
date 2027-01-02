use std::any::TypeId;

use super::{EmbeddingError, HuggingFaceEmbeddings, llm_audio};
use crate::app::inference::{adapters, transport::provider_transport};

#[test]
fn registered_audio_protocols_use_the_huggingface_implementations() {
    let adapter = adapters::by_code(Some("huggingface"));
    assert_eq!(adapter.speech.unwrap().type_id(), TypeId::of::<llm_audio::Playback>());
    assert_eq!(adapter.transcription.unwrap().type_id(), TypeId::of::<llm_audio::Transcribe>());
}

#[tokio::test]
async fn embedding_discovery_requires_credentials() {
    let origin = url::Url::parse("http://127.0.0.1:1/").unwrap();
    let route = HuggingFaceEmbeddings::fixture(
        "fixture/live".into(),
        "",
        provider_transport().unwrap(),
        &origin,
    );
    assert!(matches!(route.resolve(None).await, Err(EmbeddingError::Credentials)));
}
