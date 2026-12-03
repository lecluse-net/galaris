//! Voice activity for the exact 16 kHz Silero 6.2.0 weights shipped with
//! pysilero-vad 3.4.0. This implements that fixed graph, not a GGML runtime.

use std::sync::{Arc, LazyLock};

use ring::digest::{SHA256, digest};

use crate::rtc_pcm::FRAME_SAMPLES;

pub const MODEL_NAME: &str = "ggml-silero-v6.2.0.bin";
const MODEL_BYTES: usize = 885_098;
const MODEL_DIGEST: [u8; 32] = [
    0x2a, 0xa2, 0x69, 0xb7, 0x85, 0xee, 0xb5, 0x3a, 0x82, 0x98, 0x3a, 0x20, 0x50, 0x1d, 0xdf, 0x7c,
    0x1d, 0x9c, 0x48, 0xe3, 0x3a, 0xb6, 0x3a, 0x41, 0x39, 0x1a, 0xc6, 0xc9, 0xf7, 0xfb, 0x69, 0x87,
];

const WINDOW: usize = 512;
const BINS: usize = 129;
const SPECTRAL_FRAMES: usize = 4;
const UNIT: usize = 128;
const SPECTRAL_PAD: usize = 64;
const TRANSFORM: usize = 256;

static EMBEDDED_MODEL: LazyLock<Result<Arc<Model>, InvalidModel>> = LazyLock::new(|| {
    Model::from_ggml(include_bytes!("assets/ggml-silero-v6.2.0.bin")).map(Arc::new)
});

/// Check the shipped asset once and share only its weights, not call state.
pub fn embedded_model() -> Result<Arc<Model>, InvalidModel> {
    (*EMBEDDED_MODEL).clone()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidModel;

impl std::fmt::Display for InvalidModel {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("Silero Voice activity model does not match the approved artifact")
    }
}

impl std::error::Error for InvalidModel {}

/// Immutable weights can be shared by every call. Audio and recurrent state
/// never belong to this object, or to the filesystem.
pub struct Model {
    encoder: [Conv; 4],
    input_to_gates: Box<[f32]>,
    hidden_to_gates: Box<[f32]>,
    input_bias: Box<[f32]>,
    hidden_bias: Box<[f32]>,
    output: Box<[f32]>,
    output_bias: f32,
    stft: Box<[f32]>,
}

impl Model {
    pub fn from_ggml(bytes: &[u8]) -> Result<Self, InvalidModel> {
        if bytes.len() != MODEL_BYTES || digest(&SHA256, bytes).as_ref() != MODEL_DIGEST {
            return Err(InvalidModel);
        }
        let mut reader = Weights(bytes);
        if reader.take(8)? != b"lmgg\x0a\0\0\0" || reader.take(10)? != b"silero-16k" {
            return Err(InvalidModel);
        }
        for expected in [6, 2, 0, 512, 64, 4, 129, 128, 3, 128, 64, 3, 64, 64, 3, 64, 128, 3, 128, 128, 128, 1] {
            if reader.u32()? != expected {
                return Err(InvalidModel);
            }
        }
        let encoder = [
            Conv::load(&mut reader, 0, BINS, 128, 1)?,
            Conv::load(&mut reader, 1, 128, 64, 2)?,
            Conv::load(&mut reader, 2, 64, 64, 2)?,
            Conv::load(&mut reader, 3, 64, UNIT, 1)?,
        ];
        let result = Self {
            encoder,
            input_to_gates: reader.tensor("_model.decoder.rnn.weight_ih", &[UNIT, 4 * UNIT], false)?,
            hidden_to_gates: reader.tensor("_model.decoder.rnn.weight_hh", &[UNIT, 4 * UNIT], false)?,
            input_bias: reader.tensor("_model.decoder.rnn.bias_ih", &[4 * UNIT], false)?,
            hidden_bias: reader.tensor("_model.decoder.rnn.bias_hh", &[4 * UNIT], false)?,
            output: reader.tensor("_model.decoder.decoder.2.weight", &[UNIT], true)?,
            output_bias: reader.tensor("_model.decoder.decoder.2.bias", &[], false)?[0],
            stft: reader.tensor("_model.stft.forward_basis_buffer", &[TRANSFORM, 1, 2 * BINS], true)?,
        };
        if !reader.0.is_empty() {
            return Err(InvalidModel);
        }
        Ok(result)
    }

    fn predict(&self, signal: &[f32; WINDOW], state: &mut Recurrent) -> f32 {
        let extended: [f32; WINDOW + 2 * SPECTRAL_PAD] = std::array::from_fn(|position| {
            let i = position as isize - SPECTRAL_PAD as isize;
            let index = if i < 0 {
                (-i) as usize
            } else if (i as usize) >= WINDOW {
                2 * WINDOW - 2 - i as usize
            } else {
                i as usize
            };
            signal[index]
        });
        let mut spectrum = [0.0; SPECTRAL_FRAMES * BINS];
        for (frame, magnitudes) in spectrum.chunks_exact_mut(BINS).enumerate() {
            let start = frame * UNIT;
            let samples = &extended[start..start + TRANSFORM];
            for (bin, magnitude) in magnitudes.iter_mut().enumerate() {
                let real = at(&self.stft, TRANSFORM, bin);
                let imag = at(&self.stft, TRANSFORM, BINS + bin);
                let a = inner(real, samples);
                let b = inner(imag, samples);
                *magnitude = (a * a + b * b).sqrt();
            }
        }
        let mut work = [0.0; SPECTRAL_FRAMES * BINS];
        let mut frames = SPECTRAL_FRAMES;
        for conv in &self.encoder {
            frames = conv.encode(&spectrum, frames, &mut work);
            std::mem::swap(&mut spectrum, &mut work);
        }
        let mut gates = [0.0; 4 * UNIT];
        for (row, gate) in gates.iter_mut().enumerate() {
            let value = self.input_bias[row] + inner(at(&self.input_to_gates, UNIT, row), &spectrum[..UNIT]);
            let context = self.hidden_bias[row] + inner(at(&self.hidden_to_gates, UNIT, row), &state.hidden);
            *gate = value + context;
        }
        for i in 0..UNIT {
            let input = logistic(gates[i]);
            let forget = logistic(gates[UNIT + i]);
            let candidate = gates[2 * UNIT + i].tanh();
            let output = logistic(gates[3 * UNIT + i]);
            let cell = forget * state.cell[i] + input * candidate;
            state.cell[i] = cell;
            state.hidden[i] = output * cell.tanh();
        }
        let rectified: [f32; UNIT] = std::array::from_fn(|i| state.hidden[i].max(0.0));
        logistic(self.output_bias + inner(&self.output, &rectified))
    }
}

fn logistic(value: f32) -> f32 { 1.0 / (1.0 + (-value).exp()) }

fn at(values: &[f32], size: usize, row: usize) -> &[f32] {
    &values[row * size..(row + 1) * size]
}

fn inner(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

struct Weights<'a>(&'a [u8]);

impl<'a> Weights<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], InvalidModel> {
        let (prefix, rest) = self.0.split_at_checked(n).ok_or(InvalidModel)?;
        self.0 = rest;
        Ok(prefix)
    }

    fn u32(&mut self) -> Result<u32, InvalidModel> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().map_err(|_| InvalidModel)?))
    }

    fn tensor(&mut self, name: &str, dimensions: &[usize], half: bool) -> Result<Box<[f32]>, InvalidModel> {
        if self.u32()? as usize != dimensions.len()
            || self.u32()? as usize != name.len()
            || self.u32()? != u32::from(half)
        {
            return Err(InvalidModel);
        }
        for &dimension in dimensions {
            if self.u32()? as usize != dimension {
                return Err(InvalidModel);
            }
        }
        if self.take(name.len())? != name.as_bytes() {
            return Err(InvalidModel);
        }
        let size = dimensions.iter().product::<usize>();
        let values = if half {
            self.take(2 * size)?.chunks_exact(2)
                .map(|w| decode_half(u16::from_le_bytes([w[0], w[1]]))).collect::<Box<[f32]>>()
        } else {
            self.take(4 * size)?.chunks_exact(4)
                .map(|w| f32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect::<Box<[f32]>>()
        };
        if values.iter().any(|weight| !weight.is_finite()) {
            return Err(InvalidModel);
        }
        Ok(values)
    }
}

fn decode_half(bits: u16) -> f32 {
    let sign = (u32::from(bits) & 0x8000) << 16;
    let fraction = u32::from(bits & 0x03ff);
    match (bits >> 10) & 31 {
        0 => f32::from_bits(sign | ((fraction as f32 * (1.0 / 16_777_216.0)).to_bits())),
        31 => f32::from_bits(sign | 0x7f80_0000 | (fraction << 13)),
        exponent => f32::from_bits(sign | ((u32::from(exponent) + 112) << 23) | (fraction << 13)),
    }
}

struct Conv {
    weight: Box<[f32]>,
    bias: Box<[f32]>,
    inputs: usize,
    stride: usize,
}

impl Conv {
    fn load(reader: &mut Weights<'_>, n: usize, inputs: usize, outputs: usize, stride: usize) -> Result<Self, InvalidModel> {
        let name = format!("_model.encoder.{n}.reparam_conv");
        Ok(Self {
            weight: reader.tensor(&format!("{name}.weight"), &[3, inputs, outputs], true)?,
            bias: reader.tensor(&format!("{name}.bias"), &[outputs], false)?,
            inputs,
            stride,
        })
    }

    fn encode(&self, signal: &[f32], frames: usize, output: &mut [f32]) -> usize {
        let times = frames.div_ceil(self.stride);
        for t in 0..times {
            let center = t * self.stride;
            for (out, &bias) in self.bias.iter().enumerate() {
                let filter = at(&self.weight, 3 * self.inputs, out);
                let mut activation = 0.0;
                for (i, tap) in filter.chunks_exact(3).enumerate() {
                    if center > 0 {
                        activation += tap[0] * signal[(center - 1) * self.inputs + i];
                    }
                    activation += tap[1] * signal[center * self.inputs + i];
                    if center + 1 < frames {
                        activation += tap[2] * signal[(center + 1) * self.inputs + i];
                    }
                }
                output[t * self.bias.len() + out] = (activation + bias).max(0.0);
            }
        }
        times
    }
}

struct Recurrent {
    hidden: [f32; UNIT],
    cell: [f32; UNIT],
}

impl Default for Recurrent {
    fn default() -> Self {
        Self { hidden: [0.0; UNIT], cell: [0.0; UNIT] }
    }
}

// The integer-rate decimator uses the same fixed 48k→16k defaults as the
// original resampler: normalized Kaiser-windowed sinc, then quantize to S16.
const TAPS: usize = 100;
const LEFT: i64 = 49;
const RIGHT: u64 = 50;

fn bessel_i0(x: f64) -> f64 {
    let mut term = 1.0;
    let mut total = 1.0;
    for k in 1..=24 {
        let ratio = x / (2 * k) as f64;
        term *= ratio * ratio;
        total += term;
    }
    total
}

static FILTER: LazyLock<[i64; TAPS]> = LazyLock::new(|| {
    let coefficients: [f64; TAPS] = std::array::from_fn(|i| {
        let offset = i as f64 - LEFT as f64;
        let radians = std::f64::consts::PI * offset * (0.97 / 3.0);
        let sinc = if i == LEFT as usize { 1.0 } else { radians.sin() / radians };
        let position = offset / (TAPS as f64 / 2.0);
        sinc * bessel_i0(9.0 * (1.0 - position * position).max(0.0).sqrt())
    });
    let normalization = coefficients.iter().sum::<f64>();
    coefficients.map(|weight| (weight * 32768.0 / normalization).round_ties_even() as i64)
});

struct Downsample {
    ring: [i16; TAPS],
    count: u64,
}

impl Default for Downsample {
    fn default() -> Self { Self { ring: [0; TAPS], count: 0 } }
}

impl Downsample {
    fn sample(&mut self, value: i16) -> Option<i16> {
        let right = self.count;
        self.ring[(right % TAPS as u64) as usize] = value;
        self.count += 1;
        let center = right.checked_sub(RIGHT)?;
        if !center.is_multiple_of(3) {
            return None;
        }
        let first = center as i64 - LEFT;
        let levels = FILTER.iter().enumerate().map(|(tap, coefficient)| {
            let index = ((first + tap as i64).unsigned_abs() % TAPS as u64) as usize;
            i64::from(self.ring[index]) * coefficient
        }).sum::<i64>();
        Some(((levels + 16_384) >> 15).clamp(i16::MIN.into(), i16::MAX.into()) as i16)
    }
}

/// Classifier state is exclusive to a continuous incoming PCM stream.
pub struct Detector {
    model: Arc<Model>,
    resampler: Downsample,
    recurrent: Recurrent,
    window: [f32; WINDOW],
    filled: usize,
    probability: f32,
}

impl Detector {
    pub fn new(model: Arc<Model>) -> Self {
        Self { model, resampler: Downsample::default(), recurrent: Recurrent::default(),
               window: [0.0; WINDOW], filled: 0, probability: 0.0 }
    }

    /// Reset only on a real discontinuity (or a new call), not between turns.
    pub fn reset(&mut self) {
        *self = Self::new(self.model.clone());
    }

    fn push(&mut self, pcm: &[i16]) {
        for &sample in pcm {
            if let Some(sample) = self.resampler.sample(sample) {
                self.window[self.filled] = f32::from(sample) / 32768.0;
                self.filled += 1;
                if self.filled == WINDOW {
                    self.probability = self.model.predict(&self.window, &mut self.recurrent);
                    self.filled = 0;
                }
            }
        }
    }

    /// Classify one canonical 20 ms Voice frame. Between model windows, keep
    /// the latest 32 ms inference just as the current Voice owner does.
    pub fn classify(&mut self, pcm: &[i16; FRAME_SAMPLES]) -> bool {
        self.push(pcm);
        self.probability >= 0.5
    }
}

#[cfg(test)]
#[path = "silero_vad_tests.rs"]
mod tests;
