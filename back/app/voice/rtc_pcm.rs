//! The browser's raw RTP Opus payloads and Voice's 48 kHz mono PCM are
//! different contracts. No WAV/Ogg container goes through the RTC pair.

use opus_pure::{Application, MAX_PACKET_BYTES, MAX_PACKET_SAMPLES, OpusDecoder, OpusEncoder};

pub const SAMPLE_RATE: usize = 48_000;
pub const FRAME_SAMPLES: usize = SAMPLE_RATE / 50;
pub const MAX_INPUT_SAMPLES: usize = SAMPLE_RATE * 20;
pub type Frame = [i16; FRAME_SAMPLES];

#[derive(Debug)]
pub enum Error {
    Codec(opus_pure::Error),
    InvalidInput,
}

impl From<opus_pure::Error> for Error {
    fn from(error: opus_pure::Error) -> Self {
        Self::Codec(error)
    }
}

pub struct Capture {
    decoder: OpusDecoder,
    decoded: Box<[i16; MAX_PACKET_SAMPLES]>,
    frame: Frame,
    len: usize,
    next: Option<(u16, u32)>,
}

impl Capture {
    pub fn new() -> Result<Self, Error> {
        Ok(Self {
            decoder: OpusDecoder::new(SAMPLE_RATE as i32, 1)?,
            decoded: Box::new([0; MAX_PACKET_SAMPLES]),
            frame: [0; FRAME_SAMPLES],
            len: 0,
            next: None,
        })
    }

    /// Decode negotiated Opus (mono or stereo) as mono. Already superseded
    /// sequence numbers do not add more samples. Expose discontinuities to
    /// the turn owner rather than treating missing RTP as voiced PCM or
    /// letting a stale partial frame join the successor.
    pub fn packet(
        &mut self,
        sequence: u16,
        timestamp: u32,
        payload: &[u8],
        frames: &mut Vec<Frame>,
    ) -> Result<bool, Error> {
        if payload.is_empty() || payload.len() > 4_096 {
            return Err(Error::InvalidInput);
        }
        let mut discontinuity = false;
        if let Some((next_sequence, next_timestamp)) = self.next {
            if (sequence.wrapping_sub(next_sequence) as i16) < 0 {
                return Ok(false);
            }
            if sequence != next_sequence || timestamp != next_timestamp {
                self.len = 0;
                self.decoder.reset_state()?;
                discontinuity = true;
            }
        }
        let length =
            self.decoder
                .decode_s16(payload, MAX_PACKET_SAMPLES, self.decoded.as_mut_slice())?;
        if length == 0 || length > MAX_PACKET_SAMPLES {
            return Err(Error::InvalidInput);
        }
        self.next = Some((
            sequence.wrapping_add(1),
            timestamp.wrapping_add(length as u32),
        ));
        for &sample in &self.decoded[..length] {
            self.frame[self.len] = sample;
            self.len += 1;
            if self.len == FRAME_SAMPLES {
                frames.push(self.frame);
                self.len = 0;
            }
        }
        Ok(discontinuity)
    }
}

pub struct Playback {
    encoder: OpusEncoder,
    packet: Box<[u8; MAX_PACKET_BYTES]>,
}

impl Playback {
    /// Encoder state belongs to one response generation. A fresh generation
    /// never receives a predictor or partial frame from the previous voice.
    pub fn new() -> Result<Self, Error> {
        let mut encoder = OpusEncoder::new(SAMPLE_RATE as i32, 1, Application::Voip)?;
        encoder.bitrate_bps = 32_000;
        Ok(Self {
            encoder,
            packet: Box::new([0; MAX_PACKET_BYTES]),
        })
    }

    pub fn packet(&mut self, frame: &Frame) -> Result<&[u8], Error> {
        let len = self
            .encoder
            .encode_s16(frame, FRAME_SAMPLES, self.packet.as_mut_slice())?;
        Ok(&self.packet[..len])
    }
}

/// Default Voice transcription WAV, bounded to the existing 20-second
/// capture. Callers must never persist the returned samples in a journal.
pub fn wav(samples: &[i16]) -> Result<Vec<u8>, Error> {
    if samples.is_empty() || samples.len() > MAX_INPUT_SAMPLES {
        return Err(Error::InvalidInput);
    }
    let len = (samples.len() * 2) as u32;
    let mut wav = Vec::with_capacity(len as usize + 44);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(len + 36).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend_from_slice(&(SAMPLE_RATE as u32).to_le_bytes());
    wav.extend_from_slice(&((SAMPLE_RATE * 2) as u32).to_le_bytes());
    wav.extend_from_slice(b"\x02\0\x10\0data");
    wav.extend_from_slice(&len.to_le_bytes());
    wav.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
    Ok(wav)
}

/// One complete body of raw 24 kHz signed 16-bit little-endian mono speech.
/// Match the existing Voice resampler's signed midpoint and final sample,
/// then pad only the last outgoing 20 ms frame.
pub fn speech_frames(
    raw: &[u8],
    maximum: usize,
) -> Result<impl Iterator<Item = Frame> + '_, Error> {
    if raw.is_empty() || raw.len() > maximum || !raw.len().is_multiple_of(2) {
        return Err(Error::InvalidInput);
    }
    let mut bytes = raw.chunks_exact(2);
    let mut sample = bytes
        .next()
        .map(|value| i16::from_le_bytes([value[0], value[1]]));
    Ok(std::iter::from_fn(move || {
        sample?;
        let mut frame = [0; FRAME_SAMPLES];
        for packet in frame.chunks_exact_mut(2) {
            let Some(left) = sample else { break };
            sample = bytes
                .next()
                .map(|value| i16::from_le_bytes([value[0], value[1]]));
            let right = sample.unwrap_or(left);
            packet[0] = left;
            packet[1] = ((i32::from(left) + i32::from(right)) / 2) as i16;
        }
        Some(frame)
    }))
}

#[cfg(test)]
#[path = "rtc_pcm_tests.rs"]
mod tests;
