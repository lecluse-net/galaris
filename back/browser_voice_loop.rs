//! Composition of the Browser Voice transport with the three admitted
//! native effects. This module is deliberately not mounted as an HTTP route.

use std::{future::pending, sync::Arc, time::Duration};

use galaris_conversation::standalone_voice_round as rounds;
use galaris_database::{PgPool, Settings};
use galaris_llm::{
    standalone_responses::Completed, standalone_speech as tts, standalone_transcription as stt,
};
use galaris_messenger::standalone_voice_journal as journal;
use galaris_params::ParameterEncryption;
use galaris_voice::{
    browser_supervisor::{Binding, Stop, Supervisor},
    rtc_media::{MediaEndpoint, OutgoingOpus},
    rtc_pcm::{self, Capture, Frame, Playback},
    silero_vad::{self, Detector, InvalidModel},
    standalone_voice_session::{SessionAuthority, Terminal, VoiceSession},
    voice_cascade::{BargeIn, CaptureEpoch, CaptureEvent, Decision, Segmenter, Utterance},
};
use tokio::{
    sync::watch,
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};

const CAPTURE_STALL: Duration = Duration::from_millis(800);
const WATCH_TICK: Duration = Duration::from_millis(250);
const DB_FENCE_DEADLINE: Duration = Duration::from_secs(5);
const LEASE_TICK: Duration = Duration::from_secs(10);
const LAST_WRITE_DEADLINE: Duration = Duration::from_secs(8);

/// The application supplies a real per-call speech classifier. Neither
/// arbitrary PCM energy nor synthetic test tones are a production default.
pub trait SpeechClassifier {
    fn voiced(&mut self, frame: &Frame) -> bool;
    fn packet_loss(&mut self);
}

impl SpeechClassifier for Detector {
    fn voiced(&mut self, frame: &Frame) -> bool {
        self.classify(frame)
    }

    fn packet_loss(&mut self) {
        self.reset();
    }
}

/// Check the packaged Silero weights before allocating a peer. An invalid
/// asset never falls back to a different speech policy.
pub fn silero_classifier() -> Result<Detector, InvalidModel> {
    Ok(Detector::new(silero_vad::embedded_model()?))
}

pub struct Environment<A> {
    pub db: PgPool,
    pub settings: Settings,
    pub encryption: Arc<ParameterEncryption>,
    pub authority: A,
}

struct Effects<A> {
    env: Arc<Environment<A>>,
    binding: Binding,
    session: String,
    language: String,
}

impl<A: SessionAuthority> Effects<A> {
    async fn transcribe(
        &self,
        utterance: Utterance,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<String, String> {
        let wav = utterance
            .into_wav()
            .map_err(|error| format!("Voice WAV: {error:?}"))?;
        let audio = stt::Audio::new(
            wav,
            stt::Format::Wav,
            Some("call-turn.wav".into()),
            self.language.clone(),
        )
        .ok_or("Voice recording exceeded its transcription contract")?;
        let db = |error| self.env.settings.diagnostic(&error);
        let mut tx = self.env.db.begin().await.map_err(db)?;
        if *cancel.borrow()
            || !self
                .env
                .authority
                .allows(&mut tx, &self.binding)
                .await
                .map_err(db)?
        {
            return Ok(String::new());
        }
        let stt::Selection::Model(model) = stt::model(&mut tx, self.binding.agent())
            .await
            .map_err(db)?
        else {
            return Err("The call's transcription resource is unavailable.".into());
        };
        let key = self
            .env
            .encryption
            .decrypt_credential(&model.encrypted_key)
            .map_err(|_| "The call's transcription credential is unavailable.")?;
        let source = stt::VoiceSource {
            session: &self.session,
            room: self.binding.canonical_room(),
            agent: self.binding.agent(),
            requester: self.binding.owner(),
        };
        let stt::Admission::Submission(submission) =
            stt::reserve_voice(&mut tx, model, key, source, &audio)
                .await
                .map_err(db)?
        else {
            return Ok(String::new());
        };
        let call_id = submission.call_id().to_owned();
        tx.commit().await.map_err(db)?;
        let receipt = tokio::select! {
            biased;
            _ = cancelled(&mut cancel) => stt::Receipt::interrupted(),
            result = submission.send(audio) => result,
        };
        let mut tx = self.env.db.begin().await.map_err(db)?;
        let (kind, text) = receipt.record(&mut tx, &self.env.settings, call_id).await?;
        tx.commit().await.map_err(db)?;
        Ok(if matches!(kind, stt::ResultKind::Transcribed) {
            text
        } else {
            String::new()
        })
    }

    fn room(&self) -> journal::Room<'_> {
        journal::Room {
            id: self.binding.canonical_room(),
            external_id: self.binding.external_room(),
            connection: self.binding.connection(),
            agent: self.binding.agent(),
            requester: self.binding.owner(),
        }
    }

    async fn answer(
        &self,
        text: String,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<Option<Rendered>, String> {
        let db = |error| self.env.settings.diagnostic(&error);
        let mut tx = self.env.db.begin().await.map_err(db)?;
        if *cancel.borrow()
            || !self
                .env
                .authority
                .allows(&mut tx, &self.binding)
                .await
                .map_err(db)?
        {
            return Ok(None);
        }
        let rounds::Start::Started(round) =
            rounds::start(&mut tx, &self.session, &self.room(), &self.language, &text)
                .await
                .map_err(db)?
        else {
            return Ok(None);
        };
        tx.commit().await.map_err(db)?;
        match self.render(&round, &mut cancel).await {
            Ok(Some(pcm)) => Ok(Some(Rendered { round, pcm })),
            outcome => {
                let interrupted = *cancel.borrow();
                self.stop_round(&round, interrupted).await?;
                outcome.map(|_| None)
            }
        }
    }

    async fn render(
        &self,
        round: &rounds::VoiceRound,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Option<Vec<u8>>, String> {
        let db = |error| self.env.settings.diagnostic(&error);
        for _ in 0..2 {
            let mut tx = self.env.db.begin().await.map_err(db)?;
            if *cancel.borrow()
                || !self.env.authority.allows(&mut tx, &self.binding).await.map_err(db)?
            {
                return Ok(None);
            }
            let (submission, secondary) = match rounds::next_provider(&mut tx, round, &self.env.encryption).await.map_err(db)?? {
                rounds::ProviderNext::Submit { request, secondary } => (request, secondary),
                rounds::ProviderNext::Receipt => break,
                rounds::ProviderNext::NoReply => return Ok(None),
            };
            tx.commit().await.map_err(db)?;
            let receipt = {
                let request = submission.send();
                tokio::pin!(request);
                loop {
                    let receipt = tokio::select! {
                        biased;
                        _ = cancelled(cancel) => Some(Completed::interrupted()),
                        result = &mut request => Some(result),
                        _ = sleep(LEASE_TICK) => None,
                    };
                    if let Some(receipt) = receipt { break receipt; }
                    if !self.renew(round).await.unwrap_or(false) { break Completed::interrupted(); }
                }
            };
            let explicit_refusal = !secondary && receipt.voice_primary_refused();
            let mut tx = self.env.db.begin().await.map_err(db)?;
            rounds::record_call(&mut tx, &self.env.settings, round, receipt, secondary).await?;
            tx.commit().await.map_err(db)?;
            if !explicit_refusal { break; }
        }
        if *cancel.borrow() {
            return Ok(None);
        }

        let mut tx = self.env.db.begin().await.map_err(db)?;
        if !self
            .env
            .authority
            .allows(&mut tx, &self.binding)
            .await
            .map_err(db)?
        {
            return Ok(None);
        }
        let Some(text) = rounds::speech_text(&mut tx, round).await.map_err(db)? else {
            return Ok(None);
        };
        let mut voices = tts::agent_selections(&mut tx, &[self.binding.agent()])
            .await
            .map_err(db)?;
        let Some((_, tts::Selection::Voice(voice))) = voices.pop() else {
            return Err("The account's speech resource is unavailable.".into());
        };
        let key = self
            .env
            .encryption
            .decrypt_credential(voice.encrypted_key())
            .map_err(|_| "The call's speech credential is unavailable.")?;
        tx.commit().await.map_err(db)?;
        // The narrow batch Voice profile has one complete bounded fragment.
        // TTS uses the standard provider speech resource, never a cloned
        // personal preference or a second inference receipt.
        let _speech_capacity = tokio::select! {
            biased;
            _ = cancelled(cancel) => return Ok(None),
            capacity = tts::speech_buffer() => capacity.ok_or("Voice synthesis buffers are busy.")?,
        };
        let pcm = {
            let request = voice.voice_pcm(&key, &text);
            tokio::pin!(request);
            loop {
                let pcm = tokio::select! {
                    biased;
                    _ = cancelled(cancel) => return Ok(None),
                    audio = &mut request => Some(audio?),
                    _ = sleep(LEASE_TICK) => None,
                };
                if let Some(pcm) = pcm {
                    break pcm;
                }
                if !self.renew(round).await? {
                    return Ok(None);
                }
            }
        };
        let mut tx = self.env.db.begin().await.map_err(db)?;
        if !self
            .env
            .authority
            .allows(&mut tx, &self.binding)
            .await
            .map_err(db)?
            || rounds::speech_text(&mut tx, round)
                .await
                .map_err(db)?
                .as_deref()
                != Some(&text)
        {
            return Ok(None);
        }
        let mut current = tts::agent_selections(&mut tx, &[self.binding.agent()])
            .await
            .map_err(db)?;
        if !matches!(current.pop(), Some((_, tts::Selection::Voice(after))) if after == voice) {
            return Ok(None);
        }
        tx.commit().await.map_err(db)?;
        Ok(Some(pcm))
    }

    async fn stop_round(
        &self,
        round: &rounds::VoiceRound,
        interrupted: bool,
    ) -> Result<(), String> {
        let db = |error| self.env.settings.diagnostic(&error);
        let mut tx = self.env.db.begin().await.map_err(db)?;
        rounds::stop(&mut tx, round, interrupted)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)
    }

    async fn renew(&self, round: &rounds::VoiceRound) -> Result<bool, String> {
        let db = |error| self.env.settings.diagnostic(&error);
        let operation = async {
            let mut tx = self.env.db.begin().await.map_err(db)?;
            let live = self
                .env
                .authority
                .allows(&mut tx, &self.binding)
                .await
                .map_err(db)?
                && rounds::renew(&mut tx, round).await.map_err(db)?;
            tx.commit().await.map_err(db)?;
            Ok(live)
        };
        timeout(DB_FENCE_DEADLINE, operation)
            .await
            .map_err(|_| "Voice lease renewal timed out.")?
    }

    async fn delivered(&self, round: &rounds::VoiceRound) -> Result<(), String> {
        let db = |error| self.env.settings.diagnostic(&error);
        let mut tx = self.env.db.begin().await.map_err(db)?;
        if !self
            .env
            .authority
            .allows(&mut tx, &self.binding)
            .await
            .map_err(db)?
            || rounds::deliver(&mut tx, round).await.map_err(db)?.is_none()
        {
            tx.rollback().await.map_err(db)?;
            return self.stop_round(round, true).await;
        }
        tx.commit().await.map_err(db)
    }
}

struct Rendered {
    round: rounds::VoiceRound,
    pcm: Vec<u8>,
}

struct Job<T> {
    task: JoinHandle<Result<T, String>>,
    cancel: watch::Sender<bool>,
}

async fn cancelled(cancel: &mut watch::Receiver<bool>) {
    let _ = cancel.wait_for(|cancelled| *cancelled).await;
}

async fn job<T>(job: &mut Option<Job<T>>) -> Result<T, String> {
    match job {
        Some(active) => (&mut active.task)
            .await
            .map_err(|_| "Voice operation terminated without a receipt.".to_owned())?,
        None => pending().await,
    }
}

struct Speech {
    round: rounds::VoiceRound,
    packets: std::collections::VecDeque<Vec<u8>>,
    total: usize,
    generation: u64,
    waiting_for_write: Option<Instant>,
    renew_at: Instant,
}

impl Speech {
    fn new(
        round: rounds::VoiceRound,
        pcm: Vec<u8>,
        generation: u64,
    ) -> Result<Self, (rounds::VoiceRound, String)> {
        match Self::packets(&pcm) {
            Ok(packets) => {
                let total = packets.len();
                Ok(Self {
                    round,
                    packets,
                    total,
                    generation,
                    waiting_for_write: None,
                    renew_at: Instant::now() + LEASE_TICK,
                })
            }
            Err(error) => Err((round, error)),
        }
    }

    fn packets(pcm: &[u8]) -> Result<std::collections::VecDeque<Vec<u8>>, String> {
        let mut encoder = Playback::new().map_err(|error| format!("Voice encode: {error:?}"))?;
        rtc_pcm::speech_frames(pcm, tts::MAX_VOICE_PCM_BYTES)
            .map_err(|error| format!("Voice PCM: {error:?}"))?
            .map(|frame| encoder.packet(&frame).map(<[u8]>::to_vec))
            .collect::<Result<std::collections::VecDeque<_>, _>>()
            .map_err(|error| format!("Voice Opus: {error:?}"))
    }
}

/// One media endpoint, one durable session and at most one audible generation.
/// A provisional voice onset pauses playback without losing it. Only a
/// confirmed nonempty transcript fences the old response and opens another.
pub async fn run<A: SessionAuthority + Send + Sync + 'static>(
    env: Arc<Environment<A>>,
    binding: Binding,
    mut session: VoiceSession,
    language: String,
    supervisor: &Supervisor,
    call_id: &str,
    mut media: MediaEndpoint,
    mut classifier: impl SpeechClassifier,
    mut stop: watch::Receiver<bool>,
) -> Result<(), String> {
    let owner = Arc::new(Effects {
        env,
        binding,
        session: session.id().to_owned(),
        language,
    });
    let mut capture = Capture::new().map_err(|error| format!("Voice decode: {error:?}"))?;
    let mut media_clock = tokio::time::interval(Duration::from_millis(10));
    let mut fence_clock = tokio::time::interval(WATCH_TICK);
    let mut segmenter = Segmenter::default();
    let mut barge_in = BargeIn::default();
    let mut epoch = None;
    let mut stt_epoch = None;
    let mut stt = None;
    let mut effect: Option<Job<Option<Rendered>>> = None;
    let mut prepared = None;
    let mut speech: Option<Speech> = None;
    let mut frames = vec![];
    let mut paused = false;
    let mut last_input = Instant::now();

    let result: Result<(), String> = async {
        loop {
            let event = tokio::select! {
                biased;
                _ = cancelled(&mut stop) => break,
                _ = fence_clock.tick() => {
                    if !timeout(DB_FENCE_DEADLINE, session.still_live(&owner.env.authority))
                        .await.is_ok_and(|value| matches!(value, Ok(true))) { break; }
                    None
                }
                result = job(&mut stt) => {
                    stt = None;
                    if let Some(done) = stt_epoch.take() {
                        match barge_in.transcribed(done, result.as_deref().ok()) {
                            Decision::Superseded => {}
                            Decision::Resume => {
                                paused = false;
                                if let Some(speech) = &mut speech
                                    && speech.waiting_for_write.is_some() {
                                    speech.waiting_for_write = Some(Instant::now());
                                }
                                media.set_paused(media.generation(), false).map_err(|error| format!("Voice resuming: {error:?}"))?;
                            }
                            Decision::Interrupt(text) => {
                                let next = media.interrupt().map_err(|error| format!("Voice interruption: {error:?}"))?;
                                media.set_paused(next, false).map_err(|error| format!("Voice resuming: {error:?}"))?;
                                paused = false;
                                if let Some(active) = &effect { active.cancel.send_replace(true); }
                                if let Some(previous) = speech.take() { owner.stop_round(&previous.round, true).await?; }
                                prepared = Some(text);
                            }
                        }
                    }
                    None
                }
                result = job(&mut effect) => {
                    let interrupted = effect.take().is_some_and(|job| *job.cancel.borrow());
                    if let Some(rendered) = result? {
                        if interrupted {
                            owner.stop_round(&rendered.round, true).await?;
                        } else {
                            match Speech::new(rendered.round, rendered.pcm, media.generation()) {
                                Ok(next) => speech = Some(next),
                                Err((round, error)) => {
                                    owner.stop_round(&round, false).await?;
                                    return Err(error);
                                }
                            }
                        }
                    }
                    None
                }
                _ = media_clock.tick() => {
                    if let Some(playback) = &mut speech && playback.renew_at <= Instant::now() {
                        if !owner.renew(&playback.round).await? {
                            return Err("The Voice playback lease was withdrawn.".into());
                        }
                        playback.renew_at = Instant::now() + LEASE_TICK;
                    }
                    if !paused && let Some(playback) = &mut speech {
                        if let Some(bytes) = playback.packets.front() {
                            let packet = OutgoingOpus::new(
                                playback.generation, rtc_pcm::FRAME_SAMPLES as u16,
                                playback.packets.len() == playback.total, bytes.clone().into(),
                            ).map_err(|error| format!("Voice playback: {error:?}"))?;
                            let last = playback.packets.len() == 1;
                            let packet = if last { packet.last_in_generation() } else { packet };
                            // Never wait behind a full playback queue while
                            // capture is live. A timed-out send is not queued.
                            if let Ok(result) = timeout(Duration::from_millis(1), media.send(packet)).await {
                                result.map_err(|error| format!("Voice playback: {error:?}"))?;
                                playback.packets.pop_front();
                                if last { playback.waiting_for_write = Some(Instant::now()); }
                            }
                        } else if media.playback_receipt(playback.generation) {
                            let completed = speech.take().expect("checked playback");
                            owner.delivered(&completed.round).await?;
                        } else if playback.waiting_for_write.is_some_and(|last| last.elapsed() >= LAST_WRITE_DEADLINE) {
                            return Err("The terminal Voice packet did not reach the local transport.".into());
                        }
                    }
                    if last_input.elapsed() >= CAPTURE_STALL { segmenter.track_stalled() } else { None }
                }
                packet = media.receive() => {
                    let Some(packet) = packet else { break };
                    last_input = Instant::now();
                    match capture.packet(packet.sequence, packet.timestamp, &packet.payload, &mut frames) {
                        Ok(disjoint) => {
                            if disjoint {
                                classifier.packet_loss();
                                // Keep an active utterance on a small RTP
                                // loss, but never splice partial PCM frames.
                            }
                        }
                        Err(_) => frames.clear(),
                    }
                    None
                }
            };
            if let Some(event) = event {
                handle_capture(event, &media, &mut epoch, &mut barge_in, &mut paused, &mut stt, &mut stt_epoch, &owner)?;
            }
            for frame in frames.drain(..) {
                let voiced = classifier.voiced(&frame);
                if let Some(event) = segmenter.input(frame, voiced) {
                    handle_capture(event, &media, &mut epoch, &mut barge_in, &mut paused, &mut stt, &mut stt_epoch, &owner)?;
                }
            }
            if effect.is_none() && let Some(text) = prepared.take() {
                let owner = owner.clone();
                let (cancel, receiver) = watch::channel(false);
                effect = Some(Job { task: tokio::spawn(async move { owner.answer(text, receiver).await }), cancel });
            }
        }
        Ok(())
    }.await;

    // Drop media and cancel physical provider requests before acknowledging
    // teardown. Join and settle instead of aborting tasks that own receipts.
    for stop in [
        stt.as_ref().map(|job| &job.cancel),
        effect.as_ref().map(|job| &job.cancel),
    ]
    .into_iter()
    .flatten()
    {
        stop.send_replace(true);
    }
    drop(media);
    let pair = loop {
        match supervisor.stop(&owner.binding, call_id).await {
            Stop::Unconfirmed => sleep(Duration::from_millis(50)).await,
            closed => break closed,
        }
    };
    let mut cleanup = Ok(());
    if let Some(stt) = stt {
        cleanup = stt
            .task
            .await
            .map_err(|_| "Voice STT receipt was lost.".to_owned())
            .and_then(|result| result.map(|_| ()));
    }
    if let Some(reply) = effect {
        match reply.task.await {
            Ok(Ok(Some(answer))) => {
                if let Err(error) = owner.stop_round(&answer.round, true).await {
                    cleanup = Err(error);
                }
            }
            Ok(Ok(None)) => {}
            Ok(Err(error)) => cleanup = Err(error),
            Err(_) => cleanup = Err("Voice response receipt was lost.".into()),
        }
    }
    if let Some(speech) = speech
        && let Err(error) = owner.stop_round(&speech.round, true).await
    {
        cleanup = Err(error);
    }
    let state = if result.is_err() || cleanup.is_err() {
        Terminal::Error
    } else if matches!(pair, Stop::Closed | Stop::Inactive) {
        Terminal::Cancelled
    } else {
        Terminal::Error
    };
    let finalization = session
        .finish(state, None)
        .await
        .map_err(|error| owner.env.settings.diagnostic(&error));
    result.and(cleanup).and(finalization)
}

fn handle_capture<A: SessionAuthority + Send + Sync + 'static>(
    event: CaptureEvent,
    media: &MediaEndpoint,
    epoch: &mut Option<CaptureEpoch>,
    barge_in: &mut BargeIn,
    paused: &mut bool,
    stt: &mut Option<Job<String>>,
    stt_epoch: &mut Option<CaptureEpoch>,
    owner: &Arc<Effects<A>>,
) -> Result<(), String> {
    match event {
        CaptureEvent::Started => {
            *epoch = barge_in.started();
            *paused = true;
            media
                .set_paused(media.generation(), true)
                .map_err(|error| format!("Voice pause: {error:?}"))?;
        }
        CaptureEvent::Completed(utterance) => {
            if let Some(done) = epoch.take() {
                if stt.is_none() {
                    *stt_epoch = Some(done);
                    let (cancel, receiver) = watch::channel(false);
                    let owner = owner.clone();
                    *stt = Some(Job {
                        task: tokio::spawn(
                            async move { owner.transcribe(utterance, receiver).await },
                        ),
                        cancel,
                    });
                } else {
                    // This batch profile deliberately does not buffer a
                    // second unbounded capture behind a physical STT slot.
                    barge_in.transcribed(done, None);
                    *paused = false;
                    media
                        .set_paused(media.generation(), false)
                        .map_err(|error| format!("Voice resume: {error:?}"))?;
                }
            }
        }
        CaptureEvent::TooLong => {
            if let Some(done) = epoch.take() {
                barge_in.transcribed(done, None);
            }
            *paused = false;
            media
                .set_paused(media.generation(), false)
                .map_err(|error| format!("Voice resume: {error:?}"))?;
        }
    }
    Ok(())
}
