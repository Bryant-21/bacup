//! Fallout 4 LIP files from voice audio and its transcript: the transcript is force-aligned to the audio
//! (`align`, `g2p`, `model`), the phoneme timeline becomes the 43 phoneme curves (`coart`), and the
//! modifier channels get head, eye, brow and blink motion (`gestures`).

pub mod align;
pub mod coart;
pub mod g2p;
pub mod gestures;
pub mod model;
pub mod phoneme;

use std::path::Path;
use std::sync::OnceLock;

use audio_native::lip::{FO4_TARGETS, Lip, TARGETED_KIND};

use crate::coart::{Curves, Timed};
use crate::gestures::Gestures;
use crate::phoneme::Phoneme;

const FPS: f32 = 30.0;
/// 0.535 s at 16 kHz: shorter clips get one open vowel instead of an alignment.
const MIN_ALIGNED_SAMPLES: usize = 8560;

pub struct Generator {
    pub lexicon: g2p::Lexicon,
    pub gesture_exaggeration: f32,
}

impl Default for Generator {
    fn default() -> Self {
        Self { lexicon: g2p::Lexicon::default(), gesture_exaggeration: 1.0 }
    }
}

impl Generator {
    /// One default generator per process: building the lexicon is the expensive part.
    pub fn shared() -> &'static Generator {
        static SHARED: OnceLock<Generator> = OnceLock::new();
        SHARED.get_or_init(Generator::default)
    }

    pub fn generate(&self, samples: &[f32], rate: u32, text: &str) -> Lip {
        let audio = audio_native::dsp::resample(samples, rate, align::RATE);
        let words = if audio.len() < MIN_ALIGNED_SAMPLES { vec![g2p::Word::new(vec![Phoneme::EH], false)] } else { self.lexicon.transcribe(text) };
        let timeline = align::align(&audio, &words);
        self.from_timeline(&audio, &timeline)
    }

    /// `audio` is 16 kHz mono; the gestures are seeded from it, so the same line always moves the same way.
    pub fn from_timeline(&self, audio: &[f32], timeline: &[Timed]) -> Lip {
        let curves = Curves::new(timeline);
        let loudness = align::loudness(audio);
        let seed = audio.iter().step_by(97).fold(0u64, |h, s| h.rotate_left(5) ^ u64::from(s.to_bits()));
        let gestures = Gestures::new(timeline, &loudness, seed);
        let first = (curves.start * FPS) as i32;
        let last = (curves.end * FPS) as i32;
        let mut weights = Vec::new();
        for frame in first..last {
            let t = frame as f32 / FPS;
            weights.extend(curves.sample(t));
            weights.extend(gestures.channels(t, self.gesture_exaggeration));
        }
        Lip { kind: TARGETED_KIND, first_frame: first, targets: FO4_TARGETS, frames: (last - first).max(0) as u32, weights }
    }
}

pub fn lip_from_wav(path: &Path, text: &str) -> Result<Vec<u8>, String> {
    let (samples, rate) = audio_native::wav::load_wav_mono_f32(path)?;
    Ok(Generator::shared().generate(&samples, rate, text).to_bytes())
}
