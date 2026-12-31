//! Model families can appear in the catalog of any compatible gateway.
pub(crate) fn matches_capability(id: &str, capability: &str) -> bool {
    let hints: &[&str] = match capability {
        "embedding" => &["embedding", "embed-", "/embed", "bge-", "e5-"],
        "transcription" => &[
            "whisper",
            "transcrib",
            "speech-to-text",
            "scribe",
            "asr",
            "/stt",
            "-stt",
            "stt-",
        ],
        "speech" => &["text-to-speech", "/tts", "-tts", "tts-", "speech", "voice"],
        "realtime_conversation" => &["gpt-realtime", "realtime-preview"],
        "image_generation" => &[
            "dall-e",
            "gpt-image",
            "imagen",
            "nano-banana",
            "flash-image",
            "flux",
            "stable-diffusion",
            "seedream",
        ],
        _ => &[],
    };
    hints.iter().any(|hint| id.contains(hint))
}
