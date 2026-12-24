//! Builds the aligner training set from the training side of the fixed split: per line, normalised log-mel frames and
//! the vanilla-LIP phoneme label of every frame.
//!
//! Env: see `common`; `MK_LIPGEN_TRAIN_N` (lines, default 16000, 0 = all), `MK_LIPGEN_THREADS`, `MK_LIPGEN_DATASET`
//! (output file), `MK_LIPGEN_SIDE=held` (the held-out DLC lines instead), `MK_LIPGEN_CACHE` (per-line feature cache,
//! default `<dataset>.cache`; a rerun only decodes missing lines), `MK_LIPGEN_RELABEL` (relabel cached lines from their
//! LIP, no audio decode).
//! Layout: u32 lines, u32 mel bands, then per line u32 frames, f32 mel[frames*bands], u8 labels[frames].
//! A cache file holds one line in the same layout; an empty one marks a skipped line.

mod common;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

pub const MEL_BANDS: usize = 40;

fn labels(lip: &audio_native::lip::Lip, frames: usize, duration: f32) -> Vec<u8> {
    let timeline = common::fitted_timeline(lip, duration);
    let mut cursor = 0;
    (0..frames)
        .map(|f| {
            let time = (f * lipgen::model::HOP + lipgen::model::HOP / 2) as f32 / lipgen::align::RATE as f32;
            while cursor + 1 < timeline.len() && timeline[cursor].end <= time {
                cursor += 1;
            }
            match timeline.get(cursor) {
                Some(t) if t.start <= time => t.phoneme.index() as u8,
                _ => lipgen::phoneme::Phoneme::SIL.index() as u8,
            }
        })
        .collect()
}

fn encode(line: &common::Line, xwma: &Path, scratch: &Path) -> Vec<u8> {
    let Ok(vanilla) = common::load_vanilla(line, xwma, scratch) else { return Vec::new() };
    let mel = lipgen::model::log_mel(&vanilla.audio, MEL_BANDS);
    let labels = labels(&vanilla.lip, mel.len(), vanilla.audio.len() as f32 / lipgen::align::RATE as f32);
    let mut out = (labels.len() as u32).to_le_bytes().to_vec();
    mel.iter().flatten().for_each(|v| out.extend_from_slice(&v.to_le_bytes()));
    out.extend_from_slice(&labels);
    out
}

fn relabel_cached(line: &common::Line, path: &Path) {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::OpenOptions::new().read(true).write(true).open(path) else { return };
    let mut head = [0u8; 4];
    if file.read_exact(&mut head).is_err() {
        return;
    }
    let frames = u32::from_le_bytes(head) as usize;
    let lip = std::fs::read(&line.path).ok().and_then(|b| audio_native::lip::fuz_lip(&b).and_then(|l| audio_native::lip::Lip::parse(l).ok()));
    let lip = lip.expect("a cached line has a parseable LIP");
    let labels = labels(&lip, frames, (frames * lipgen::model::HOP) as f32 / lipgen::align::RATE as f32);
    file.seek(SeekFrom::Start((4 + frames * MEL_BANDS * 4) as u64)).unwrap();
    file.write_all(&labels).unwrap();
}

fn main() {
    let xwma = PathBuf::from(common::env("MK_LIPGEN_XWMA").expect("MK_LIPGEN_XWMA"));
    let wanted: usize = common::env("MK_LIPGEN_TRAIN_N").and_then(|v| v.parse().ok()).unwrap_or(16_000);
    let threads: usize = common::env("MK_LIPGEN_THREADS").and_then(|v| v.parse().ok()).unwrap_or_else(|| (std::thread::available_parallelism().map_or(2, |n| n.get()) / 2).max(1));
    let out_path = common::env("MK_LIPGEN_DATASET").expect("MK_LIPGEN_DATASET");
    let cache = PathBuf::from(common::env("MK_LIPGEN_CACHE").unwrap_or_else(|| format!("{out_path}.cache")));
    std::fs::create_dir_all(&cache).unwrap();
    let (train, held) = common::split(common::corpus());
    eprintln!("corpus: {} training-side lines, {} held-out-side lines", train.len(), held.len());
    // Held side: DLC lines of held-out voice types, for model selection. eval_vanilla samples only Fallout4.esm, so they never overlap.
    let side = if common::env("MK_LIPGEN_SIDE").as_deref() == Some("held") {
        held.into_iter().filter(|l| l.plugin != "fallout4.esm").collect()
    } else {
        train
    };
    let (picked, wanted) = if wanted == 0 { (side, usize::MAX) } else { (common::spread(side, wanted * 11 / 10), wanted) };
    let cached = |line: &common::Line| cache.join(format!("{}_{}_{:06x}_{}.lgc", line.plugin, line.voice, line.key.0, line.key.1));
    let scratch = std::env::temp_dir().join(format!("lipgen_dataset_{}", std::process::id()));
    std::fs::create_dir_all(&scratch).unwrap();
    let relabel = common::env("MK_LIPGEN_RELABEL").is_some();
    let next = AtomicUsize::new(0);
    let usable = AtomicUsize::new(picked.iter().filter(|l| std::fs::metadata(cached(l)).is_ok_and(|m| m.len() > 0)).count());
    let decoded = AtomicUsize::new(0);
    eprintln!("{} picked lines, {} already cached", picked.len(), usable.load(Ordering::Relaxed));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                if !relabel && usable.load(Ordering::Relaxed) >= wanted {
                    break;
                }
                let Some(line) = picked.get(next.fetch_add(1, Ordering::Relaxed)) else { break };
                let path = cached(line);
                if relabel {
                    relabel_cached(line, &path);
                    if decoded.fetch_add(1, Ordering::Relaxed) % 5000 == 4999 {
                        eprintln!("{} relabelled", decoded.load(Ordering::Relaxed));
                    }
                    continue;
                }
                if path.exists() {
                    continue;
                }
                let row = encode(line, &xwma, &scratch);
                // Write then rename, so a killed run never leaves a truncated cache file behind.
                let partial = path.with_extension("part");
                std::fs::write(&partial, &row).unwrap();
                std::fs::rename(&partial, &path).unwrap();
                if !row.is_empty() {
                    usable.fetch_add(1, Ordering::Relaxed);
                }
                if decoded.fetch_add(1, Ordering::Relaxed) % 1000 == 999 {
                    eprintln!("{} decoded this run, {} usable", decoded.load(Ordering::Relaxed), usable.load(Ordering::Relaxed));
                }
            });
        }
    });
    let _ = std::fs::remove_dir_all(&scratch);
    let mut out = std::io::BufWriter::new(std::fs::File::create(&out_path).unwrap());
    out.write_all(&[0u8; 4]).unwrap();
    out.write_all(&(MEL_BANDS as u32).to_le_bytes()).unwrap();
    let (mut lines, mut frames, mut skipped) = (0usize, 0usize, 0usize);
    for line in &picked {
        if lines >= wanted {
            break;
        }
        let Ok(row) = std::fs::read(cached(line)) else { continue };
        if row.is_empty() {
            skipped += 1;
            continue;
        }
        frames += u32::from_le_bytes(row[..4].try_into().unwrap()) as usize;
        lines += 1;
        out.write_all(&row).unwrap();
    }
    let mut file = out.into_inner().unwrap();
    std::io::Seek::rewind(&mut file).unwrap();
    file.write_all(&(lines as u32).to_le_bytes()).unwrap();
    println!("wrote {lines} lines, {frames} frames ({skipped} skipped) to {out_path}");
}
