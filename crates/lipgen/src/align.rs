//! Transcript-driven forced alignment with the trained acoustic model (`model`).
//!
//! Word phonemes become tokens in the shape vanilla FO4 LIPs use (diphthongs split in two, HH folded into the next
//! phoneme, repeats merged), with optional pauses between words (cheap at punctuation) and at both ends. A segmental
//! Viterbi scores each token's frames with the model's scaled likelihoods (posterior / prior) plus a log-normal
//! duration prior from the training data, shifted to the utterance's speech rate.

use std::sync::OnceLock;

use rustfft::{FftPlanner, num_complex::Complex};

use crate::coart::Timed;
use crate::g2p::Word;
use crate::model::{Frame, HOP, Model};
use crate::phoneme::{COUNT, Phoneme};

pub use crate::model::RATE;

const FPS: f32 = RATE as f32 / HOP as f32;
const MAX_PHONE: usize = 80;
const MAX_PAUSE: usize = 200;

#[derive(Clone, Copy, Debug)]
pub struct Decoder {
    pub acoustic_weight: f32,
    /// Exponent on the label prior the posteriors are divided by.
    pub prior_weight: f32,
    pub duration_weight: f32,
    pub pause_penalty: f32,
    pub punctuation_pause_penalty: f32,
    pub rate_adapt: bool,
    /// Seconds added to each phoneme's aligned start; the model trained on sub-frame labels needs none.
    pub start_offsets: [f32; COUNT],
    pub variant_penalty: f32,
    pub onset_weight: f32,
}

impl Default for Decoder {
    fn default() -> Self {
        Self {
            acoustic_weight: 1.0,
            prior_weight: 0.5,
            duration_weight: 5.0,
            pause_penalty: 4.0,
            punctuation_pause_penalty: 0.0,
            rate_adapt: true,
            start_offsets: [0.0; COUNT],
            variant_penalty: 10.0,
            onset_weight: 3.0,
        }
    }
}

static MODEL: OnceLock<Model> = OnceLock::new();

pub fn model() -> &'static Model {
    MODEL.get_or_init(|| Model::parse(include_bytes!("../data/aligner.bin")).expect("vendored aligner model is valid"))
}

/// Replaces the vendored model for this process (trainer checkpoints); fails once [`model`] ran.
pub fn use_model(model: Model) -> Result<(), String> {
    MODEL.set(model).map_err(|_| "the aligner model is already in use".to_string())
}

/// Per 10 ms frame loudness, 0 at the utterance's quiet floor and ~1 at its loud end, from energy
/// above 250 Hz (rumble and radio-filter hum below that read as speech).
pub fn loudness(samples: &[f32]) -> Vec<f32> {
    const WINDOW: usize = 400;
    const FFT: usize = 512;
    let fft = FftPlanner::<f32>::new().plan_fft_forward(FFT);
    let floor_bin = (250.0 * FFT as f32 / RATE as f32) as usize;
    let mut buffer = vec![Complex::new(0.0f32, 0.0); FFT];
    let energy: Vec<f32> = (0..samples.len() / HOP)
        .map(|f| {
            let start = (f * HOP).saturating_sub(WINDOW / 2 - HOP / 2);
            buffer.iter_mut().for_each(|c| *c = Complex::new(0.0, 0.0));
            for (i, s) in samples[start..(start + WINDOW).min(samples.len())].iter().enumerate() {
                buffer[i].re = s * (0.54 - 0.46 * (std::f32::consts::TAU * i as f32 / (WINDOW - 1) as f32).cos());
            }
            fft.process(&mut buffer);
            (buffer[floor_bin..FFT / 2].iter().map(|c| c.norm_sqr()).sum::<f32>() / WINDOW as f32 + 1e-10).log10()
        })
        .collect();
    let mut sorted = energy.clone();
    sorted.sort_by(f32::total_cmp);
    let pick = |q: f32| sorted.get(((sorted.len() as f32 - 1.0) * q) as usize).copied().unwrap_or(0.0);
    let (floor, peak) = (pick(0.05), pick(0.98));
    let span = (peak - floor).max(1.0);
    energy.iter().map(|e| ((e - floor) / span).clamp(0.0, 1.2)).collect()
}

#[derive(Clone)]
struct Token {
    phoneme: Phoneme,
    /// Model outputs that count as this token (T and D also surface as FLAP).
    accepts: [Option<Phoneme>; 2],
    pause: bool,
    penalty: f32,
    max_frames: usize,
    /// Nodes this token may follow: 0 is the start, `k + 1` is token `k`.
    preds: Vec<usize>,
    primary: bool,
}

fn phone_token(phoneme: Phoneme, preds: Vec<usize>, penalty: f32, primary: bool) -> Token {
    let flap = matches!(phoneme, Phoneme::T | Phoneme::D).then_some(Phoneme::FLAP);
    Token { phoneme, accepts: [Some(phoneme), flap], pause: false, penalty, max_frames: MAX_PHONE, preds, primary }
}

fn pause_token(penalty: f32, max_frames: usize, preds: Vec<usize>) -> Token {
    Token { phoneme: Phoneme::SIL, accepts: [Some(Phoneme::SIL), Some(Phoneme::SHORTSIL)], pause: true, penalty, max_frames, preds, primary: true }
}

pub fn surface(word: &[Phoneme]) -> Vec<Phoneme> {
    use Phoneme::*;
    let mut out: Vec<Phoneme> = Vec::with_capacity(word.len() + 2);
    for &p in word {
        let parts = match p {
            HH => vec![],
            EY => vec![EH, IY],
            AW => vec![AE, UH],
            AY => vec![AE, IY],
            OY => vec![AO, IY],
            OW => vec![AO, UW],
            _ => vec![p],
        };
        for part in parts {
            if out.last() != Some(&part) {
                out.push(part);
            }
        }
    }
    out
}

fn tokens(words: &[Word], total_frames: usize, decoder: &Decoder) -> Vec<Token> {
    let mut tokens = vec![pause_token(0.0, total_frames, vec![0])];
    let mut exits = vec![1];
    for (w, word) in words.iter().enumerate() {
        if w > 0 {
            tokens.push(pause_token(if word.pause_before { decoder.punctuation_pause_penalty } else { decoder.pause_penalty }, MAX_PAUSE, exits));
            exits = vec![tokens.len()];
        }
        let entry = exits;
        exits = Vec::new();
        for (v, pronunciation) in std::iter::once(&word.phonemes).chain(&word.variants).enumerate() {
            // A repeat across words stays two tokens; with no pause between, the curve stage merges them.
            let mut preds = entry.clone();
            for (i, phoneme) in surface(pronunciation).into_iter().enumerate() {
                let penalty = if v > 0 && i == 0 { decoder.variant_penalty } else { 0.0 };
                tokens.push(phone_token(phoneme, preds, penalty, v == 0));
                preds = vec![tokens.len()];
            }
            for p in preds {
                if !exits.contains(&p) {
                    exits.push(p);
                }
            }
        }
    }
    tokens.push(pause_token(0.0, total_frames, exits));
    tokens
}

fn log_sum(values: impl Iterator<Item = f32>) -> f32 {
    let values: Vec<f32> = values.collect();
    let max = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    if max == f32::NEG_INFINITY { max } else { max + values.iter().map(|v| (v - max).exp()).sum::<f32>().ln() }
}

/// Aligns `words` to 16 kHz `samples`; returns a gap-free timeline from 0 to the audio end.
pub fn align(samples: &[f32], words: &[Word]) -> Vec<Timed> {
    let model = model();
    align_with(samples, words, &model.frames(&crate::model::log_mel(samples, model.mel_bands)), &Decoder::default())
}

pub fn align_with(samples: &[f32], words: &[Word], posteriors: &[Frame], decoder: &Decoder) -> Vec<Timed> {
    let duration = samples.len() as f32 / RATE as f32;
    let model = model();
    let t_total = posteriors.len();
    if words.is_empty() || t_total < 4 {
        return vec![Timed { phoneme: Phoneme::SIL, start: 0.0, end: duration }];
    }
    let tokens = tokens(words, t_total, decoder);
    let loud = loudness(samples);
    let first = loud.iter().position(|&l| l > 0.3).unwrap_or(0);
    let last = loud.iter().rposition(|&l| l > 0.3).map_or(t_total, |l| l + 1);
    let typical: f32 = tokens.iter().filter(|t| !t.pause && t.primary).map(|t| model.duration_log_mean[t.phoneme.index()].exp() * FPS).sum();
    let rate_shift = if decoder.rate_adapt { ((last.saturating_sub(first)) as f32 / typical.max(1.0)).clamp(0.4, 2.5).ln() } else { 0.0 };
    let Some(path) = viterbi(posteriors, &tokens, model, rate_shift, decoder) else {
        return vec![Timed { phoneme: Phoneme::SIL, start: 0.0, end: duration }];
    };
    let to_time = |f: usize| (f as f32 / FPS).min(duration);
    let mut timeline: Vec<Timed> = Vec::new();
    for (token, start, end) in path {
        if end > start {
            timeline.push(Timed { phoneme: tokens[token].phoneme, start: to_time(start), end: to_time(end) });
        }
    }
    for i in 1..timeline.len() {
        let shifted = (timeline[i].start + decoder.start_offsets[timeline[i].phoneme.index()]).clamp(timeline[i - 1].start, duration);
        timeline[i].start = shifted;
        timeline[i - 1].end = shifted;
    }
    timeline.retain(|t| t.end > t.start);
    // Frames drop the sub-hop tail; the last segment runs to the audio end.
    if let Some(last) = timeline.last_mut() {
        last.end = duration;
    }
    timeline
}

/// Segmental Viterbi over the token graph (tokens are in topological order, the last one ends
/// every path); returns the best path's (token, start frame, end frame).
fn viterbi(posteriors: &[Frame], tokens: &[Token], model: &Model, rate_shift: f32, decoder: &Decoder) -> Option<Vec<(usize, usize, usize)>> {
    let t_total = posteriors.len();
    let n = tokens.len();
    let mut best = vec![f32::NEG_INFINITY; (n + 1) * (t_total + 1)];
    let mut back = vec![(0u32, 0u32); (n + 1) * (t_total + 1)];
    let idx = |j: usize, t: usize| j * (t_total + 1) + t;
    best[idx(0, 0)] = 0.0;
    let mut prefix = vec![0.0f32; t_total + 1];
    for (j, token) in tokens.iter().enumerate() {
        let accepts: Vec<usize> = token.accepts.iter().flatten().map(|p| p.index()).collect();
        let prior = decoder.prior_weight * log_sum(accepts.iter().map(|&c| model.log_prior[c]));
        for t in 0..t_total {
            prefix[t + 1] = prefix[t] + decoder.acoustic_weight * (log_sum(accepts.iter().map(|&c| posteriors[t].log_posterior[c])) - prior);
        }
        let c = token.phoneme.index();
        let (mean, sd) = (model.duration_log_mean[c] + rate_shift, model.duration_log_sd[c]);
        let min_d = if token.pause { 0 } else { 1 };
        for &p in &token.preds {
            for t in 0..=t_total {
                let from = best[idx(p, t)];
                if from == f32::NEG_INFINITY {
                    continue;
                }
                let onset = match posteriors.get(t) {
                    Some(f) => decoder.onset_weight * accepts.iter().map(|&a| f.onset[a]).fold(f32::NEG_INFINITY, f32::max),
                    None => 0.0,
                };
                for d in min_d..=token.max_frames.min(t_total - t) {
                    let emission = prefix[t + d] - prefix[t];
                    let score = if token.pause {
                        if d == 0 { 0.0 } else { emission - token.penalty + if t > 0 { onset } else { 0.0 } }
                    } else {
                        let z = ((d as f32 / FPS).ln() - mean) / sd;
                        emission - decoder.duration_weight * 0.5 * z * z - token.penalty + onset
                    };
                    let total = from + score;
                    if total > best[idx(j + 1, t + d)] {
                        best[idx(j + 1, t + d)] = total;
                        back[idx(j + 1, t + d)] = (t as u32, p as u32);
                    }
                }
            }
        }
    }
    if best[idx(n, t_total)] == f32::NEG_INFINITY {
        return None;
    }
    let mut path = Vec::new();
    let (mut node, mut t) = (n, t_total);
    while node > 0 {
        let (start, pred) = back[idx(node, t)];
        path.push((node - 1, start as usize, t));
        (node, t) = (pred as usize, start as usize);
    }
    path.reverse();
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Phoneme::*;

    #[test]
    fn tokens_take_the_vanilla_lip_shape() {
        assert_eq!(surface(&[HH, AY]), vec![AE, IY]);
        assert_eq!(surface(&[G, OW, OW]), vec![G, AO, UW, AO, UW]);
        assert_eq!(surface(&[S, S, IY]), vec![S, IY]);
        let words = [Word::new(vec![DH, IH, S], false), Word::new(vec![S, IY], true)];
        let phones: Vec<Phoneme> = tokens(&words, 100, &Decoder::default()).iter().filter(|t| !t.pause).map(|t| t.phoneme).collect();
        assert_eq!(phones, vec![DH, IH, S, S, IY]);
    }

    #[test]
    fn timeline_covers_the_audio_in_order() {
        let audio: Vec<f32> = (0..RATE as usize).map(|i| if (4000..12000).contains(&i) { 0.3 * (i as f32 * 0.06).sin() } else { 0.0 }).collect();
        let timeline = align(&audio, &[Word::new(vec![AA, M], false)]);
        assert_eq!(timeline.first().unwrap().start, 0.0);
        assert!((timeline.last().unwrap().end - 1.0).abs() < 1e-4);
        assert!(timeline.windows(2).all(|w| (w[0].end - w[1].start).abs() < 1e-6));
        let phones: Vec<Phoneme> = timeline.iter().map(|t| t.phoneme).filter(|p| *p != SIL).collect();
        assert_eq!(phones, vec![AA, M]);
    }
}
