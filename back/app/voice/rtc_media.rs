//! Encoded media boundary for a single browser call. A codec and the turn engine
//! will meet on the other side of this port; neither belongs in the RTC driver.

use bytes::Bytes;
use tokio::sync::{mpsc, watch};

const QUEUE_FRAMES: usize = 12;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MediaState {
    Connecting,
    Connected,
    Receiving,
    Ended,
}

#[derive(Debug, Eq, PartialEq)]
pub enum MediaError {
    InvalidOpusFrame,
    StaleGeneration,
    Closed,
}

pub struct IncomingOpus {
    /// RTP's 48 kHz media clock, independent of the Opus coding mode.
    pub timestamp: u32,
    pub sequence: u16,
    pub marker: bool,
    pub payload: Bytes,
}

pub struct OutgoingOpus {
    pub(super) generation: u64,
    pub(super) duration_48khz: u16,
    pub(super) marker: bool,
    pub(super) terminal: bool,
    pub(super) payload: Bytes,
}

impl OutgoingOpus {
    /// Packet duration is supplied by the eventual codec, not inferred from
    /// arrival time. Only complete Opus payloads belong on this port.
    pub fn new(
        generation: u64,
        duration_48khz: u16,
        marker: bool,
        payload: Bytes,
    ) -> Result<Self, MediaError> {
        if !(120..=5_760).contains(&duration_48khz)
            || !duration_48khz.is_multiple_of(120)
            || payload.is_empty()
            || payload.len() > 4_096
        {
            return Err(MediaError::InvalidOpusFrame);
        }
        Ok(Self {
            generation,
            duration_48khz,
            marker,
            terminal: false,
            payload,
        })
    }

    /// Marks the final packet for this playback generation. This marker is
    /// local to the queue and is not the RTP talk-spurt marker.
    pub fn last_in_generation(mut self) -> Self {
        self.terminal = true;
        self
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Playback {
    pub generation: u64,
    pub paused: bool,
}

/// One owner, one attempt. Dropping this endpoint ends the peer. Neither the
/// receiver nor the sender can be inherited or reattached to a successor.
pub struct MediaEndpoint {
    incoming: mpsc::Receiver<IncomingOpus>,
    outgoing: mpsc::Sender<OutgoingOpus>,
    playback: watch::Sender<Playback>,
    state: watch::Receiver<MediaState>,
    flushed: watch::Receiver<Option<u64>>,
}

impl MediaEndpoint {
    pub fn state(&self) -> MediaState {
        *self.state.borrow()
    }

    pub fn subscribe(&self) -> watch::Receiver<MediaState> {
        self.state.clone()
    }

    pub fn generation(&self) -> u64 {
        self.playback.borrow().generation
    }

    /// True only when the exact terminal packet of the current generation
    /// has been written to a local socket. This proves neither client receipt
    /// nor client playback. A previous generation cannot satisfy this check.
    pub fn playback_receipt(&self, generation: u64) -> bool {
        generation == self.generation() && *self.flushed.borrow() == Some(generation)
    }

    /// Advance the fence before routing a new response. Queued packets not
    /// handed to RTC are discarded even if the old producer was late. Bytes
    /// already dispatched to the network cannot be recalled.
    pub fn interrupt(&self) -> Result<u64, MediaError> {
        let mut next = None;
        self.playback.send_if_modified(|playback| {
            next = playback.generation.checked_add(1);
            if let Some(next) = next {
                playback.generation = next;
                true
            } else {
                false
            }
        });
        next.ok_or(MediaError::Closed)
    }

    pub fn set_paused(&self, generation: u64, paused: bool) -> Result<(), MediaError> {
        let mut admitted = false;
        self.playback.send_if_modified(|playback| {
            admitted = playback.generation == generation;
            if admitted && playback.paused != paused {
                playback.paused = paused;
                true
            } else {
                false
            }
        });
        admitted.then_some(()).ok_or(MediaError::StaleGeneration)
    }

    pub async fn receive(&mut self) -> Option<IncomingOpus> {
        self.incoming.recv().await
    }

    pub async fn send(&self, packet: OutgoingOpus) -> Result<(), MediaError> {
        if packet.generation != self.generation() {
            return Err(MediaError::StaleGeneration);
        }
        self.outgoing
            .send(packet)
            .await
            .map_err(|_| MediaError::Closed)
    }
}

pub(super) struct MediaChannels {
    pub incoming: mpsc::Sender<IncomingOpus>,
    pub outgoing: mpsc::Receiver<OutgoingOpus>,
    pub playback: watch::Receiver<Playback>,
    pub state: watch::Sender<MediaState>,
    pub flushed: watch::Sender<Option<u64>>,
}

pub(super) fn channel() -> (MediaEndpoint, MediaChannels) {
    let (incoming, application_input) = mpsc::channel(QUEUE_FRAMES);
    let (application_output, outgoing) = mpsc::channel(QUEUE_FRAMES);
    let (application_playback, playback) = watch::channel(Playback::default());
    let (state, application_state) = watch::channel(MediaState::Connecting);
    let (flushed, application_flushed) = watch::channel(None);
    (
        MediaEndpoint {
            incoming: application_input,
            outgoing: application_output,
            playback: application_playback,
            state: application_state,
            flushed: application_flushed,
        },
        MediaChannels {
            incoming,
            outgoing,
            playback,
            state,
            flushed,
        },
    )
}
