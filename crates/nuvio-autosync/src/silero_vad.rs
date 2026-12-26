//! Pure-Rust Silero VAD v5 (16 kHz) matching `SileroVad.kt` layer-for-layer.
//!
//! Embeds the exact 487,238-byte `NSVAD16\0` float16 weight bundle:
//! 64-sample context + 512-sample (32ms) chunk + 64-sample reflect pad ->
//! 256-pt Hann STFT (hop 128, 4 frames, 129 bins) -> 4x Conv1d+ReLU ->
//! 128-unit LSTM (IFGO gate order) -> ReLU -> 1x1 projection + sigmoid.

use std::sync::{Arc, OnceLock};

use rustfft::FftPlanner;
use rustfft::num_complex::Complex;

use crate::types::AutoSyncError;

pub const SILERO_VAD_WEIGHTS_BYTES: &[u8] = include_bytes!("../assets/silero_vad_v5_16k.bin");
pub const SILERO_VAD_MAGIC: &[u8; 8] = b"NSVAD16\0";
pub const SILERO_VAD_TENSOR_COUNT: usize = 14;

pub const SAMPLE_RATE: usize = 16_000;
pub const CHUNK_SAMPLES: usize = 512;
pub const CHUNK_DURATION_US: i64 = (CHUNK_SAMPLES as i64) * 1_000_000 / (SAMPLE_RATE as i64);
const CONTEXT_SAMPLES: usize = 64;
const REFLECT_PAD: usize = 64;
const PADDED_SAMPLES: usize = CONTEXT_SAMPLES + CHUNK_SAMPLES + REFLECT_PAD; // 640
const STFT_SIZE: usize = 256;
const STFT_HOP: usize = 128;
const STFT_BINS: usize = STFT_SIZE / 2 + 1; // 129
const STFT_FRAMES: usize = (PADDED_SAMPLES - STFT_SIZE) / STFT_HOP + 1; // 4
const LSTM_INPUT: usize = 128;
const LSTM_HIDDEN: usize = 128;

/// IEEE-754 binary16 (`f16`) -> binary32 (`f32`) converter handling signed zero,
/// subnormals, normals, infinities, and NaN payloads cleanly.
#[inline]
pub fn f16_to_f32(half: u16) -> f32 {
    let sign = (u32::from(half & 0x8000)) << 16;
    let exp = (half >> 10) & 0x1F;
    let mant = u32::from(half & 0x03FF);
    if exp == 0 {
        // Zero or subnormal: mant * 2^-24, preserving sign bit for -0.0 and negative subnormals.
        let mag = (mant as f32) * 5.960_464_5e-8_f32;
        return f32::from_bits(mag.to_bits() | sign);
    }
    let bits = if exp == 0x1F {
        sign | 0x7F80_0000 | (mant << 13)
    } else {
        let exp32 = (u32::from(exp) + (127 - 15)) << 23;
        sign | exp32 | (mant << 13)
    };
    f32::from_bits(bits)
}

/// Upcast Silero VAD v5 weights loaded once from `NSVAD16\0`.
#[derive(Debug, Clone)]
pub struct SileroVadWeights {
    pub enc0_weight: Vec<f32>,
    pub enc0_bias: Vec<f32>,
    pub enc1_weight: Vec<f32>,
    pub enc1_bias: Vec<f32>,
    pub enc2_weight: Vec<f32>,
    pub enc2_bias: Vec<f32>,
    pub enc3_weight: Vec<f32>,
    pub enc3_bias: Vec<f32>,
    /// Row-major `[4 * 128, 128 + 128]`: `weight_ih` followed by `weight_hh`, IFGO gate order.
    pub lstm_weight: Vec<f32>,
    /// Sum of `bias_ih + bias_hh` (`[4 * 128]`).
    pub lstm_bias: Vec<f32>,
    pub decoder_weight: Vec<f32>,
    pub decoder_bias: f32,
}

impl SileroVadWeights {
    /// Returns the shared process-wide weights parsed from the embedded `silero_vad_v5_16k.bin`.
    pub fn embedded() -> Result<Arc<Self>, AutoSyncError> {
        static CACHE: OnceLock<Result<Arc<SileroVadWeights>, String>> = OnceLock::new();
        match CACHE.get_or_init(|| Self::from_bytes(SILERO_VAD_WEIGHTS_BYTES).map(Arc::new).map_err(|e| e.to_string())) {
            Ok(w) => Ok(Arc::clone(w)),
            Err(msg) => Err(AutoSyncError::InvalidVadWeights(msg.clone())),
        }
    }

    /// Parses an `NSVAD16\0` float16 binary blob and upcasts all 14 tensors to `f32`.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AutoSyncError> {
        if bytes.len() < 12 {
            return Err(AutoSyncError::InvalidVadWeights("weight file truncated".to_owned()));
        }
        if &bytes[..8] != SILERO_VAD_MAGIC {
            return Err(AutoSyncError::InvalidVadWeights("unexpected magic header".to_owned()));
        }
        let mut cursor = 8usize;
        let count = read_le_u32(bytes, &mut cursor)? as usize;
        if count != SILERO_VAD_TENSOR_COUNT {
            return Err(AutoSyncError::InvalidVadWeights(format!(
                "expected {SILERO_VAD_TENSOR_COUNT} tensors, got {count}"
            )));
        }
        let mut tensors: Vec<Vec<f32>> = Vec::with_capacity(count);
        for idx in 0..count {
            let elem_count = read_le_u32(bytes, &mut cursor)? as usize;
            let byte_len = elem_count.checked_mul(2).ok_or_else(|| {
                AutoSyncError::InvalidVadWeights(format!("tensor {idx} byte length overflow"))
            })?;
            let end = cursor.checked_add(byte_len).ok_or_else(|| {
                AutoSyncError::InvalidVadWeights(format!("tensor {idx} offset overflow"))
            })?;
            if end > bytes.len() {
                return Err(AutoSyncError::InvalidVadWeights(format!(
                    "tensor {idx} truncated (need {end}, have {})",
                    bytes.len()
                )));
            }
            let mut vals = Vec::with_capacity(elem_count);
            for pair in bytes[cursor..end].chunks_exact(2) {
                vals.push(f16_to_f32(u16::from_le_bytes([pair[0], pair[1]])));
            }
            cursor = end;
            tensors.push(vals);
        }

        const EXPECTED: [usize; 14] = [
            128 * 129 * 3,
            128,
            64 * 128 * 3,
            64,
            64 * 64 * 3,
            64,
            128 * 64 * 3,
            128,
            512 * 128,
            512 * 128,
            512,
            512,
            128,
            1,
        ];
        for (i, &exp) in EXPECTED.iter().enumerate() {
            if tensors[i].len() != exp {
                return Err(AutoSyncError::InvalidVadWeights(format!(
                    "tensor {i} has {} elems, expected {exp}",
                    tensors[i].len()
                )));
            }
        }

        let mut iter = tensors.into_iter();
        let enc0_weight = iter.next().unwrap();
        let enc0_bias = iter.next().unwrap();
        let enc1_weight = iter.next().unwrap();
        let enc1_bias = iter.next().unwrap();
        let enc2_weight = iter.next().unwrap();
        let enc2_bias = iter.next().unwrap();
        let enc3_weight = iter.next().unwrap();
        let enc3_bias = iter.next().unwrap();
        let weight_ih = iter.next().unwrap();
        let weight_hh = iter.next().unwrap();
        let bias_ih = iter.next().unwrap();
        let bias_hh = iter.next().unwrap();
        let decoder_weight = iter.next().unwrap();
        let decoder_bias = iter.next().unwrap()[0];

        let mut lstm_weight = vec![0.0f32; 512 * 256];
        for g in 0..512 {
            lstm_weight[g * 256..g * 256 + 128]
                .copy_from_slice(&weight_ih[g * 128..g * 128 + 128]);
            lstm_weight[g * 256 + 128..g * 256 + 256]
                .copy_from_slice(&weight_hh[g * 128..g * 128 + 128]);
        }
        let lstm_bias: Vec<f32> = bias_ih
            .iter()
            .zip(bias_hh.iter())
            .map(|(a, b)| a + b)
            .collect();

        Ok(Self {
            enc0_weight,
            enc0_bias,
            enc1_weight,
            enc1_bias,
            enc2_weight,
            enc2_bias,
            enc3_weight,
            enc3_bias,
            lstm_weight,
            lstm_bias,
            decoder_weight,
            decoder_bias,
        })
    }
}

/// Stateful Silero VAD v5 streaming detector operating on 512-sample (32 ms) 16 kHz mono chunks.
pub struct SileroVad {
    weights: Arc<SileroVadWeights>,
    fft: Arc<dyn rustfft::Fft<f32>>,
    hann: [f32; STFT_SIZE],
    context: [f32; CONTEXT_SAMPLES],
    padded: [f32; PADDED_SAMPLES],
    fft_buf: Vec<Complex<f32>>,
    magnitude: Vec<f32>,
    enc0: Vec<f32>,
    enc1: Vec<f32>,
    enc2: Vec<f32>,
    enc3: Vec<f32>,
    column: Vec<f32>,
    lstm_input: Vec<f32>,
    gates: Vec<f32>,
    cell: Vec<f32>,
}

impl SileroVad {
    pub fn embedded() -> Result<Self, AutoSyncError> {
        Ok(Self::new(SileroVadWeights::embedded()?))
    }

    pub fn new(weights: Arc<SileroVadWeights>) -> Self {
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(STFT_SIZE);
        let mut hann = [0.0f32; STFT_SIZE];
        for (i, slot) in hann.iter_mut().enumerate() {
            // Periodic Hann window matching SileroVad.kt verbatim.
            *slot = (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / STFT_SIZE as f64).cos())
                as f32;
        }
        Self {
            weights,
            fft,
            hann,
            context: [0.0; CONTEXT_SAMPLES],
            padded: [0.0; PADDED_SAMPLES],
            fft_buf: vec![Complex::new(0.0, 0.0); STFT_SIZE],
            magnitude: vec![0.0; STFT_BINS * STFT_FRAMES],
            enc0: vec![0.0; 128 * 4],
            enc1: vec![0.0; 64 * 2],
            enc2: vec![0.0; 64],
            enc3: vec![0.0; 128],
            column: vec![0.0; STFT_BINS * 3],
            lstm_input: vec![0.0; LSTM_INPUT + LSTM_HIDDEN],
            gates: vec![0.0; 4 * LSTM_HIDDEN],
            cell: vec![0.0; LSTM_HIDDEN],
        }
    }

    /// Resets context buffer and LSTM hidden/cell state between discontinuous audio segments.
    pub fn reset(&mut self) {
        self.context.fill(0.0);
        self.lstm_input.fill(0.0);
        self.cell.fill(0.0);
    }

    /// Returns speech probability in `[0.0, 1.0]` for exactly `CHUNK_SAMPLES` (512) mono samples.
    pub fn process(&mut self, chunk: &[f32]) -> Result<f32, AutoSyncError> {
        if chunk.len() != CHUNK_SAMPLES {
            return Err(AutoSyncError::InvalidAudio(format!(
                "SileroVad expects {CHUNK_SAMPLES} samples, got {}",
                chunk.len()
            )));
        }
        let input_len = CONTEXT_SAMPLES + CHUNK_SAMPLES;
        self.padded[..CONTEXT_SAMPLES].copy_from_slice(&self.context);
        self.padded[CONTEXT_SAMPLES..input_len].copy_from_slice(chunk);
        // Right reflect-pad by 64 samples matching SileroVad.kt.
        for j in 0..REFLECT_PAD {
            self.padded[input_len + j] = self.padded[input_len - 2 - j];
        }
        self.context
            .copy_from_slice(&chunk[CHUNK_SAMPLES - CONTEXT_SAMPLES..]);

        self.compute_stft_magnitude();

        conv1d_relu(
            &self.magnitude,
            ConvParams {
                in_channels: STFT_BINS,
                in_len: STFT_FRAMES,
                weight: &self.weights.enc0_weight,
                bias: &self.weights.enc0_bias,
                out_channels: 128,
                stride: 1,
            },
            &mut self.enc0,
            &mut self.column,
        );
        conv1d_relu(
            &self.enc0,
            ConvParams {
                in_channels: 128,
                in_len: 4,
                weight: &self.weights.enc1_weight,
                bias: &self.weights.enc1_bias,
                out_channels: 64,
                stride: 2,
            },
            &mut self.enc1,
            &mut self.column,
        );
        conv1d_relu(
            &self.enc1,
            ConvParams {
                in_channels: 64,
                in_len: 2,
                weight: &self.weights.enc2_weight,
                bias: &self.weights.enc2_bias,
                out_channels: 64,
                stride: 2,
            },
            &mut self.enc2,
            &mut self.column,
        );
        conv1d_relu(
            &self.enc2,
            ConvParams {
                in_channels: 64,
                in_len: 1,
                weight: &self.weights.enc3_weight,
                bias: &self.weights.enc3_bias,
                out_channels: 128,
                stride: 1,
            },
            &mut self.enc3,
            &mut self.column,
        );

        Ok(self.lstm_step())
    }

    fn compute_stft_magnitude(&mut self) {
        for frame in 0..STFT_FRAMES {
            let start = frame * STFT_HOP;
            for i in 0..STFT_SIZE {
                self.fft_buf[i] = Complex::new(self.padded[start + i] * self.hann[i], 0.0);
            }
            self.fft.process(&mut self.fft_buf);
            for bin in 0..STFT_BINS {
                let c = self.fft_buf[bin];
                let re = f64::from(c.re);
                let im = f64::from(c.im);
                self.magnitude[bin * STFT_FRAMES + frame] = (re * re + im * im).sqrt() as f32;
            }
        }
    }

    fn lstm_step(&mut self) -> f32 {
        let hidden = LSTM_HIDDEN;
        let width = LSTM_INPUT + hidden;
        self.lstm_input[..LSTM_INPUT].copy_from_slice(&self.enc3);
        let w = &self.weights.lstm_weight;
        let b = &self.weights.lstm_bias;
        for g in 0..(4 * hidden) {
            self.gates[g] = b[g] + dot(&w[g * width..(g + 1) * width], &self.lstm_input);
        }
        let mut logit = self.weights.decoder_bias;
        let decoder = &self.weights.decoder_weight;
        for j in 0..hidden {
            // IFGO gate order verified against SileroVad.kt lines 89-97.
            let i = sigmoid(self.gates[j]);
            let f = sigmoid(self.gates[hidden + j]);
            let g = tanh_f32(self.gates[2 * hidden + j]);
            let o = sigmoid(self.gates[3 * hidden + j]);
            let next_cell = f * self.cell[j] + i * g;
            self.cell[j] = next_cell;
            let h = o * tanh_f32(next_cell);
            self.lstm_input[LSTM_INPUT + j] = h;
            if h > 0.0 {
                logit += decoder[j] * h;
            }
        }
        sigmoid(logit)
    }
}

struct ConvParams<'a> {
    in_channels: usize,
    in_len: usize,
    weight: &'a [f32],
    bias: &'a [f32],
    out_channels: usize,
    stride: usize,
}

fn conv1d_relu(
    input: &[f32],
    params: ConvParams<'_>,
    output: &mut [f32],
    column: &mut [f32],
) {
    let ConvParams {
        in_channels,
        in_len,
        weight,
        bias,
        out_channels,
        stride,
    } = params;
    let out_len = (in_len - 1) / stride + 1;
    let width = in_channels * 3;
    let col = &mut column[..width];
    for t in 0..out_len {
        let center = t * stride;
        let mut j = 0usize;
        let mut row = 0usize;
        for _ in 0..in_channels {
            col[j] = if center > 0 {
                input[row + center - 1]
            } else {
                0.0
            };
            col[j + 1] = input[row + center];
            col[j + 2] = if center + 1 < in_len {
                input[row + center + 1]
            } else {
                0.0
            };
            j += 3;
            row += in_len;
        }
        for o in 0..out_channels {
            let acc = bias[o] + dot(&weight[o * width..(o + 1) * width], col);
            output[o * out_len + t] = acc.max(0.0);
        }
    }
}

#[inline]
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut s0 = 0.0f32;
    let mut s1 = 0.0f32;
    let mut s2 = 0.0f32;
    let mut s3 = 0.0f32;
    let mut i = 0usize;
    let end = a.len().saturating_sub(3);
    while i < end {
        s0 += a[i] * b[i];
        s1 += a[i + 1] * b[i + 1];
        s2 += a[i + 2] * b[i + 2];
        s3 += a[i + 3] * b[i + 3];
        i += 4;
    }
    while i < a.len() {
        s0 += a[i] * b[i];
        i += 1;
    }
    (s0 + s1) + (s2 + s3)
}

#[inline]
fn sigmoid(x: f32) -> f32 {
    (1.0 / (1.0 + (-f64::from(x)).exp())) as f32
}

#[inline]
fn tanh_f32(x: f32) -> f32 {
    f64::from(x).tanh() as f32
}

fn read_le_u32(bytes: &[u8], cursor: &mut usize) -> Result<u32, AutoSyncError> {
    let end = cursor
        .checked_add(4)
        .filter(|&e| e <= bytes.len())
        .ok_or_else(|| AutoSyncError::InvalidVadWeights("unexpected EOF".to_owned()))?;
    let val = u32::from_le_bytes(bytes[*cursor..end].try_into().unwrap());
    *cursor = end;
    Ok(val)
}
