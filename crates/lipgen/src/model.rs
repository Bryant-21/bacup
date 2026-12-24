//! The aligner's acoustic model: a stack of 1-D convolutions over utterance-normalised log-mel frames that outputs
//! per-frame phoneme posteriors, plus per-phoneme duration statistics. Trained offline (`examples/train_aligner.rs`).
//!
//! A layer reads its input at `offsets` frames from the output frame (clamped to the line), so a context MLP is a first
//! layer with many offsets and 1x1 layers after it, and a dilated conv layer has offsets `[-d, 0, d]`. A residual layer
//! adds its input before the ReLU.
//!
//! File layout (little-endian): `LGAM`, mel bands, layer count, then per layer the offset count and i32 offsets, `in`,
//! `out`, flags (1 ReLU, 2 residual), weights (`offsets x in x out`, row-major) and biases as f16; then 43 log priors,
//! 43 mean log durations (seconds) and 43 log-duration standard deviations as f32.

use rustfft::{FftPlanner, num_complex::Complex};

use crate::phoneme::COUNT;

pub const RATE: u32 = 16_000;
pub const HOP: usize = 160;
const WINDOW: usize = 400;
const FFT: usize = 512;

/// Output width with the onset head: 43 phoneme logits, then "no onset" and 43 onset logits.
pub const ONSET_OUTPUTS: usize = 2 * COUNT + 1;

pub const RELU: u32 = 1;
pub const RESIDUAL: u32 = 2;

pub struct Layer {
    pub offsets: Vec<i32>,
    pub inputs: usize,
    pub outputs: usize,
    pub flags: u32,
    pub weights: Vec<f32>,
    pub biases: Vec<f32>,
}

pub struct Model {
    pub mel_bands: usize,
    pub layers: Vec<Layer>,
    pub log_prior: [f32; COUNT],
    pub duration_log_mean: [f32; COUNT],
    pub duration_log_sd: [f32; COUNT],
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn u32(&mut self) -> Result<u32, String> {
        let (head, rest) = self.0.split_at_checked(4).ok_or("model file is truncated")?;
        self.0 = rest;
        Ok(u32::from_le_bytes(head.try_into().unwrap()))
    }

    fn f32s(&mut self, n: usize) -> Result<Vec<f32>, String> {
        (0..n).map(|_| self.u32().map(f32::from_bits)).collect()
    }

    fn f16s(&mut self, n: usize) -> Result<Vec<f32>, String> {
        let (head, rest) = self.0.split_at_checked(2 * n).ok_or("model file is truncated")?;
        self.0 = rest;
        Ok(head.chunks_exact(2).map(|b| f16_to_f32(u16::from_le_bytes([b[0], b[1]]))).collect())
    }
}

/// Round-to-nearest f32 -> f16 bits; values below the f16 normal range flush to zero.
pub fn f32_to_f16(v: f32) -> u16 {
    let b = v.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let exp = ((b >> 23) & 0xff) as i32 - 127 + 15;
    match exp {
        ..=0 => sign,
        31.. => sign | 0x7bff,
        _ => sign | ((((exp as u32) << 10) + (((b & 0x7f_ffff) + 0x1000) >> 13)).min(0x7bff) as u16),
    }
}

pub fn f16_to_f32(h: u16) -> f32 {
    let (sign, exp, man) = (u32::from(h >> 15), u32::from((h >> 10) & 0x1f), u32::from(h & 0x3ff));
    let v = if exp == 0 { 0.0 } else { f32::from_bits(((exp + 112) << 23) | (man << 13)) };
    if sign == 1 { -v } else { v }
}

impl Model {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let (magic, rest) = bytes.split_at_checked(4).ok_or("model file is truncated")?;
        if magic != b"LGAM" {
            return Err("not a lipgen acoustic model".into());
        }
        let mut r = Reader(rest);
        let mel_bands = r.u32()? as usize;
        let layers = (0..r.u32()?)
            .map(|_| {
                let offsets = (0..r.u32()?).map(|_| r.u32().map(|v| v as i32)).collect::<Result<Vec<_>, _>>()?;
                let (inputs, outputs, flags) = (r.u32()? as usize, r.u32()? as usize, r.u32()?);
                let weights = r.f16s(offsets.len() * inputs * outputs)?;
                Ok(Layer { offsets, inputs, outputs, flags, weights, biases: r.f16s(outputs)? })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let table = |r: &mut Reader| -> Result<[f32; COUNT], String> { Ok(r.f32s(COUNT)?.try_into().unwrap()) };
        let model = Self { mel_bands, layers, log_prior: table(&mut r)?, duration_log_mean: table(&mut r)?, duration_log_sd: table(&mut r)? };
        let chained = model.layers.windows(2).all(|w| w[0].outputs == w[1].inputs);
        let residual_ok = model.layers.iter().all(|l| l.flags & RESIDUAL == 0 || l.inputs == l.outputs);
        if model.layers.first().map(|l| l.inputs) != Some(model.mel_bands) || !model.layers.last().is_some_and(|l| l.outputs == COUNT || l.outputs == ONSET_OUTPUTS) || !chained || !residual_ok {
            return Err("model layer shapes do not match its input/output".into());
        }
        Ok(model)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = b"LGAM".to_vec();
        let u32 = |out: &mut Vec<u8>, v: u32| out.extend_from_slice(&v.to_le_bytes());
        u32(&mut out, self.mel_bands as u32);
        u32(&mut out, self.layers.len() as u32);
        for layer in &self.layers {
            u32(&mut out, layer.offsets.len() as u32);
            for &o in &layer.offsets {
                u32(&mut out, o as u32);
            }
            u32(&mut out, layer.inputs as u32);
            u32(&mut out, layer.outputs as u32);
            u32(&mut out, layer.flags);
            for &v in layer.weights.iter().chain(&layer.biases) {
                out.extend_from_slice(&f32_to_f16(v).to_le_bytes());
            }
        }
        for v in self.log_prior.iter().chain(&self.duration_log_mean).chain(&self.duration_log_sd) {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out
    }

    pub fn frames(&self, mel: &[Vec<f32>]) -> Vec<Frame> {
        let frames = mel.len();
        if frames == 0 {
            return Vec::new();
        }
        let mut x: Vec<f32> = mel.concat();
        for layer in &self.layers {
            let (inputs, outputs) = (layer.inputs, layer.outputs);
            let mut y = vec![0.0f32; frames * outputs];
            for (f, out) in y.chunks_exact_mut(outputs).enumerate() {
                out.copy_from_slice(&layer.biases);
                for (&offset, w) in layer.offsets.iter().zip(layer.weights.chunks_exact(inputs * outputs)) {
                    let src = (f as i32 + offset).clamp(0, frames as i32 - 1) as usize;
                    for (row, &v) in w.chunks_exact(outputs).zip(&x[src * inputs..(src + 1) * inputs]) {
                        if v != 0.0 {
                            out.iter_mut().zip(row).for_each(|(o, w)| *o += v * w);
                        }
                    }
                }
                if layer.flags & RESIDUAL != 0 {
                    out.iter_mut().zip(&x[f * inputs..(f + 1) * inputs]).for_each(|(o, v)| *o += v);
                }
                if layer.flags & RELU != 0 {
                    out.iter_mut().for_each(|v| *v = v.max(0.0));
                }
            }
            x = y;
        }
        let width = self.layers.last().unwrap().outputs;
        x.chunks_exact(width)
            .map(|v| Frame {
                log_posterior: log_softmax(&v[..COUNT]),
                // Onset head logits: [no onset, phoneme 0 starts, ...]; the log-odds needs no softmax.
                onset: std::array::from_fn(|c| if width > COUNT { v[COUNT + 1 + c] - v[COUNT] } else { 0.0 }),
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub log_posterior: [f32; COUNT],
    /// Log-odds that each phoneme starts at this frame against no phoneme starting (0 without an
    /// onset head).
    pub onset: [f32; COUNT],
}

pub fn log_softmax(logits: &[f32]) -> [f32; COUNT] {
    let max = logits.iter().copied().fold(f32::MIN, f32::max);
    let sum: f32 = logits.iter().map(|v| (v - max).exp()).sum();
    let mut out = [0.0; COUNT];
    for (o, v) in out.iter_mut().zip(logits) {
        *o = v - max - sum.ln();
    }
    out
}

/// Log-mel frames (25 ms Hamming, 10 ms hop) at 16 kHz, mean- and variance-normalised per band
/// over the utterance.
pub fn log_mel(samples: &[f32], bands: usize) -> Vec<Vec<f32>> {
    let fft = FftPlanner::<f32>::new().plan_fft_forward(FFT);
    let window: Vec<f32> = (0..WINDOW).map(|i| 0.54 - 0.46 * (std::f32::consts::TAU * i as f32 / (WINDOW - 1) as f32).cos()).collect();
    let filters = mel_filters(bands);
    let frames = samples.len() / HOP;
    let mut buffer = vec![Complex::new(0.0f32, 0.0); FFT];
    let mut out: Vec<Vec<f32>> = (0..frames)
        .map(|f| {
            let start = (f * HOP).saturating_sub(WINDOW / 2 - HOP / 2);
            buffer.iter_mut().for_each(|c| *c = Complex::new(0.0, 0.0));
            for (i, s) in samples[start..(start + WINDOW).min(samples.len())].iter().enumerate() {
                buffer[i].re = s * window[i];
            }
            fft.process(&mut buffer);
            let power: Vec<f32> = buffer[..FFT / 2 + 1].iter().map(|c| c.norm_sqr()).collect();
            filters.iter().map(|(first, weights)| (weights.iter().zip(&power[*first..]).map(|(w, p)| w * p).sum::<f32>() + 1e-8).ln()).collect()
        })
        .collect();
    for band in 0..bands {
        let n = out.len().max(1) as f32;
        let mean = out.iter().map(|f| f[band]).sum::<f32>() / n;
        let sd = (out.iter().map(|f| (f[band] - mean).powi(2)).sum::<f32>() / n).sqrt().max(1e-3);
        out.iter_mut().for_each(|f| f[band] = (f[band] - mean) / sd);
    }
    out
}

/// Triangular mel filters from 60 Hz to 7.6 kHz as (first bin, weights).
fn mel_filters(bands: usize) -> Vec<(usize, Vec<f32>)> {
    let mel = |hz: f32| 2595.0 * (1.0 + hz / 700.0).log10();
    let hz = |m: f32| 700.0 * (10f32.powf(m / 2595.0) - 1.0);
    let (lo, hi) = (mel(60.0), mel(7600.0));
    let bin = |f: f32| f * FFT as f32 / RATE as f32;
    let edges: Vec<f32> = (0..bands + 2).map(|i| bin(hz(lo + (hi - lo) * i as f32 / (bands + 1) as f32))).collect();
    (0..bands)
        .map(|b| {
            let (left, centre, right) = (edges[b], edges[b + 1], edges[b + 2]);
            let first = left.floor() as usize;
            let weights = (first..=right.ceil() as usize)
                .map(|k| {
                    let k = k as f32;
                    if k < centre { ((k - left) / (centre - left)).max(0.0) } else { ((right - k) / (right - centre)).max(0.0) }
                })
                .collect();
            (first, weights)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_runs() {
        let layer = |offsets: Vec<i32>, inputs: usize, outputs: usize, flags: u32| Layer {
            weights: (0..offsets.len() * inputs * outputs).map(|i| (i % 7) as f32 * 0.01 - 0.03).collect(),
            offsets,
            inputs,
            outputs,
            flags,
            biases: vec![0.1; outputs],
        };
        let model = Model {
            mel_bands: 4,
            layers: vec![layer(vec![-1, 0, 1], 4, 8, RELU), layer(vec![-2, 0, 2], 8, 8, RELU | RESIDUAL), layer(vec![0], 8, COUNT, 0)],
            log_prior: [-3.0; COUNT],
            duration_log_mean: [-2.5; COUNT],
            duration_log_sd: [0.4; COUNT],
        };
        let back = Model::parse(&model.to_bytes()).unwrap();
        assert_eq!(back.layers[1].offsets, model.layers[1].offsets);
        assert!(back.layers[2].weights.iter().zip(&model.layers[2].weights).all(|(a, b)| (a - b).abs() <= 1e-3 * b.abs().max(1e-2)));
        assert_eq!(f16_to_f32(f32_to_f16(-1.5)), -1.5);
        let audio: Vec<f32> = (0..8000).map(|i| (i as f32 * 0.05).sin()).collect();
        let mel = log_mel(&audio, 4);
        assert_eq!(mel.len(), 8000 / HOP);
        let post = back.frames(&mel);
        assert_eq!(post.len(), mel.len());
        let total: f32 = post[3].log_posterior.iter().map(|v| v.exp()).sum();
        assert!((total - 1.0).abs() < 1e-4);
        assert!(Model::parse(b"LGAMxx").is_err());
    }
}
