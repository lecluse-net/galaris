//! Duplex PCM for a browser call. The provider owns semantic VAD and fences
//! late deltas. Only the local speaker clock can say how much audio was played.
use super::transport::Audio;
use crate::{
    app::voice::{
        browser::Pipeline,
        realtime::{Error, Event, Outcome, SAMPLE_RATE, TextChannel},
    },
    bridge::openai::realtime::{Receiver, Sender, Session},
};
use std::collections::VecDeque;
use tokio::sync::mpsc;

pub(super) mod pipeline;

#[cfg(test)]
mod tests;

const FRAME: usize = SAMPLE_RATE as usize / 50;
const MAX_PENDING: usize = 4_000 * FRAME;
const MAX_ITEMS: usize = 32;

struct Item {
    id: String,
    samples: VecDeque<i16>,
    submitted: u64,
    complete: bool,
}

impl Item {
    fn ready(&self) -> bool {
        self.samples.len() >= FRAME || (self.complete && !self.samples.is_empty())
    }
    fn frame(&mut self) -> Vec<i16> {
        let count = self.samples.len().min(FRAME);
        let mut frame = Vec::with_capacity(FRAME);
        frame.extend(self.samples.drain(..count));
        self.submitted += count as u64;
        frame.resize(FRAME, 0);
        frame
    }
    fn heard_ms(&self, dropped: usize) -> u32 {
        // A padded final frame counts towards the speaker queue, but its
        // silence never extends the original provider item.
        let played = self
            .submitted
            .div_ceil(FRAME as u64)
            .saturating_sub(dropped as u64);
        let samples = self.submitted.min(played * FRAME as u64);
        (samples / (SAMPLE_RATE as u64 / 1000)).min(u32::MAX as u64) as u32
    }
}

#[derive(Default)]
struct Playback(VecDeque<Item>);

impl Playback {
    fn append(&mut self, id: String, pcm: &[u8]) -> Result<(), Error> {
        if pcm.is_empty() {
            return Ok(());
        }
        if !pcm.len().is_multiple_of(2) {
            return Err(Error::Protocol);
        }
        if self.0.iter().map(|item| item.samples.len()).sum::<usize>() + pcm.len() / 2 > MAX_PENDING
        {
            return Err(Error::Unavailable);
        }
        if self
            .0
            .back()
            .is_none_or(|item| item.complete || item.id != id)
        {
            if self.0.len() >= MAX_ITEMS {
                return Err(Error::Unavailable);
            }
            self.finish();
            self.0.push_back(Item {
                id,
                samples: VecDeque::new(),
                submitted: 0,
                complete: false,
            });
        }
        let item = self.0.back_mut().ok_or(Error::Protocol)?;
        item.samples.extend(
            pcm.chunks_exact(2)
                .map(|p| i16::from_le_bytes([p[0], p[1]])),
        );
        Ok(())
    }

    fn finish(&mut self) {
        if let Some(item) = self.0.back_mut() {
            item.complete = true;
        }
    }

    fn interrupt(
        &mut self,
        dropped: usize,
        truncate: &mpsc::Sender<(String, u32)>,
    ) -> Result<(), Error> {
        // Only one item occupies the transport at a time. Later items were
        // generated ahead of playback and have not yet been heard at all.
        for item in self.0.drain(..) {
            if item.complete && item.samples.is_empty() && dropped == 0 {
                continue;
            }
            let heard = item.heard_ms(dropped);
            truncate
                .try_send((item.id, heard))
                .map_err(|_| Error::Unavailable)?;
        }
        Ok(())
    }
}

async fn write(
    writer: &mut Sender,
    mut input: mpsc::Receiver<Vec<i16>>,
    mut truncate: mpsc::Receiver<(String, u32)>,
    mut speech: mpsc::Receiver<String>,
) -> Result<(), Error> {
    let mut pcm = [0u8; FRAME * 2];
    loop {
        tokio::select! {
            biased;
            next=truncate.recv()=>{
                let Some((id,ms))=next else{return Ok(());};
                writer.truncate(&id,ms).await?;
            }
            Some(text)=speech.recv()=>writer.read_aloud(text).await?,
            next=input.recv()=>{
                let Some(frame)=next else{return Ok(());};
                if frame.len()!=FRAME{return Err(Error::Protocol);}
                for (bytes,sample) in pcm.chunks_exact_mut(2).zip(frame){
                    bytes.copy_from_slice(&sample.to_le_bytes());
                }
                writer.send_audio(&pcm).await?;
            }
        }
    }
}

enum Transcript {
    Input(String, String),
    Greeting(String),
    Interrupted,
}

// Keep the microphone and speaker independent of admission and worker latency.
async fn converse(
    ctx: Option<Pipeline>,
    mut rx: mpsc::Receiver<Transcript>,
    speech: mpsc::Sender<String>,
) -> Result<(), Error> {
    let Some(ctx) = ctx else {
        while rx.recv().await.is_some() {}
        return Ok(());
    };
    let mut seen = std::collections::HashSet::new();
    let mut pending = None;
    loop {
        tokio::select! {
            biased;
            next = rx.recv() => match next {
                None => return Ok(()),
                Some(Transcript::Interrupted) => pending = None,
                Some(Transcript::Greeting(text)) => ctx.greet(&text).await.map_err(|_|Error::Configuration)?,
                Some(Transcript::Input(item, text)) => {
                    if seen.len() >= 4096 { return Err(Error::Protocol); }
                    if text.trim().is_empty() || !seen.insert(item) { continue; }
                    let input = pipeline::submit(&ctx, uuid::Uuid::new_v4(), text).await?;
                    pending = Some(Box::pin(pipeline::response(&ctx, input)));
                }
            },
            result = async { pending.as_mut().unwrap().await }, if pending.is_some() => {
                pending = None;
                let text = result?;
                if !text.is_empty() {
                    ctx.authorize().await.map_err(|_|Error::Configuration)?.commit().await.map_err(|_|Error::Unavailable)?;
                    speech.send(text).await.map_err(|_|Error::Closed)?;
                }
            }
        }
    }
}

async fn play(
    audio: &mut Audio,
    reader: &mut Receiver,
    truncate: mpsc::Sender<(String, u32)>,
    messages: mpsc::Sender<Transcript>,
) -> Result<(), Error> {
    let mut greeting = true;
    let mut transcript = String::new();
    let mut queue = Playback::default();
    let speaker = audio.outgoing.clone();
    loop {
        let ready = queue.0.front().is_some_and(Item::ready);
        let waiting = queue
            .0
            .front()
            .is_some_and(|item| item.complete && item.samples.is_empty());
        tokio::select! {
            _=speaker.closed()=>return Ok(()),
            _=audio.drained(),if waiting=>{queue.0.pop_front();}
            permit=speaker.reserve(),if ready=>{
                let Ok(permit)=permit else{return Ok(());};
                permit.send(queue.0.front_mut().ok_or(Error::Protocol)?.frame());
            }
            event=reader.receive()=>match event?{
                Event::Audio{item,pcm,..}=>queue.append(item,&pcm)?,
                Event::SpeechStarted | Event::Finished{outcome:Outcome::Interrupted,..}=>{
                    greeting = false;
                    messages.try_send(Transcript::Interrupted).map_err(|_|Error::Unavailable)?;
                    transcript.clear();
                    queue.interrupt(audio.clear(),&truncate)?;
                }
                Event::InputTranscript{item,text}=>{
                    messages.try_send(Transcript::Input(item,text)).map_err(|_|Error::Unavailable)?;
                }
                Event::Text{channel:TextChannel::AudioTranscript,text,..} if greeting=>{
                    if transcript.len() + text.len() > 65536 { return Err(Error::Protocol); }
                    transcript.push_str(&text);
                }
                Event::Finished{outcome:Outcome::Completed,..}=>{
                    greeting = false;
                    queue.finish();
                    if !transcript.is_empty() {
                        messages.try_send(Transcript::Greeting(std::mem::take(&mut transcript)))
                            .map_err(|_|Error::Unavailable)?;
                    }
                }
                Event::Finished{outcome:Outcome::Failed,..}|Event::Error=>return Err(Error::Unavailable),
                Event::ToolCall{..}=>return Err(Error::Protocol),
                Event::Ready|Event::ResponseStarted{..}|Event::OutputItem{..}|Event::InputCommitted{..}|Event::Text{..}=>{}
            }
        }
    }
}

pub(super) async fn run(
    mut audio: Audio,
    mut session: Session,
    ctx: Option<Pipeline>,
) -> Result<(), Error> {
    let (speech, replies) = mpsc::channel(1);
    let (messages, rx) = mpsc::channel(MAX_ITEMS);
    let (reader, writer) = session.duplex();
    let (truncate, commands) = mpsc::channel(MAX_ITEMS);
    let input = std::mem::replace(&mut audio.incoming, mpsc::channel(1).1);
    // Dropping either future stops the other half. No detached task can keep
    // sending microphone frames after the call or its authorization ends.
    let result = tokio::select! {
        result=write(writer,input,commands,replies)=>result,
        result=play(&mut audio,reader,truncate,messages)=>result,
        result=converse(ctx,rx,speech)=>result,
    };
    audio.clear();
    let _ = session.close().await;
    result
}
