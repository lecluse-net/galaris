//! Provider-neutral events. Untrusted provider text is never an authorization.
use serde_json::Value;

crate::execution_ports::execution_port! {
    types { type Session; }
    constants { const DEFAULT_TRANSCRIPTION: &'static str; }
    sync {}
    async {}
}

pub(crate) const SAMPLE_RATE: u32 = 24_000;

pub(crate) struct Tool {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

pub(crate) struct Settings<'a> {
    pub model: &'a str,
    pub voice: Option<&'a str>,
    pub instructions: &'a str,
    pub tools: &'a [Tool],
    pub output_audio: bool,
    pub input_transcription: Option<&'a str>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TextChannel {
    Text,
    AudioTranscript,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Completed,
    Interrupted,
    Failed,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Event {
    Ready,
    SpeechStarted,
    InputTranscript { item: String, text: String },
    InputCommitted {
        item: String,
    },
    ResponseStarted {
        response: String,
    },
    OutputItem {
        response: String,
        item: String,
    },
    Audio {
        response: String,
        item: String,
        pcm: Vec<u8>,
    },
    Text {
        response: String,
        item: String,
        channel: TextChannel,
        text: String,
    },
    ToolCall {
        response: String,
        item: String,
        call: String,
        name: String,
        arguments: String,
    },
    Finished {
        response: String,
        outcome: Outcome,
    },
    Error,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Configuration,
    Protocol,
    Unavailable,
    Closed,
}
