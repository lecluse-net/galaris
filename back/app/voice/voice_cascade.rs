//! Batch Voice turn boundaries, independent of the local speech classifier.
//! A positive classifier is provisional: only a nonempty STT result can
//! interrupt a response and advance the playback generation.

use std::collections::VecDeque;

use crate::rtc_pcm::{self, FRAME_SAMPLES, Frame, MAX_INPUT_SAMPLES};

const ONSET: usize = 12; // 240 ms
const TRAILING: usize = 40; // 800 ms
const PRE_ROLL: usize = 40; // 800 ms, including the onset

pub enum CaptureEvent {
    Started,
    Completed(Utterance),
    /// The bounded batch profile cannot lose or partially send a long turn.
    TooLong,
}

pub struct Utterance(Vec<i16>);

impl Utterance {
    pub fn into_wav(self) -> Result<Vec<u8>, rtc_pcm::Error> {
        rtc_pcm::wav(&self.0)
    }
}

#[derive(Default)]
pub struct Segmenter {
    lead_in: VecDeque<Frame>,
    consecutive_voiced: usize,
    trailing: usize,
    active: Option<Vec<i16>>,
    discard_until_silence: bool,
}

impl Segmenter {
    /// The classifier owns its model, resampler, and per-call state. Frame
    /// counts here describe only canonical PCM received from the transport.
    pub fn input(&mut self, frame: Frame, voiced: bool) -> Option<CaptureEvent> {
        self.trailing = if voiced {
            0
        } else {
            (self.trailing + 1).min(TRAILING)
        };
        if self.discard_until_silence {
            if self.trailing >= TRAILING {
                self.discard_until_silence = false;
            }
            return None;
        }
        if self.lead_in.len() == PRE_ROLL {
            self.lead_in.pop_front();
        }
        self.lead_in.push_back(frame);
        if let Some(active) = self.active.as_mut() {
            if active.len() + FRAME_SAMPLES > MAX_INPUT_SAMPLES {
                self.active = None;
                self.lead_in.clear();
                self.consecutive_voiced = 0;
                self.discard_until_silence = self.trailing < TRAILING;
                return Some(CaptureEvent::TooLong);
            }
            active.extend_from_slice(&frame);
            if self.trailing == TRAILING {
                return self.finish();
            }
        } else {
            self.consecutive_voiced = if voiced {
                self.consecutive_voiced + 1
            } else {
                0
            };
            if self.consecutive_voiced == ONSET {
                self.active = Some(self.lead_in.iter().flatten().copied().collect());
                return Some(CaptureEvent::Started);
            }
        }
        None
    }

    fn finish(&mut self) -> Option<CaptureEvent> {
        self.consecutive_voiced = 0;
        self.active
            .take()
            .map(|samples| CaptureEvent::Completed(Utterance(samples)))
    }

    /// Use only when the authenticated media is still alive but the track
    /// stalled. A revoked or closed session drops the capture instead.
    pub fn track_stalled(&mut self) -> Option<CaptureEvent> {
        self.lead_in.clear();
        self.discard_until_silence = false;
        self.trailing = 0;
        self.finish()
    }

    /// A packet loss/reorder break does not own speech and cannot confirm an
    /// interruption. Do not mix disjoint capture epochs or stale pre-roll.
    pub fn discard(&mut self) {
        self.active = None;
        self.lead_in.clear();
        self.consecutive_voiced = 0;
        self.trailing = 0;
        self.discard_until_silence = false;
    }
}

/// Ephemeral identity for a single speech capture/STT. Never persisted or
/// reused as a Conversation lease or a physical inference receipt.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct CaptureEpoch(u64);

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    Superseded,
    Resume,
    Interrupt(String),
}

#[derive(Default)]
pub struct BargeIn {
    last: u64,
    pending: Option<CaptureEpoch>,
}

impl BargeIn {
    /// The playback owner pauses its *current* generation after this check,
    /// never when receiving an arbitrary encoded audio packet.
    pub fn started(&mut self) -> Option<CaptureEpoch> {
        self.last = self.last.checked_add(1)?;
        let epoch = CaptureEpoch(self.last);
        self.pending = Some(epoch);
        Some(epoch)
    }

    /// Failed STT, overlong capture, and an empty decoded transcript resolve
    /// to Resume. An old result cannot restart or interrupt new playback.
    pub fn transcribed(&mut self, epoch: CaptureEpoch, text: Option<&str>) -> Decision {
        if self.pending != Some(epoch) {
            return Decision::Superseded;
        }
        self.pending = None;
        match text.map(str::trim).filter(|text| !text.is_empty()) {
            Some(text) => Decision::Interrupt(text.to_owned()),
            None => Decision::Resume,
        }
    }
}

#[cfg(test)]
#[path = "voice_cascade_tests.rs"]
mod tests;
