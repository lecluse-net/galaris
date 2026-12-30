//! Batch speech transcription for a resource already materialized by its owner.
//!
//! The caller owns resource ACL checks and supplies the speech-to-text port.
//! Each port invocation admits the current agent, model, and execution context
//! through LLM's normal authority and accounting before issuing a provider call.

use std::{
    fs,
    future::Future,
    io,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::normalization::{NormalizationError, NormalizationOptions, normalize_for_transcription};

pub(crate) const TRANSCRIPTION_MIME: &str = "audio/mpeg";

pub(crate) struct SpeechInput {
    pub index: usize,
    pub bytes: Vec<u8>,
    pub mime_type: &'static str,
    pub language: String,
}

#[derive(Debug, PartialEq)]
pub(crate) struct TranscriptSegment {
    pub index: usize,
    pub start_seconds: f64,
    pub end_seconds: f64,
    pub transcript: String,
}

#[derive(Debug)]
pub(crate) enum TranscriptionError<E> {
    Normalization(NormalizationError),
    Filesystem(io::Error),
    Provider(E),
    EmptyTranscript,
    Cancelled,
}

/// Returns timestamped verbatim segments. No incomplete export is published here.
pub(crate) async fn transcribe_materialized<F, Fut, E>(
    source: &Path,
    scratch_root: &Path,
    options: NormalizationOptions,
    language: &str,
    cancellation: &CancellationToken,
    mut speech_to_text: F,
) -> Result<Vec<TranscriptSegment>, TranscriptionError<E>>
where
    F: FnMut(SpeechInput) -> Fut,
    Fut: Future<Output = Result<String, E>>,
{
    if cancellation.is_cancelled() {
        return Err(TranscriptionError::Cancelled);
    }
    let staging = Staging::create(scratch_root).map_err(TranscriptionError::Filesystem)?;
    let chunks = normalize_for_transcription(source, &staging.0, options, cancellation)
        .await
        .map_err(|error| match error {
            NormalizationError::Cancelled => TranscriptionError::Cancelled,
            other => TranscriptionError::Normalization(other),
        })?;
    let mut segments = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        let bytes = tokio::fs::read(&chunk.path)
            .await
            .map_err(TranscriptionError::Filesystem)?;
        let transcript = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(TranscriptionError::Cancelled),
            result = speech_to_text(SpeechInput {
                index: chunk.index,
                bytes,
                mime_type: TRANSCRIPTION_MIME,
                language: language.to_owned(),
            }) => result.map_err(TranscriptionError::Provider)?,
        };
        let transcript = transcript.trim();
        if transcript.is_empty() {
            return Err(TranscriptionError::EmptyTranscript);
        }
        segments.push(TranscriptSegment {
            index: chunk.index,
            start_seconds: chunk.start_seconds,
            end_seconds: chunk.end_seconds,
            transcript: transcript.to_owned(),
        });
    }
    Ok(segments)
}

struct Staging(PathBuf);

impl Staging {
    fn create(root: &Path) -> io::Result<Self> {
        let directory = root.join(format!("audio-stt-{}", Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&directory)?;
        Ok(Self(directory))
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(kind = ?error.kind(), "Could not remove private transcription staging");
        }
    }
}

impl<E: std::fmt::Display> std::fmt::Display for TranscriptionError<E> {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Normalization(error) => write!(out, "Audio normalization failed: {error}"),
            Self::Filesystem(error) => write!(out, "Audio staging failed: {}", error.kind()),
            Self::Provider(error) => write!(out, "Transcription provider failed: {error}"),
            Self::EmptyTranscript => out.write_str("Empty transcript"),
            Self::Cancelled => out.write_str("Transcription cancelled"),
        }
    }
}
