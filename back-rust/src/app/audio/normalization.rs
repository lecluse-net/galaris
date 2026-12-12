//! Bounded, disk-backed normalization of one materialized audio or video resource.
//!
//! The decoder receives only the open source descriptor, so it can seek (needed by
//! some MP4 files) without gaining permission to resolve URLs or reopen local files.
//! Segment boundaries are counted on the decoded PCM, independently of MP3 padding.

use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use serde::Deserialize;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, ChildStdin, Command},
    time::timeout,
};
use tokio_util::sync::CancellationToken;

const SAMPLE_RATE: u64 = 32_000;
const SAMPLE_BYTES: u64 = 2;
const PCM_BUFFER_BYTES: usize = 64 * 1024;
const MAX_SOURCE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_CONVERSION_TIME: Duration = Duration::from_secs(120);
pub(crate) const TRANSCRIPTION_CHUNK_SECONDS: u32 = 600;

#[derive(Debug)]
pub(crate) struct AudioChunk {
    pub path: PathBuf,
    pub index: usize,
    pub start_seconds: f64,
    pub end_seconds: f64,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct NormalizationOptions {
    pub chunk_seconds: u32,
    pub max_duration_seconds: Option<f64>,
}

impl Default for NormalizationOptions {
    fn default() -> Self {
        Self {
            chunk_seconds: TRANSCRIPTION_CHUNK_SECONDS,
            max_duration_seconds: None,
        }
    }
}

#[derive(Debug)]
pub(crate) enum NormalizationError {
    InvalidOptions,
    InvalidSource,
    CodecUnavailable(io::Error),
    Io(io::Error),
    NoAudioTrack,
    DecodeFailed,
    EncodeFailed,
    EmptyAudio,
    Cancelled,
    Timeout,
}

impl fmt::Display for NormalizationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidOptions => {
                "Transcription duration and segment size must be positive and finite"
            }
            Self::InvalidSource => {
                "The source must be a non-empty media file no larger than 512 MiB"
            }
            Self::CodecUnavailable(_) => "The audio codec could not be started",
            Self::Io(_) => "The audio conversion files or pipes could not be accessed",
            Self::NoAudioTrack => "The source contains no audio track",
            Self::DecodeFailed => "The first audio track could not be decoded",
            Self::EncodeFailed => "A transcription segment could not be encoded as MP3",
            Self::EmptyAudio => "The source contains no decodable audio",
            Self::Cancelled => "Audio conversion was cancelled",
            Self::Timeout => "Audio conversion exceeded its time budget",
        })
    }
}

impl std::error::Error for NormalizationError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::CodecUnavailable(error) | Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for NormalizationError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Deserialize)]
struct MediaMetadata {
    streams: Vec<TrackMetadata>,
    format: TrackMetadata,
}

#[derive(Deserialize)]
struct TrackMetadata {
    duration: Option<String>,
}

/// Read container metadata without decoding audio, for estimating progress.
pub(crate) async fn media_audio_duration(
    source: &Path,
    cancellation: &CancellationToken,
) -> Result<Option<f64>, NormalizationError> {
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err(NormalizationError::Cancelled),
        result = timeout(MAX_CONVERSION_TIME, probe_duration(source)) => {
            result.map_err(|_| NormalizationError::Timeout)?
        },
    }
}

async fn probe_duration(source: &Path) -> Result<Option<f64>, NormalizationError> {
    let output = codec_command("/usr/bin/ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "a:0",
            "-show_entries",
            "stream=duration:format=duration",
            "-of",
            "json",
            "-protocol_whitelist",
            "fd",
            "-i",
            "fd:",
        ])
        .stdin(open_source(source).await?)
        .output()
        .await
        .map_err(NormalizationError::CodecUnavailable)?;
    if !output.status.success() {
        return Err(NormalizationError::DecodeFailed);
    }
    let metadata: MediaMetadata =
        serde_json::from_slice(&output.stdout).map_err(|_| NormalizationError::DecodeFailed)?;
    let first_track = metadata
        .streams
        .first()
        .ok_or(NormalizationError::NoAudioTrack)?;
    Ok([
        first_track.duration.as_deref(),
        metadata.format.duration.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter_map(|duration| duration.parse::<f64>().ok())
    .find(|duration| duration.is_finite())
    .map(|duration| duration.max(0.0)))
}

/// Converts only the requested prefix, as mono 32 kHz MP3 at 96 kbit/s.
///
/// The caller owns the source and destination staging paths. Partial output from
/// this call is removed on failure or cancellation, without deleting other files.
pub(crate) async fn normalize_for_transcription(
    source: &Path,
    destination: &Path,
    options: NormalizationOptions,
    cancellation: &CancellationToken,
) -> Result<Vec<AudioChunk>, NormalizationError> {
    let (chunk_bytes, maximum_bytes) = sample_limits(options)?;
    if cancellation.is_cancelled() {
        return Err(NormalizationError::Cancelled);
    }

    let mut created = CreatedChunks::default();
    let chunks = tokio::select! {
        biased;
        _ = cancellation.cancelled() => return Err(NormalizationError::Cancelled),
        result = timeout(
            MAX_CONVERSION_TIME,
            convert(source, destination, chunk_bytes, maximum_bytes, &mut created),
        ) => result.map_err(|_| NormalizationError::Timeout)??,
    };
    created.0.clear();
    Ok(chunks)
}

fn sample_limits(options: NormalizationOptions) -> Result<(u64, u64), NormalizationError> {
    if options.chunk_seconds == 0
        || options
            .max_duration_seconds
            .is_some_and(|seconds| !seconds.is_finite() || seconds <= 0.0)
    {
        return Err(NormalizationError::InvalidOptions);
    }
    let maximum_samples = options.max_duration_seconds.map_or(u64::MAX, |seconds| {
        ((seconds * SAMPLE_RATE as f64) as u64).max(1)
    });
    Ok((
        u64::from(options.chunk_seconds) * SAMPLE_RATE * SAMPLE_BYTES,
        maximum_samples.min(u64::MAX / SAMPLE_BYTES) * SAMPLE_BYTES,
    ))
}

#[derive(Default)]
struct CreatedChunks(Vec<PathBuf>);

impl Drop for CreatedChunks {
    fn drop(&mut self) {
        for path in &self.0 {
            if let Err(error) = fs::remove_file(path)
                && error.kind() != io::ErrorKind::NotFound
            {
                tracing::warn!(kind = ?error.kind(), "Could not remove a partial audio segment");
            }
        }
    }
}

fn ffmpeg() -> Command {
    let mut command = codec_command("/usr/bin/ffmpeg");
    command.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-xerror"]);
    command
}

pub(crate) fn codec_command(executable: &str) -> Command {
    let mut command = Command::new(executable);
    command.kill_on_drop(true).env_clear().stderr(Stdio::null());
    #[cfg(target_os = "linux")]
    // SAFETY: this hook only invokes setrlimit and reads errno before exec.
    unsafe {
        command.pre_exec(|| {
            for (resource, maximum) in [
                (libc::RLIMIT_AS, 1024 * 1024 * 1024),
                (libc::RLIMIT_CPU, 110),
                (libc::RLIMIT_FSIZE, 32 * 1024 * 1024),
            ] {
                let limit = libc::rlimit {
                    rlim_cur: maximum,
                    rlim_max: maximum,
                };
                if libc::setrlimit(resource, &limit) != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    command
}

async fn open_source(source: &Path) -> Result<fs::File, NormalizationError> {
    let metadata = tokio::fs::metadata(source).await?;
    if !metadata.is_file() || !(1..=MAX_SOURCE_BYTES).contains(&metadata.len()) {
        return Err(NormalizationError::InvalidSource);
    }
    Ok(tokio::fs::File::open(source).await?.into_std().await)
}

async fn convert(
    source: &Path,
    destination: &Path,
    chunk_bytes: u64,
    maximum_bytes: u64,
    created: &mut CreatedChunks,
) -> Result<Vec<AudioChunk>, NormalizationError> {
    let mut decoder = ffmpeg()
        .args([
            "-threads",
            "1",
            "-protocol_whitelist",
            "fd",
            "-i",
            "fd:",
            "-map",
            "0:a:0",
            "-vn",
            "-sn",
            "-dn",
            "-map_metadata",
            "-1",
            "-ac",
            "1",
            "-ar",
            "32000",
            "-f",
            "s16le",
            "pipe:1",
        ])
        .stdin(open_source(source).await?)
        .stdout(Stdio::piped())
        .spawn()
        .map_err(NormalizationError::CodecUnavailable)?;
    let mut pcm = decoder
        .stdout
        .take()
        .ok_or(NormalizationError::DecodeFailed)?;
    let mut buffer = vec![0_u8; PCM_BUFFER_BYTES];
    let mut total_bytes = 0;
    let mut chunks = Vec::new();
    while total_bytes < maximum_bytes {
        let target = chunk_bytes.min(maximum_bytes - total_bytes);
        let read_limit = target.min(PCM_BUFFER_BYTES as u64) as usize;
        let first = pcm.read(&mut buffer[..read_limit]).await?;
        if first == 0 {
            break;
        }

        fs::create_dir_all(destination)?;
        let index = chunks.len() + 1;
        let path = destination.join(format!("chunk-{index:04}.mp3"));
        let output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        created.0.push(path.clone());
        let (mut encoder, mut input) = start_encoder(output)?;
        input.write_all(&buffer[..first]).await?;
        let mut bytes = first as u64;
        while bytes < target {
            let read_limit = (target - bytes).min(PCM_BUFFER_BYTES as u64) as usize;
            let read = pcm.read(&mut buffer[..read_limit]).await?;
            if read == 0 {
                break;
            }
            input.write_all(&buffer[..read]).await?;
            bytes += read as u64;
        }
        if !bytes.is_multiple_of(SAMPLE_BYTES) {
            return Err(NormalizationError::DecodeFailed);
        }
        drop(input);
        if !encoder.wait().await?.success() || tokio::fs::metadata(&path).await?.len() == 0 {
            return Err(NormalizationError::EncodeFailed);
        }
        chunks.push(AudioChunk {
            path,
            index,
            start_seconds: duration_seconds(total_bytes),
            end_seconds: duration_seconds(total_bytes + bytes),
        });
        total_bytes += bytes;
    }
    if total_bytes == maximum_bytes {
        // Do not decode the remainder just to wait for the process to exit.
        if decoder.try_wait()?.is_none() {
            decoder.kill().await?;
        }
    } else if !decoder.wait().await?.success() {
        return Err(NormalizationError::DecodeFailed);
    }
    if chunks.is_empty() {
        return Err(NormalizationError::EmptyAudio);
    }
    Ok(chunks)
}

fn start_encoder(output: fs::File) -> Result<(Child, ChildStdin), NormalizationError> {
    let mut encoder = ffmpeg()
        .args([
            "-threads",
            "1",
            "-protocol_whitelist",
            "pipe",
            "-f",
            "s16le",
            "-ar",
            "32000",
            "-ac",
            "1",
            "-i",
            "pipe:0",
            "-c:a",
            "libmp3lame",
            "-b:a",
            "96k",
            "-f",
            "mp3",
            "fd:",
        ])
        .stdin(Stdio::piped())
        .stdout(output)
        .spawn()
        .map_err(NormalizationError::CodecUnavailable)?;
    let input = encoder
        .stdin
        .take()
        .ok_or(NormalizationError::EncodeFailed)?;
    Ok((encoder, input))
}

fn duration_seconds(bytes: u64) -> f64 {
    bytes as f64 / (SAMPLE_BYTES * SAMPLE_RATE) as f64
}

#[cfg(test)]
mod tests;
