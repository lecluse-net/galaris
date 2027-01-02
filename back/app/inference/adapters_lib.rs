//! Provider capabilities selected by the server for an admitted model.
use super::{synthesis::SpeechWire, transcription::TranscriptionWire};
use rig_core::completion::CompletionResponse;
pub use super::text::{RigProtocol, TextOptions};

pub struct Adapter {
    pub embedding_match: fn(&str) -> bool,
    pub speech: Option<&'static dyn SpeechWire>,
    pub transcription:
        Option<&'static dyn TranscriptionWire>,
    pub custom_audio: bool,
    pub pcm_only: bool,
    pub protocol: Option<RigProtocol>,
    pub text: fn(bool) -> TextOptions,
    pub reported_cost: fn(&CompletionResponse) -> Option<f64>,
    pub specialties: &'static [&'static str],
    pub embedding_base: fn(&str) -> std::borrow::Cow<'_, str>,
}

impl Adapter {
    pub const DEFAULT: Self = Self {
        embedding_match: |_| false,
        speech: None,
        transcription: None,
        custom_audio: false,
        pcm_only: false,
        protocol: None,
        text: |_| TextOptions::default(),
        reported_cost: |_| None,
        specialties: &[],
        embedding_base: |base| std::borrow::Cow::Borrowed(base),
    };
}
