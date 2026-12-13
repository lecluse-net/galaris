use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(crate) const MAX_OUTPUT_BYTES: usize = 100_000_000;
pub(crate) const MAX_OUTPUTS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Operation {
    SoundGenerate,
    MusicGenerate,
    VideoGenerate,
    ImageRead,
    AudioRead,
    VideoRead,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub operation: Operation,
    pub model: String,
    pub prompt: String,
    #[serde(default)]
    pub lyrics: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub style: String,
    #[serde(default)]
    pub instrumental: bool,
    #[serde(default)]
    pub duration: Option<u32>,
    #[serde(default, rename = "loop")]
    pub repeat_sound: bool,
    #[serde(default)]
    pub resolution: Option<String>,
    #[serde(default)]
    pub aspect_ratio: Option<String>,
    #[serde(default)]
    pub composition: Option<Composition>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Composition {
    pub sections: Vec<Section>,
    #[serde(default)]
    pub styles: Vec<String>,
    #[serde(default)]
    pub avoid_styles: Vec<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Section {
    pub name: String,
    pub duration_ms: u32,
    #[serde(default)]
    pub lyrics: Vec<String>,
    #[serde(default)]
    pub styles: Vec<String>,
    #[serde(default)]
    pub avoid_styles: Vec<String>,
}

impl Request {
    pub(crate) fn valid(&self) -> bool {
        fn length(text: &str, min: usize, max: usize) -> bool {
            !text.contains('\0') && (min..=max).contains(&text.chars().count())
        }
        let styles = |styles: &Vec<String>| {
            styles.len() <= 16 && styles.iter().all(|text| length(text, 1, 200))
        };
        length(&self.model, 1, 255)
            && !self.model.chars().any(char::is_control)
            && length(&self.prompt, 1, 10_000)
            && !self.prompt.trim().is_empty()
            && length(&self.title, 0, 100)
            && length(&self.style, 0, 1000)
            && self
                .lyrics
                .as_deref()
                .is_none_or(|value| length(value, 0, 5000))
            && self
                .resolution
                .as_deref()
                .is_none_or(|value| length(value, 0, 20))
            && self
                .aspect_ratio
                .as_deref()
                .is_none_or(|value| length(value, 0, 20))
            && self.duration.is_none_or(|n| (1..=600).contains(&n))
            && self.composition.as_ref().is_none_or(|plan| {
                (1..=30).contains(&plan.sections.len())
                    && styles(&plan.styles)
                    && styles(&plan.avoid_styles)
                    && plan.sections.iter().all(|section| {
                        length(&section.name, 1, 100)
                            && !section.name.contains(['\n', '\r', '[', ']'])
                            && (3000..=120_000).contains(&section.duration_ms)
                            && styles(&section.styles)
                            && styles(&section.avoid_styles)
                            && section.lyrics.len() <= 30
                            && section
                                .lyrics
                                .iter()
                                .all(|line| length(line, 1, 200) && !line.contains(['\n', '\r']))
                    })
            })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameRole {
    First,
    Last,
}

pub(crate) struct Frame {
    pub role: FrameRole,
    pub media_type: &'static str,
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

pub(crate) enum ArtifactSource {
    Content(Vec<u8>),
    PublicUrl(url::Url),
}

pub(crate) struct Artifact {
    pub external_id: String,
    pub media_type: MediaType,
    pub source: ArtifactSource,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MediaType {
    Mp4,
    Mp3,
    Wav,
}

impl MediaType {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        match name {
            "video/mp4" => Some(Self::Mp4),
            "audio/mpeg" => Some(Self::Mp3),
            "audio/wav" => Some(Self::Wav),
            _ => None,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Mp4 => "video/mp4",
            Self::Mp3 => "audio/mpeg",
            Self::Wav => "audio/wav",
        }
    }

    pub(crate) fn valid(self, bytes: &[u8]) -> bool {
        if bytes.is_empty() || bytes.len() > MAX_OUTPUT_BYTES {
            return false;
        }
        match self {
            Self::Mp4 => bytes.get(4..8) == Some(b"ftyp"),
            Self::Mp3 => {
                bytes.starts_with(b"ID3") || matches!(bytes,[0xff,flags,..] if flags&0xe0==0xe0)
            }
            Self::Wav => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE"),
        }
    }
}

pub(crate) enum Observation {
    Running {
        external_id: String,
    },
    Unknown,
    Failed,
    Cancelled {
        cost: Option<f64>,
    },
    Complete {
        external_id: Option<String>,
        artifacts: Vec<Artifact>,
        cost: Option<f64>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExchangeError {
    InvalidRequest,
    Rejected,
    Unavailable,
    UncertainSubmission,
    InvalidOutput,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    Queued,
    Running,
    Waiting,
    Cancelling,
    Success,
    Error,
    Cancelled,
    Unknown,
}

impl Status {
    pub(crate) fn terminal(self) -> bool {
        matches!(self, Self::Success | Self::Error | Self::Cancelled)
    }
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Cancelling => "cancelling",
            Self::Success => "success",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
            Self::Unknown => "unknown",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        [
            Self::Queued,
            Self::Running,
            Self::Waiting,
            Self::Cancelling,
            Self::Success,
            Self::Error,
            Self::Cancelled,
            Self::Unknown,
        ]
        .into_iter()
        .find(|status| status.name() == text)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Failure {
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Snapshot {
    pub status: Status,
    pub output: Option<Value>,
    pub error: Option<Failure>,
}
