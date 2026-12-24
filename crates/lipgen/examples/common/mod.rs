//! Shared by the eval and training examples: the vanilla corpus, its fixed train/held-out split,
//! FUZ audio decoding and LIP-derived phoneme labels.
//!
//! Env: `MK_LIPGEN_VOICE_ROOT` (an extracted `sound/voice` tree with `<plugin>/<voicetype>/<id>_<n>.fuz`),
//! `MK_LIPGEN_TRANSCRIPTS_DIR` (`transcripts.tsv` for Fallout4.esm, `transcripts_<Plugin>.tsv` for the
//! DLCs: `info_form_id<TAB>response_number<TAB>text`), `MK_LIPGEN_XWMA` (xWMAEncode.exe).
#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use audio_native::lip::Lip;
use lipgen::coart::Timed;
use lipgen::phoneme::{COUNT, Phoneme};

pub struct Line {
    pub path: PathBuf,
    pub plugin: String,
    pub voice: String,
    pub key: (u32, u32),
    pub text: String,
}

pub const PLUGINS: [(&str, &str); 5] = [
    ("fallout4.esm", "transcripts.tsv"),
    ("dlcrobot.esm", "transcripts_DLCRobot.tsv"),
    ("dlcworkshop03.esm", "transcripts_DLCworkshop03.tsv"),
    ("dlccoast.esm", "transcripts_DLCCoast.tsv"),
    ("dlcnukaworld.esm", "transcripts_DLCNukaWorld.tsv"),
];

pub fn env(key: &str) -> Option<String> {
    std::env::var(key).ok()
}

pub fn use_model_from_env() {
    if let Some(path) = env("MK_LIPGEN_MODEL") {
        let model = lipgen::model::Model::parse(&std::fs::read(&path).expect("MK_LIPGEN_MODEL readable")).expect("MK_LIPGEN_MODEL is a model");
        lipgen::align::use_model(model).unwrap();
        eprintln!("aligner model {path}");
    }
}

pub fn load_transcripts(path: &Path) -> HashMap<(u32, u32), String> {
    let Ok(text) = std::fs::read_to_string(path) else { return HashMap::new() };
    text.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let id = u32::from_str_radix(parts.next()?, 16).ok()?;
            let n: u32 = parts.next()?.parse().ok()?;
            let text = parts.next()?.trim();
            (!text.is_empty()).then(|| ((id & 0x00FF_FFFF, n), text.to_string()))
        })
        .collect()
}

fn key_of(path: &Path) -> Option<(u32, u32)> {
    let stem = path.file_stem()?.to_str()?;
    let (id, n) = stem.split_once('_')?;
    Some((u32::from_str_radix(id, 16).ok()? & 0x00FF_FFFF, n.parse().ok()?))
}

pub fn corpus() -> Vec<Line> {
    let root = PathBuf::from(env("MK_LIPGEN_VOICE_ROOT").expect("MK_LIPGEN_VOICE_ROOT"));
    let dir = PathBuf::from(env("MK_LIPGEN_TRANSCRIPTS_DIR").expect("MK_LIPGEN_TRANSCRIPTS_DIR"));
    let mut lines = Vec::new();
    for (plugin, tsv) in PLUGINS {
        let transcripts = load_transcripts(&dir.join(tsv));
        for entry in walkdir::WalkDir::new(root.join(plugin)).min_depth(2).max_depth(2).into_iter().filter_map(Result::ok) {
            let path = entry.into_path();
            if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("fuz")) {
                continue;
            }
            let Some(key) = key_of(&path) else { continue };
            let Some(text) = transcripts.get(&key) else { continue };
            let voice = path.parent().unwrap().file_name().unwrap().to_string_lossy().to_lowercase();
            lines.push(Line { plugin: plugin.to_string(), voice, key, text: text.clone(), path });
        }
    }
    lines.sort_by(|a, b| a.path.cmp(&b.path));
    lines
}

fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}

/// One voice type in ten is held out, fixed by name hash.
pub fn held_out_voice(voice: &str) -> bool {
    fnv(voice) % 10 == 0
}

/// (train, held_out): held-out voice types, and training never sees an INFO spoken by one of them.
pub fn split(lines: Vec<Line>) -> (Vec<Line>, Vec<Line>) {
    let held_keys: HashSet<(String, (u32, u32))> = lines.iter().filter(|l| held_out_voice(&l.voice)).map(|l| (l.plugin.clone(), l.key)).collect();
    lines.into_iter().partition(|l| !held_out_voice(&l.voice) && !held_keys.contains(&(l.plugin.clone(), l.key)))
}

pub fn spread<T>(items: Vec<T>, n: usize) -> Vec<T> {
    let stride = (items.len() / n.max(1)).max(1);
    items.into_iter().step_by(stride).collect()
}

pub fn decode_xwma(xwma_tool: &Path, audio: &[u8], scratch: &Path) -> Result<(Vec<f32>, u32), String> {
    let id = std::thread::current().id();
    let (src, dst) = (scratch.join(format!("{id:?}.xwm")), scratch.join(format!("{id:?}.wav")));
    std::fs::write(&src, audio).map_err(|e| e.to_string())?;
    let status = std::process::Command::new(xwma_tool).arg(&src).arg(&dst).output().map_err(|e| e.to_string())?;
    if !status.status.success() {
        return Err(format!("xWMAEncode failed: {}", String::from_utf8_lossy(&status.stdout)));
    }
    let mut reader = hound::WavReader::open(&dst).map_err(|e| e.to_string())?;
    let spec = reader.spec();
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Int => reader.samples::<i32>().map(|s| s.unwrap_or(0) as f32 / (1i64 << (spec.bits_per_sample - 1)) as f32).collect(),
        hound::SampleFormat::Float => reader.samples::<f32>().map(|s| s.unwrap_or(0.0)).collect(),
    };
    let mono = raw.chunks(spec.channels as usize).map(|c| c.iter().sum::<f32>() / c.len() as f32).collect();
    Ok((mono, spec.sample_rate))
}

pub struct Vanilla {
    pub lip: Lip,
    pub audio: Vec<f32>,
}

pub fn load_vanilla(line: &Line, xwma: &Path, scratch: &Path) -> Result<Vanilla, &'static str> {
    let bytes = std::fs::read(&line.path).map_err(|_| "unreadable")?;
    let lip_bytes = audio_native::lip::fuz_lip(&bytes).filter(|l| !l.is_empty()).ok_or("no lip")?;
    let lip = Lip::parse(lip_bytes).map_err(|_| "not kind 1/13 packed")?;
    if !lip.is_fo4_layout() {
        return Err("not 43-target");
    }
    let (samples, rate) = decode_xwma(xwma, &bytes[12 + lip_bytes.len()..], scratch).map_err(|_| "audio decode")?;
    Ok(Vanilla { lip, audio: audio_native::dsp::resample(&samples, rate, lipgen::align::RATE) })
}

pub fn column(lip: &Lip, c: usize, start: i32, end: i32) -> Vec<f32> {
    let ch = lip.channels();
    (start..end)
        .map(|f| {
            let k = f - lip.first_frame;
            if k >= 0 && (k as u32) < lip.frames { lip.weights[k as usize * ch + c] } else { 0.0 }
        })
        .collect()
}

pub fn peaks(values: &[f32], threshold: f32) -> Vec<usize> {
    (0..values.len())
        .filter(|&i| values[i] >= threshold && (i == 0 || values[i] > values[i - 1]) && (i + 1 == values.len() || values[i] >= values[i + 1]))
        .collect()
}

/// Phoneme timeline read back from a vanilla LIP: each curve peak is a bump's middle key, which sits at the
/// phoneme start minus its anticipation.
pub fn vanilla_timeline(lip: &Lip, duration: f32) -> Vec<Timed> {
    let mut starts: Vec<(f32, Phoneme)> = (0..COUNT)
        .flat_map(|c| {
            let col = column(lip, c, lip.first_frame, lip.first_frame + lip.frames as i32);
            let phoneme = Phoneme::from_index(c);
            peaks(&col, 0.02).into_iter().map(move |p| (((p as i32 + lip.first_frame) as f32) / 30.0 + phoneme.anticipation(), phoneme))
        })
        .collect();
    starts.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut timeline: Vec<Timed> = Vec::new();
    for (i, &(start, phoneme)) in starts.iter().enumerate() {
        let end = starts.get(i + 1).map_or(duration, |n| n.0);
        timeline.push(Timed { phoneme, start: start.max(0.0), end: end.max(start) });
    }
    timeline
}

fn curve_error(lip: &Lip, timeline: &[Timed], a: i32, b: i32) -> f32 {
    let curves = lipgen::coart::Curves::new(timeline);
    let ch = lip.channels();
    (a.max(lip.first_frame)..b.min(lip.first_frame + lip.frames as i32))
        .map(|f| {
            let row = &lip.weights[(f - lip.first_frame) as usize * ch..][..COUNT];
            curves.sample(f as f32 / 30.0).iter().zip(row).map(|(x, y)| (x - y).powi(2)).sum::<f32>()
        })
        .sum()
}

/// [`vanilla_timeline`] with each start moved off the 30 fps grid to where the curve stage best
/// reproduces the LIP (coordinate descent, 2 ms steps within one frame either way).
pub fn fitted_timeline(lip: &Lip, duration: f32) -> Vec<Timed> {
    let mut timeline = vanilla_timeline(lip, duration);
    let n = timeline.len();
    for _ in 0..2 {
        for i in 0..n {
            let lo = if i > 0 { timeline[i - 1].start + 0.002 } else { 0.0 };
            let hi = if i + 1 < n { timeline[i + 1].start - 0.002 } else { duration };
            let window = |t: &[Timed]| {
                let from = t[i.saturating_sub(2)].start - 0.4;
                let to = t[(i + 2).min(n - 1)].end + 0.4;
                ((from * 30.0).floor() as i32, (to * 30.0).ceil() as i32 + 1)
            };
            let (a, b) = window(&timeline);
            let origin = timeline[i].start;
            let mut best = (curve_error(lip, &timeline, a, b), origin);
            for step in -16..=16 {
                let start = origin + step as f32 * 0.002;
                if step == 0 || start < lo || start > hi {
                    continue;
                }
                timeline[i].start = start;
                if i > 0 {
                    timeline[i - 1].end = start;
                }
                let e = curve_error(lip, &timeline, a, b);
                if e < best.0 {
                    best = (e, start);
                }
            }
            timeline[i].start = best.1;
            if i > 0 {
                timeline[i - 1].end = best.1;
            }
        }
    }
    timeline
}

/// Substitution cost for phoneme-string alignment: 0 same, 0.6 same vowel/consonant class, else 1.
pub fn phone_cost(a: Phoneme, b: Phoneme) -> f32 {
    if a == b {
        0.0
    } else if a.is_vowel() == b.is_vowel() {
        0.6
    } else {
        1.0
    }
}

pub fn edit_cost(a: &[Phoneme], b: &[Phoneme]) -> f32 {
    let mut row: Vec<f32> = (0..=b.len()).map(|j| j as f32 * 0.8).collect();
    for (i, &x) in a.iter().enumerate() {
        let mut prev = row[0];
        row[0] = (i + 1) as f32 * 0.8;
        for (j, &y) in b.iter().enumerate() {
            let next = (prev + phone_cost(x, y)).min(row[j + 1] + 0.8).min(row[j] + 0.8);
            prev = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}
