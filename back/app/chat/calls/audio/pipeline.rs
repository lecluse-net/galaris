//! Half-duplex model turns over a duplex WebRTC transport. Keep listening
//! while an answer is being prepared or played so the caller can interrupt.
use super::{Audio, Error, FRAME, SAMPLE_RATE};
use crate::app::{
    chat::{message_router, speech_status::playback::spoken_text},
    conversation::text_admission,
    llm::{chat_dictation, chat_speech},
    voice::browser::{Pipeline, profile},
};
use std::{collections::VecDeque, process::Stdio, time::Duration};
use tokio::{
    io::AsyncWriteExt,
    process::Command,
    time::{Instant, sleep_until},
};
use uuid::Uuid;

const PAUSE: Duration = Duration::from_millis(600);
// RIFF stores 36 bytes of headers plus PCM in a 32-bit chunk length.
const WAV_SAMPLES: usize = (u32::MAX as usize - 36) / size_of::<i16>();

#[derive(Default)]
struct Capture {
    samples: Vec<i16>,
    voiced: usize,
    confirmed: bool,
    end: Option<Instant>,
}

impl Capture {
    fn push(&mut self, frame: Vec<i16>) -> Result<bool, Error> {
        if frame.len() != FRAME {
            return Err(Error::Protocol);
        }
        let energy: i64 = frame.iter().map(|&s| i64::from(s).pow(2)).sum();
        let speech = energy > FRAME as i64 * 300 * 300;
        if speech {
            self.voiced += 1;
            self.end = Some(Instant::now() + PAUSE);
        }
        if !speech && !self.confirmed {
            self.voiced = 0;
            self.end = None;
        }
        self.samples.extend(frame);
        if self.end.is_none() && self.samples.len() > FRAME * 8 {
            self.samples.drain(..FRAME);
        }
        if self.samples.len() > WAV_SAMPLES - FRAME {
            self.end = Some(Instant::now());
        }
        let started = !self.confirmed && self.voiced >= 5;
        self.confirmed |= started;
        Ok(started)
    }

    fn finish(&mut self) -> Option<Vec<u8>> {
        let turn = std::mem::take(self);
        if !turn.confirmed {
            return None;
        }
        let size = (turn.samples.len() * 2) as u32;
        let mut wav = Vec::with_capacity(size as usize + 44);
        wav.extend(b"RIFF");
        wav.extend((size + 36).to_le_bytes());
        wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        wav.extend(SAMPLE_RATE.to_le_bytes());
        wav.extend((SAMPLE_RATE * 2).to_le_bytes());
        wav.extend(b"\x02\0\x10\0data");
        wav.extend(size.to_le_bytes());
        wav.extend(turn.samples.into_iter().flat_map(i16::to_le_bytes));
        Some(wav)
    }
}

async fn decode(bytes: Vec<u8>) -> Result<VecDeque<i16>, Error> {
    let mut child = Command::new("/usr/bin/ffmpeg")
        .args([
            "-nostdin",
            "-v",
            "error",
            "-protocol_whitelist",
            "pipe",
            "-f",
            "mp3",
            "-i",
            "pipe:0",
            "-ac",
            "1",
            "-ar",
            &SAMPLE_RATE.to_string(),
            "-f",
            "s16le",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| Error::Unavailable)?;
    let mut input = child.stdin.take().ok_or(Error::Unavailable)?;
    let write = async move { input.write_all(&bytes).await };
    let (_, output) =
        tokio::try_join!(write, child.wait_with_output()).map_err(|_| Error::Unavailable)?;
    if !output.status.success() || output.stdout.is_empty() {
        return Err(Error::Protocol);
    }
    Ok(output
        .stdout
        .chunks_exact(2)
        .map(|p| i16::from_le_bytes([p[0], p[1]]))
        .collect())
}

async fn transcribe(ctx: &Pipeline, id: Uuid, wav: Vec<u8>) -> Result<Option<Uuid>, Error> {
    ctx.input_status(&id.to_string(), "started")
        .await
        .map_err(|_| Error::Configuration)?;
    let result = chat_dictation::transcribe(
        &ctx.state,
        ctx.authorize().await.map_err(|_| Error::Configuration)?,
        &ctx.actor,
        ctx.agent,
        "audio/wav",
        wav,
        ctx.language.clone(),
    )
    .await;
    let Ok(text) = result else {
        ctx.input_status(&id.to_string(), "failed")
            .await
            .map_err(|_| Error::Configuration)?;
        tracing::warn!("Voice transcription failed, resuming the call");
        return Ok(None);
    };
    if text.trim().is_empty() {
        ctx.input_status(&id.to_string(), "completed")
            .await
            .map_err(|_| Error::Configuration)?;
        return Ok(None);
    }
    submit(ctx, id, text).await.map(Some)
}

pub(super) async fn submit(ctx: &Pipeline, id: Uuid, text: String) -> Result<Uuid, Error> {
    match message_router::submit_voice(ctx, id, text).await {
        Ok(input) => Ok(input),
        Err(status) => {
            tracing::warn!(%status, "Chat rejected a spoken message");
            let _ = ctx.input_status(&id.to_string(), "failed").await;
            Err(Error::Unavailable)
        }
    }
}

pub(super) async fn response(ctx: &Pipeline, input: Uuid) -> Result<String, Error> {
    loop {
        if let Some(text) =
            text_admission::spoken_output(&ctx.state.pool, ctx.room, input, ctx.actor.user.id)
                .await
                .map_err(|_| Error::Unavailable)?
        {
            return Ok(spoken_text(&text));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn answer(ctx: &Pipeline, input: Option<Uuid>) -> Result<VecDeque<i16>, Error> {
    let text = match input {
        None => profile::greeting(&ctx.language).to_owned(),
        Some(id) => response(ctx, id).await?,
    };
    if text.is_empty() {
        return Ok(VecDeque::new());
    }
    let bytes = chat_speech::synthesize(
        &ctx.state,
        ctx.authorize().await.map_err(|_| Error::Configuration)?,
        &ctx.actor,
        ctx.agent,
        text.clone(),
        ctx.language.clone(),
    )
    .await
    .map_err(|_| Error::Unavailable)?;
    let samples = decode(bytes).await?;
    if input.is_none() {
        ctx.greet(&text).await.map_err(|_| Error::Configuration)?;
    }
    Ok(samples)
}

pub(in crate::app::chat::calls) async fn run(mut audio: Audio, ctx: Pipeline) -> Result<(), Error> {
    let mut capture = Capture::default();
    // The peer is connected. Start speaking without waiting for microphone activity.
    let mut pending = Some(Box::pin(answer(&ctx, None)));
    let mut recognizing = None;
    let mut turns = VecDeque::new();
    let mut playback = VecDeque::new();
    let speaker = audio.outgoing.clone();
    loop {
        if recognizing.is_none()
            && let Some(wav) = turns.pop_front()
        {
            recognizing = Some(Box::pin(transcribe(&ctx, Uuid::new_v4(), wav)));
        }
        let paused = capture.confirmed || recognizing.is_some();
        let end = capture.end;
        tokio::select! {
            biased;
            _ = speaker.closed() => return Ok(()),
            _ = sleep_until(end.unwrap_or_else(Instant::now)), if end.is_some() => {
                if let Some(wav) = capture.finish() {
                    turns.push_back(wav);
                }
            }
            next = audio.incoming.recv() => {
                let Some(frame) = next else { return Ok(()) };
                if capture.push(frame)? {
                    audio.pause(&mut playback);
                }
            }
            result = async { recognizing.as_mut().unwrap().await }, if recognizing.is_some() => {
                recognizing = None;
                if let Some(input) = result? {
                    playback.clear();
                    pending = Some(Box::pin(answer(&ctx, Some(input))));
                }
            }
            result = async { pending.as_mut().unwrap().await }, if pending.is_some() => {
                pending = None;
                match result {
                    Ok(samples) => playback = samples,
                    Err(Error::Configuration) => return Err(Error::Configuration),
                    Err(_) => {
                        tracing::warn!("Voice response failed, keeping the call open");
                    }
                }
            }
            permit = speaker.reserve(), if !paused && !playback.is_empty() => {
                let Ok(permit) = permit else { return Ok(()) };
                let mut frame: Vec<_> = playback.drain(..FRAME.min(playback.len())).collect();
                frame.resize(FRAME, 0);
                permit.send(frame);
            }
        }
    }
}

#[test]
fn continuous_speech_is_not_cut_at_45_seconds() {
    let mut capture = Capture::default();
    for _ in 0..(50 * 46) {
        capture.push(vec![1000; FRAME]).unwrap();
    }
    assert!(capture.end.is_some_and(|end| end > Instant::now()));
    assert_eq!(
        capture.finish().unwrap().len(),
        44 + 46 * SAMPLE_RATE as usize * 2
    );
}

#[test]
fn pipeline_ignores_noise_and_starts_a_fresh_turn_after_interruption() {
    let mut capture = Capture::default();
    for _ in 0..80 {
        assert!(!capture.push(vec![10; FRAME]).unwrap());
    }
    assert!(capture.finish().is_none());
    for _ in 0..10 {
        assert!(!capture.push(vec![2000; FRAME]).unwrap());
        assert!(!capture.push(vec![0; FRAME]).unwrap());
    }
    assert!(capture.finish().is_none());
    for i in 1..=12 {
        assert_eq!(capture.push(vec![2000; FRAME]).unwrap(), i == 5);
    }
    let wav = capture.finish().unwrap();
    assert_eq!(wav.len(), 44 + 12 * FRAME * 2);
    assert_eq!(&wav[24..28], &SAMPLE_RATE.to_le_bytes());
    assert!(capture.finish().is_none());
}
