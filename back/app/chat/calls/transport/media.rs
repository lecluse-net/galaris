use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use opus_rs::{Application, OpusDecoder, OpusEncoder};
use rtc::{
    media::Sample,
    media_stream::MediaStreamTrack,
    rtp_transceiver::rtp_sender::{
        RTCRtpCodec, RTCRtpCodingParameters, RTCRtpEncodingParameters, RtpCodecKind,
    },
};
use tokio::{
    sync::{Notify, mpsc},
    task::spawn_blocking,
    time::{MissedTickBehavior, interval},
};
use uuid::Uuid;
use webrtc::media_stream::{
    track_local::static_sample::TrackLocalStaticSample,
    track_remote::{TrackRemote, TrackRemoteEvent},
};

use super::Error;

const FRAME: usize = 480;
const RATE: i32 = 24_000;
const PERIOD: Duration = Duration::from_millis(20);

pub(crate) struct Audio {
    pub incoming: mpsc::Receiver<Vec<i16>>,
    pub outgoing: mpsc::Sender<Vec<i16>>,
    queue: Arc<Queue>,
}

// The speaker clock consumes frames synchronously. The voice bridge can
// discard queued speech on interruption without waiting for another tick.
struct Queue {
    frames: Mutex<mpsc::Receiver<Vec<i16>>>,
    empty: Notify,
}

pub(crate) struct Playback(Arc<Queue>);

impl Playback {
    pub(crate) fn try_recv(&mut self) -> Result<Vec<i16>, mpsc::error::TryRecvError> {
        let mut frames = self.0.frames.lock().unwrap();
        let frame = frames.try_recv();
        if frames.is_empty() {
            self.0.empty.notify_one();
        }
        frame
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.0.frames.lock().unwrap().close();
        self.0.empty.notify_one();
    }
}

impl Audio {
    /// Keep unheard frames in order while checking a possible interruption.
    pub(crate) fn pause(&self, remaining: &mut std::collections::VecDeque<i16>) {
        let mut frames = self.queue.frames.lock().unwrap();
        let mut queued = std::collections::VecDeque::new();
        while let Ok(frame) = frames.try_recv() {
            queued.extend(frame);
        }
        self.queue.empty.notify_one();
        queued.append(remaining);
        *remaining = queued;
    }

    pub(crate) fn clear(&mut self) -> usize {
        let mut frames = self.queue.frames.lock().unwrap();
        let mut count = 0;
        while frames.try_recv().is_ok() {
            count += 1;
        }
        self.queue.empty.notify_one();
        count
    }

    pub(crate) async fn drained(&self) {
        while !self.outgoing.is_closed() && !self.queue.frames.lock().unwrap().is_empty() {
            self.queue.empty.notified().await;
        }
    }
}

pub(super) fn channels(capacity: usize) -> (Audio, Playback, mpsc::Sender<Vec<i16>>) {
    let (incoming_tx, incoming) = mpsc::channel(capacity);
    let (outgoing, frames) = mpsc::channel(capacity);
    let queue = Arc::new(Queue {
        frames: Mutex::new(frames),
        empty: Notify::new(),
    });
    let audio = Audio {
        incoming,
        outgoing,
        queue: queue.clone(),
    };
    (audio, Playback(queue), incoming_tx)
}

#[cfg(test)]
pub(crate) fn pair(capacity: usize) -> (Audio, mpsc::Sender<Vec<i16>>, Playback) {
    let (audio, playback, input) = channels(capacity);
    (audio, input, playback)
}

pub(super) fn local(codec: RTCRtpCodec) -> Result<(Arc<TrackLocalStaticSample>, u32), Error> {
    let ssrc = (Uuid::new_v4().as_u128() as u32).max(1);
    let track = MediaStreamTrack::new(
        Uuid::new_v4().to_string(),
        Uuid::new_v4().to_string(),
        "audio".to_owned(),
        RtpCodecKind::Audio,
        vec![RTCRtpEncodingParameters {
            rtp_coding_parameters: RTCRtpCodingParameters {
                ssrc: Some(ssrc),
                ..Default::default()
            },
            codec,
            ..Default::default()
        }],
    );
    let local =
        TrackLocalStaticSample::new(Instant::now(), track).map_err(|_| Error::Unavailable)?;
    Ok((Arc::new(local), ssrc))
}

pub(super) async fn send(
    track: Arc<TrackLocalStaticSample>,
    ssrc: u32,
    payload_type: u8,
    mut playback: Playback,
) {
    let Ok(Ok(mut encoder)) =
        spawn_blocking(|| OpusEncoder::new(RATE, 1, Application::Voip).map(Box::new)).await
    else {
        return;
    };
    encoder.bitrate_bps = 32000;
    let mut clock = interval(PERIOD);
    clock.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        clock.tick().await;
        let pcm = match playback.try_recv() {
            Ok(pcm) => pcm,
            Err(mpsc::error::TryRecvError::Empty) => vec![0; FRAME],
            Err(mpsc::error::TryRecvError::Disconnected) => return,
        };
        // At most one encode and one decode in flight per call. Keep DSP and
        // codec state construction off the HTTP / WebRTC reactor.
        let Ok((next, Some(data))) = spawn_blocking(move || {
            let mut data = vec![0; 1275];
            let encoded = encoder.encode_i16(&pcm, FRAME, &mut data).ok().map(|len| {
                data.truncate(len);
                data
            });
            (encoder, encoded)
        })
        .await
        else {
            return;
        };
        encoder = next;
        let mut sample = Sample::new(Instant::now());
        sample.data = data.into();
        sample.duration = PERIOD;
        if track
            .write_sample(ssrc, payload_type, &sample, &[])
            .await
            .is_err()
        {
            return;
        }
    }
}

pub(super) async fn receive(
    mut remote: mpsc::Receiver<Arc<dyn TrackRemote>>,
    incoming: mpsc::Sender<Vec<i16>>,
    payload_type: u8,
) {
    let Some(track) = remote.recv().await else {
        return;
    };
    let Ok(Ok(mut decoder)) = spawn_blocking(|| OpusDecoder::new(RATE, 1).map(Box::new)).await
    else {
        return;
    };
    let mut partial = Vec::with_capacity(FRAME);
    let mut previous: Option<u16> = None;
    while let Some(event) = track.poll().await {
        let packet = match event {
            TrackRemoteEvent::OnRtpPacket(packet) => packet,
            TrackRemoteEvent::OnError | TrackRemoteEvent::OnEnded | TrackRemoteEvent::OnEnding => {
                break;
            }
            _ => continue,
        };
        if packet.header.payload_type != payload_type || packet.payload.is_empty() {
            continue;
        }
        let seq = packet.header.sequence_number;
        if previous.is_some_and(|last| seq.wrapping_sub(last) as i16 <= 0) {
            continue;
        }
        previous = Some(seq);
        let Ok((next, samples)) = spawn_blocking(move || {
            // RFC 6716 allows up to 120 ms per packet. Use a single 20 ms
            // concealment frame for a TOC-only silence packet.
            let size = if packet.payload.len() == 1 {
                FRAME
            } else {
                FRAME * 6
            };
            let mut output = vec![0.0; size];
            let len = decoder
                .decode(&packet.payload, size, &mut output)
                .unwrap_or(0);
            output.truncate(len);
            (decoder, output)
        })
        .await
        else {
            return;
        };
        decoder = next;
        for value in samples {
            partial.push((value * 32768.0).round() as i16);
            if partial.len() == FRAME {
                let frame = std::mem::replace(&mut partial, Vec::with_capacity(FRAME));
                // Never block the remote track on a slow voice provider.
                if let Err(mpsc::error::TrySendError::Closed(_)) = incoming.try_send(frame) {
                    return;
                }
            }
        }
    }
}
