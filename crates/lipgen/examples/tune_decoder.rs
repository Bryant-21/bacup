//! Decoder diagnostics and parameter sweeps on the held-out DLC lines (voice types outside Fallout4.esm, so disjoint
//! from `eval_vanilla`). Each line is aligned with the vanilla phoneme sequence (`eval_vanilla`'s `sequence` mode) and,
//! with `MK_LIPGEN_TUNE_TEXT`, with the G2P of its transcript, then scored against its vanilla LIP: mean phoneme-track
//! correlation and each token's onset error against the vanilla start of the same token.
//!
//! Env: see `common`; `MK_LIPGEN_N` (lines, default 600), `MK_LIPGEN_THREADS` (default 4), `MK_LIPGEN_TUNE_CACHE`
//! (decoded 16 kHz audio per line), `MK_LIPGEN_TUNE` (sweep: `;`-separated configs of `key=value,...` over acoustic,
//! prior, duration, pause, punct, rate, shift (ms), fit (per-phoneme offsets from the previous configs' onset bias);
//! empty = default).
//! Diagnostics: `MK_LIPGEN_TUNE_PHONEMES` (per-phoneme onset error), `MK_LIPGEN_TUNE_WORST` (lines with track r < 0.6),
//! `MK_LIPGEN_TUNE_OFFSETS` (per-line median onset shift as `OFF` TSV rows), `MK_LIPGEN_TUNE_ESM` (the Fallout4.esm
//! held-out lines instead: diagnosis only, they are the eval set), `MK_LIPGEN_TUNE_MISMATCH` (lines whose transcript
//! disagrees with their vanilla LIP, each with the closest transcript of its plugin).

mod common;

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use audio_native::lip::Lip;
use lipgen::align::Decoder;
use lipgen::coart::Timed;
use lipgen::g2p::Word;
use lipgen::phoneme::{COUNT, NAMES, Phoneme};

struct Sample {
    name: String,
    audio: Vec<f32>,
    lip: Lip,
    truth: Vec<Timed>,
    sequence: Vec<Word>,
    text: Vec<Word>,
    /// The transcript's G2P aligns to the vanilla phonemes (some DLC transcripts are another line).
    text_ok: bool,
    posteriors: Vec<lipgen::model::Frame>,
}

fn pearson(a: &[f32], b: &[f32]) -> Option<f32> {
    let n = a.len() as f32;
    let (ma, mb) = (a.iter().sum::<f32>() / n, b.iter().sum::<f32>() / n);
    let (mut cov, mut va, mut vb) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        cov += (x - ma) * (y - mb);
        va += (x - ma).powi(2);
        vb += (y - mb).powi(2);
    }
    (va > 1e-9 && vb > 1e-9).then(|| cov / (va * vb).sqrt())
}

fn track_r(ours: &Lip, vanilla: &Lip) -> f32 {
    let start = ours.first_frame.min(vanilla.first_frame);
    let end = (ours.first_frame + ours.frames as i32).max(vanilla.first_frame + vanilla.frames as i32);
    let rs: Vec<f32> = (0..COUNT)
        .filter_map(|c| {
            let v = common::column(vanilla, c, start, end);
            v.iter().any(|x| *x > 0.05).then(|| pearson(&common::column(ours, c, start, end), &v).unwrap_or(0.0))
        })
        .collect();
    rs.iter().sum::<f32>() / rs.len().max(1) as f32
}

fn sequence_words(truth: &[Timed]) -> Vec<Word> {
    let mut words: Vec<Word> = Vec::new();
    let mut pause = false;
    for t in truth {
        if matches!(t.phoneme, Phoneme::SIL | Phoneme::SHORTSIL) {
            pause = true;
        } else if pause || words.is_empty() {
            words.push(Word::new(vec![t.phoneme], pause && !words.is_empty()));
            pause = false;
        } else {
            words.last_mut().unwrap().phonemes.push(t.phoneme);
        }
    }
    words
}

fn speech(timeline: &[Timed]) -> Vec<&Timed> {
    timeline.iter().filter(|t| !matches!(t.phoneme, Phoneme::SIL | Phoneme::SHORTSIL)).collect()
}

/// `fit=1` starts from `fitted` (per-phoneme offsets refined by every earlier config's onset bias).
fn parse(config: &str, fitted: &[f32; COUNT]) -> Decoder {
    let mut d = Decoder::default();
    for kv in config.split(',').filter(|s| !s.trim().is_empty()) {
        let (k, v) = kv.split_once('=').expect("key=value");
        let v: f32 = v.trim().parse().unwrap();
        match k.trim() {
            "acoustic" => d.acoustic_weight = v,
            "prior" => d.prior_weight = v,
            "duration" => d.duration_weight = v,
            "pause" => d.pause_penalty = v,
            "punct" => d.punctuation_pause_penalty = v,
            "rate" => d.rate_adapt = v != 0.0,
            "variant" => d.variant_penalty = v,
            "onset" => d.onset_weight = v,
            "fit" => d.start_offsets = *fitted,
            "zero" => d.start_offsets = [0.0; COUNT],
            "shift" => d.start_offsets.iter_mut().for_each(|o| *o += v / 1000.0),
            other => panic!("unknown decoder key {other}"),
        }
    }
    d
}

fn main() {
    common::use_model_from_env();
    let xwma = PathBuf::from(common::env("MK_LIPGEN_XWMA").expect("MK_LIPGEN_XWMA"));
    let wanted: usize = common::env("MK_LIPGEN_N").and_then(|v| v.parse().ok()).unwrap_or(600);
    let threads: usize = common::env("MK_LIPGEN_THREADS").and_then(|v| v.parse().ok()).unwrap_or(4);
    let cache = PathBuf::from(common::env("MK_LIPGEN_TUNE_CACHE").expect("MK_LIPGEN_TUNE_CACHE"));
    std::fs::create_dir_all(&cache).unwrap();
    let with_text = common::env("MK_LIPGEN_TUNE_TEXT").is_some();
    let (_, held) = common::split(common::corpus());
    let eval_side = common::env("MK_LIPGEN_TUNE_ESM").is_some();
    let picked = common::spread(held.into_iter().filter(|l| (l.plugin == "fallout4.esm") == eval_side).collect(), wanted * 11 / 10);
    let lexicon = lipgen::g2p::Lexicon::default();
    let model = lipgen::align::model();
    let scratch = std::env::temp_dir().join(format!("lipgen_tune_{}", std::process::id()));
    std::fs::create_dir_all(&scratch).unwrap();
    let next = AtomicUsize::new(0);
    let samples: Mutex<Vec<Sample>> = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                if samples.lock().unwrap().len() >= wanted {
                    break;
                }
                let Some(line) = picked.get(next.fetch_add(1, Ordering::Relaxed)) else { break };
                let Ok(bytes) = std::fs::read(&line.path) else { continue };
                let Some(lip) = audio_native::lip::fuz_lip(&bytes).filter(|l| !l.is_empty()).and_then(|l| Lip::parse(l).ok()).filter(Lip::is_fo4_layout) else {
                    continue;
                };
                let path = cache.join(format!("{}_{}_{:06x}_{}.f32", line.plugin, line.voice, line.key.0, line.key.1));
                let audio: Vec<f32> = match std::fs::read(&path) {
                    Ok(raw) => raw.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect(),
                    Err(_) => {
                        let Ok(vanilla) = common::load_vanilla(line, &xwma, &scratch) else { continue };
                        std::fs::write(&path, vanilla.audio.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
                        vanilla.audio
                    }
                };
                let truth = common::fitted_timeline(&lip, audio.len() as f32 / lipgen::align::RATE as f32);
                let sequence = sequence_words(&truth);
                let posteriors = model.frames(&lipgen::model::log_mel(&audio, model.mel_bands));
                let text = lexicon.transcribe(&line.text);
                let flat = |w: &[Word]| -> Vec<Phoneme> { w.iter().flat_map(|w| lipgen::align::surface(&w.phonemes)).collect() };
                let g2p = flat(&text);
                let text_ok = common::edit_cost(&g2p, &flat(&sequence)) <= 0.45 * g2p.len().max(1) as f32;
                let name = format!("{}/{}/{:08x}_{} {:.2}s | {}", line.plugin, line.voice, line.key.0, line.key.1, audio.len() as f32 / 16000.0, line.text);
                samples.lock().unwrap().push(Sample { name, audio, lip, truth, sequence, text, text_ok, posteriors });
            });
        }
    });
    let _ = std::fs::remove_dir_all(&scratch);
    let samples = samples.into_inner().unwrap();
    eprintln!("{} held-out DLC lines", samples.len());
    if common::env("MK_LIPGEN_TUNE_CONFUSION").is_some() {
        let flat = |w: &[Word]| -> Vec<Phoneme> { w.iter().flat_map(|w| lipgen::align::surface(&w.phonemes)).collect() };
        let mut ops: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        let mut dropped: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        let mut total = 0usize;
        for s in samples.iter().filter(|s| s.text_ok) {
            let (a, b) = (flat(&s.text), flat(&s.sequence));
            let owner: Vec<String> = s
                .text
                .iter()
                .flat_map(|w| {
                    let spelled = lipgen::align::surface(&w.phonemes).iter().map(|p| NAMES[p.index()]).collect::<Vec<_>>().join(" ");
                    std::iter::repeat_n(spelled, lipgen::align::surface(&w.phonemes).len())
                })
                .collect();
            let (n, m) = (a.len(), b.len());
            let mut dp = vec![0.0f32; (n + 1) * (m + 1)];
            let at = |i: usize, j: usize| i * (m + 1) + j;
            for i in 0..=n {
                for j in 0..=m {
                    dp[at(i, j)] = match (i, j) {
                        (0, 0) => 0.0,
                        (0, _) => dp[at(0, j - 1)] + 0.8,
                        (_, 0) => dp[at(i - 1, 0)] + 0.8,
                        _ => (dp[at(i - 1, j - 1)] + common::phone_cost(a[i - 1], b[j - 1])).min(dp[at(i - 1, j)] + 0.8).min(dp[at(i, j - 1)] + 0.8),
                    };
                }
            }
            total += m;
            let (mut i, mut j) = (n, m);
            while i > 0 || j > 0 {
                let op = if i > 0 && j > 0 && dp[at(i, j)] == dp[at(i - 1, j - 1)] + common::phone_cost(a[i - 1], b[j - 1]) {
                    i -= 1;
                    j -= 1;
                    if a[i] != b[j] {
                        *dropped.entry(format!("{} -> {} in {}", NAMES[a[i].index()], NAMES[b[j].index()], owner[i])).or_default() += 1;
                    }
                    (a[i] != b[j]).then(|| format!("{} -> {}", NAMES[a[i].index()], NAMES[b[j].index()]))
                } else if i > 0 && dp[at(i, j)] == dp[at(i - 1, j)] + 0.8 {
                    i -= 1;
                    *dropped.entry(format!("{} in {}", NAMES[a[i].index()], owner[i])).or_default() += 1;
                    Some(format!("drop {}", NAMES[a[i].index()]))
                } else {
                    j -= 1;
                    Some(format!("insert {}", NAMES[b[j].index()]))
                };
                if let Some(op) = op {
                    *ops.entry(op).or_default() += 1;
                }
            }
        }
        let mut ops: Vec<_> = ops.into_iter().collect();
        ops.sort_by_key(|o| std::cmp::Reverse(o.1));
        println!("G2P edits per vanilla phoneme {:.4} ({total} phonemes)", ops.iter().map(|o| o.1).sum::<usize>() as f32 / total.max(1) as f32);
        for (op, n) in ops.iter().take(40) {
            println!("  {op:<16} {n}");
        }
        let mut dropped: Vec<_> = dropped.into_iter().collect();
        dropped.sort_by_key(|o| std::cmp::Reverse(o.1));
        for (op, n) in dropped.iter().take(40) {
            println!("  drop {op:<24} {n}");
        }
    }
    if common::env("MK_LIPGEN_TUNE_MISMATCH").is_some() {
        let spell = |w: &[Word]| w.iter().map(|w| w.phonemes.iter().map(|p| NAMES[p.index()]).collect::<Vec<_>>().join(" ")).collect::<Vec<_>>().join(" | ");
        let flat = |w: &[Word]| -> Vec<Phoneme> { w.iter().flat_map(|w| lipgen::align::surface(&w.phonemes)).collect() };
        let dir = PathBuf::from(common::env("MK_LIPGEN_TRANSCRIPTS_DIR").unwrap());
        let all: Vec<_> = common::PLUGINS
            .iter()
            .flat_map(|(plugin, tsv)| common::load_transcripts(&dir.join(tsv)).into_iter().map(move |(k, t)| (plugin.to_string(), k, t)))
            .map(|(p, k, t)| {
                let g = flat(&lexicon.transcribe(&t));
                (p, k, t, g)
            })
            .collect();
        for s in samples.iter().filter(|s| !s.text_ok) {
            let van = flat(&s.sequence);
            let best = all
                .iter()
                .filter(|a| s.name.starts_with(&a.0))
                .map(|a| (common::edit_cost(&a.3, &van) / van.len().max(a.3.len()).max(1) as f32, a))
                .min_by(|x, y| x.0.total_cmp(&y.0));
            println!("MISMATCH {}\n  van  {}\n  g2p  {}", s.name, spell(&s.sequence), spell(&s.text));
            if let Some((cost, a)) = best {
                println!("  best {cost:.2} {} {:06x}_{} | {}", a.0, a.1.0, a.1.1, a.2);
            }
        }
    }
    let generator = lipgen::Generator::default();
    let mut histogram = [0usize; COUNT];
    samples.iter().flat_map(|s| &s.truth).for_each(|t| histogram[t.phoneme.index()] += 1);
    eprintln!("vanilla tokens: {}", (0..COUNT).map(|c| format!("{} {}", NAMES[c], histogram[c])).collect::<Vec<_>>().join(", "));
    for s in &samples {
        let sp = speech(&s.truth);
        let seconds = s.audio.len() as f32 / 16000.0;
        if seconds < 0.8 || sp.len() <= 1 {
            eprintln!("SHORT {seconds:.3}s vanilla {:?} | {}", sp.iter().map(|t| NAMES[t.phoneme.index()]).collect::<Vec<_>>(), s.name);
        }
    }
    let ceiling: Vec<f32> = samples.iter().map(|s| track_r(&generator.from_timeline(&s.audio, &s.truth), &s.lip)).collect();
    eprintln!("fitted-timing ceiling track r {:.4}", ceiling.iter().sum::<f32>() / ceiling.len() as f32);
    let (mut hits, mut frames) = (0usize, 0usize);
    for s in &samples {
        for (f, p) in s.posteriors.iter().enumerate() {
            let time = f as f32 * 0.01 + 0.005;
            let label = s.truth.iter().find(|t| t.start <= time && time < t.end).map_or(Phoneme::SIL, |t| t.phoneme);
            let best = (0..COUNT).max_by(|&a, &b| p.log_posterior[a].total_cmp(&p.log_posterior[b])).unwrap();
            hits += usize::from(best == label.index());
            frames += 1;
        }
    }
    println!("frame acc {:.4} ({frames} frames)", hits as f32 / frames.max(1) as f32);
    let sweep = common::env("MK_LIPGEN_TUNE").unwrap_or_default();
    let mut fitted = [0.0f32; COUNT];
    for config in sweep.split(';') {
        let decoder = parse(config, &fitted);
        // Per line: (track r sequence, track r text, signed onset errors per phoneme for matched lines).
        let next = AtomicUsize::new(0);
        let late = AtomicUsize::new(0);
        let results: Mutex<Vec<(f32, f32, Vec<(usize, f32)>, usize)>> = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(s) = samples.get(index) else { break };
                    let ours = lipgen::align::align_with(&s.audio, &s.sequence, &s.posteriors, &decoder);
                    let r_seq = track_r(&generator.from_timeline(&s.audio, &ours), &s.lip);
                    let r_text = if with_text {
                        track_r(&generator.from_timeline(&s.audio, &lipgen::align::align_with(&s.audio, &s.text, &s.posteriors, &decoder)), &s.lip)
                    } else {
                        f32::NAN
                    };
                    let (a, b) = (speech(&ours), speech(&s.truth));
                    if common::env("MK_LIPGEN_TUNE_G2P").is_some() && r_seq - r_text > 0.25 {
                        let spell = |w: &[Word]| w.iter().map(|w| w.phonemes.iter().map(|p| NAMES[p.index()]).collect::<Vec<_>>().join(" ")).collect::<Vec<_>>().join(" | ");
                        eprintln!("G2P seq {r_seq:.3} text {r_text:.3} {}\n  van  {}\n  g2p  {}", s.name, spell(&s.sequence), spell(&s.text));
                    }
                    if let (Some(x), Some(y)) = (a.first(), b.first()) {
                        if (x.start - y.start).abs() > 0.2 {
                            late.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    // Token i of ours is vanilla token i when the counts agree (repeats merged alike).
                    let errors = if a.len() == b.len() {
                        a.iter().zip(&b).map(|(o, v)| (v.phoneme.index(), (o.start - v.start) * 1000.0)).collect()
                    } else {
                        Vec::new()
                    };
                    if common::env("MK_LIPGEN_TUNE_WORST").is_some() && r_seq < 0.6 {
                        let seq = |t: &[&Timed]| t.iter().map(|t| format!("{}@{:.2}", NAMES[t.phoneme.index()], t.start)).collect::<Vec<_>>().join(" ");
                        let loud = lipgen::align::loudness(&s.audio);
                        let extent = (loud.iter().position(|&l| l > 0.3).unwrap_or(0) as f32 / 100.0, loud.iter().rposition(|&l| l > 0.3).unwrap_or(0) as f32 / 100.0);
                        eprintln!("r {r_seq:.3} loud {:.2}-{:.2} {}
  van  {}
  ours {}", extent.0, extent.1, s.name, seq(&b), seq(&a));
                    }
                    if common::env("MK_LIPGEN_TUNE_OFFSETS").is_some() && !errors.is_empty() {
                        let mut e: Vec<f32> = errors.iter().map(|e| e.1).collect();
                        e.sort_by(f32::total_cmp);
                        let loud = lipgen::align::loudness(&s.audio);
                        println!(
                            "OFF	{:.1}	{}	{}	{}	{:.2}	{:.3}	{:.2}	{}",
                            e[e.len() / 2],
                            s.lip.kind,
                            s.lip.first_frame,
                            s.lip.frames,
                            s.audio.len() as f32 / 16000.0,
                            r_seq,
                            loud.iter().position(|&l| l > 0.3).unwrap_or(0) as f32 / 100.0,
                            s.name.split(' ').next().unwrap()
                        );
                    }
                    results.lock().unwrap().push((r_seq, r_text, errors, index));
                });
            }
        });
        let results = results.into_inner().unwrap();
        let n = results.len() as f32;
        println!("  first speech onset off by > 200 ms on {} lines", late.load(Ordering::Relaxed));
        let bucket = |lo: f32, hi: f32| {
            let r: Vec<f32> = results.iter().filter(|r| (lo..hi).contains(&(samples[r.3].audio.len() as f32 / 16000.0))).map(|r| r.0).collect();
            format!("{lo}-{hi}s {:.3} ({})", r.iter().sum::<f32>() / r.len().max(1) as f32, r.len())
        };
        println!("  seq track r by length: {} | {} | {} | {} | {}", bucket(0.0, 1.0), bucket(1.0, 2.0), bucket(2.0, 4.0), bucket(4.0, 8.0), bucket(8.0, 99.0));
        let ok: Vec<(f32, f32)> = results.iter().filter(|r| samples[r.3].text_ok).map(|r| (r.0, r.1)).collect();
        println!(
            "  transcript-consistent lines {}: track r seq {:.4} text {:.4}",
            ok.len(),
            ok.iter().map(|r| r.0).sum::<f32>() / ok.len().max(1) as f32,
            ok.iter().map(|r| r.1).sum::<f32>() / ok.len().max(1) as f32
        );
        let part = |matched: bool| {
            let r: Vec<f32> = results.iter().filter(|r| r.2.is_empty() != matched).map(|r| r.0).collect();
            format!("{:.4} ({})", r.iter().sum::<f32>() / r.len().max(1) as f32, r.len())
        };
        println!("  seq track r on token-matched lines {}, on unmatched {}", part(true), part(false));
        let errors: Vec<(usize, f32)> = results.iter().flat_map(|r| r.2.iter().copied()).collect();
        let mut abs: Vec<f32> = errors.iter().map(|e| e.1.abs()).collect();
        abs.sort_by(f32::total_cmp);
        let q = |p: f32| abs.get(((abs.len().max(1) - 1) as f32 * p) as usize).copied().unwrap_or(f32::NAN);
        let bias = errors.iter().map(|e| e.1).sum::<f32>() / errors.len().max(1) as f32;
        println!(
            "[{config}] track r seq {:.4} text {:.4} | onset |err| ms mean {:.1} p50 {:.1} p90 {:.1}, signed bias {bias:+.1}, within 100 ms {:.3} ({} tokens, {} lines matched)",
            results.iter().map(|r| r.0).sum::<f32>() / n,
            results.iter().map(|r| r.1).sum::<f32>() / n,
            abs.iter().sum::<f32>() / abs.len().max(1) as f32,
            q(0.5),
            q(0.9),
            abs.iter().filter(|&&e| e <= 100.0).count() as f32 / abs.len().max(1) as f32,
            abs.len(),
            results.iter().filter(|r| !r.2.is_empty()).count()
        );
        for c in 0..COUNT {
            let e: Vec<f32> = errors.iter().filter(|e| e.0 == c).map(|e| e.1).collect();
            if e.len() >= 30 {
                fitted[c] = decoder.start_offsets[c] - e.iter().sum::<f32>() / e.len() as f32 / 1000.0;
            }
        }
        println!("  fitted start offsets (ms): [{}]", fitted.iter().map(|v| format!("{:.0}", v * 1000.0)).collect::<Vec<_>>().join(", "));
        if common::env("MK_LIPGEN_TUNE_PHONEMES").is_some() {
            for c in 0..COUNT {
                let e: Vec<f32> = errors.iter().filter(|e| e.0 == c).map(|e| e.1).collect();
                if e.len() >= 30 {
                    let mean = e.iter().sum::<f32>() / e.len() as f32;
                    let mae = e.iter().map(|v| v.abs()).sum::<f32>() / e.len() as f32;
                    println!("  {:>9} n {:5}  signed {mean:+7.1}  |err| {mae:6.1}", NAMES[c], e.len());
                }
            }
        }
    }
}
