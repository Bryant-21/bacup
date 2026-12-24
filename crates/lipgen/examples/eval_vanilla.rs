//! Runs the generator on vanilla FO4 voice lines and compares against Bethesda's LIPs.
//!
//! Inputs (env):
//! - `MK_LIPGEN_VOICE_DIR`: an extracted `sound/voice/fallout4.esm` tree of `<infoid>_<n>.fuz`.
//! - `MK_LIPGEN_TRANSCRIPTS`: TSV `info_form_id<TAB>response_number<TAB>text` (AlternateLIPText when set, else the
//!   English response). Built with `modkit --format jsonl esp query Fallout4.esm --type INFO` piped through jq.
//! - `MK_LIPGEN_XWMA`: xWMAEncode.exe, used only here to decode the FUZ audio to WAV.
//! - `MK_LIPGEN_N` (default 1000), `MK_LIPGEN_THREADS` (default half the cores), `MK_LIPGEN_CMUDICT` (optional
//!   lexicon), `MK_LIPGEN_CSV` (optional per-line output), `MK_LIPGEN_SHIFTED` (a previous run's CSV: reuse its
//!   shifted column), `MK_LIPGEN_MODEL`.
//!
//! Lines come only from held-out voice types (`common::held_out_voice`). Results are also split into in-sync lines and
//! lines whose vanilla LIP runs >= 60 ms off its own audio (`lip_shift_ms`).

mod common;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use audio_native::lip::{Lip, fuz_lip};
use lipgen::Generator;

const TRACKS: usize = 43;
const GROUPS: [&[usize]; 9] = [
    &[5, 4, 8, 9, 6, 7, 15, 14, 2, 3],   // open vowels AA AE AH AO AW AY AX ER EH EY
    &[0, 1, 30],                          // IY IH Y
    &[13, 12, 11, 10, 29],                // UW UH OW OY W
    &[24, 32, 36],                        // M B P
    &[20, 22],                            // F V
    &[21, 23, 16, 18, 37, 33, 25, 27, 42], // TH DH S Z T D N L FLAP
    &[17, 19, 39, 34, 28],                // SH ZH CH JH R
    &[38, 35, 26, 31],                    // K G NG HH
    &[40, 41],                            // SIL SHORTSIL
];

struct Row {
    name: String,
    seconds: f32,
    frame_diff: i32,
    first_diff: i32,
    track_r: f32,
    group_r: f32,
    grid_r: f32,
    rmse: f32,
    onset_hits: usize,
    onset_total: usize,
    onset_errors: Vec<f32>,
    blinks: (usize, usize),
    shifted: bool,
    brow_mean: (f32, f32),
    head_rms: (f32, f32),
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

fn column(lip: &Lip, c: usize, start: i32, end: i32) -> Vec<f32> {
    let ch = lip.channels();
    (start..end)
        .map(|f| {
            let k = f - lip.first_frame;
            if k >= 0 && (k as u32) < lip.frames { lip.weights[k as usize * ch + c] } else { 0.0 }
        })
        .collect()
}

fn peaks(values: &[f32], threshold: f32) -> Vec<usize> {
    (0..values.len())
        .filter(|&i| values[i] >= threshold && (i == 0 || values[i] > values[i - 1]) && (i + 1 == values.len() || values[i] >= values[i + 1]))
        .collect()
}

fn compare(name: String, seconds: f32, ours: &Lip, vanilla: &Lip) -> Row {
    let start = ours.first_frame.min(vanilla.first_frame);
    let end = (ours.first_frame + ours.frames as i32).max(vanilla.first_frame + vanilla.frames as i32);
    let ours_cols: Vec<Vec<f32>> = (0..TRACKS).map(|c| column(ours, c, start, end)).collect();
    let van_cols: Vec<Vec<f32>> = (0..TRACKS).map(|c| column(vanilla, c, start, end)).collect();
    let mut rs = Vec::new();
    let (mut sq, mut count) = (0.0, 0usize);
    let (mut onset_hits, mut onset_total, mut onset_errors) = (0, 0, Vec::new());
    for c in 0..TRACKS {
        for (a, b) in ours_cols[c].iter().zip(&van_cols[c]) {
            sq += (a - b).powi(2);
            count += 1;
        }
        if van_cols[c].iter().any(|v| *v > 0.05) {
            rs.push(pearson(&ours_cols[c], &van_cols[c]).unwrap_or(0.0));
        }
        let ours_peaks = peaks(&ours_cols[c], 0.3);
        for p in peaks(&van_cols[c], 0.3) {
            onset_total += 1;
            if let Some(err) = ours_peaks.iter().map(|&q| (q as f32 - p as f32).abs() / 30.0).reduce(f32::min) {
                onset_errors.push(err * 1000.0);
                if err <= 0.1 {
                    onset_hits += 1;
                }
            }
        }
    }
    let group = |cols: &[Vec<f32>], g: &[usize]| -> Vec<f32> { (0..cols[0].len()).map(|f| g.iter().map(|&c| cols[c][f]).sum()).collect() };
    let group_rs: Vec<f32> = GROUPS.iter().filter_map(|g| pearson(&group(&ours_cols, g), &group(&van_cols, g))).collect();
    let flat = |cols: &[Vec<f32>]| cols.concat();
    let modifier = |lip: &Lip| {
        let blink = column(lip, 43, lip.first_frame, lip.first_frame + lip.frames as i32);
        let brow = column(lip, 43 + 6, lip.first_frame, lip.first_frame + lip.frames as i32);
        let head = column(lip, 43 + 14, lip.first_frame, lip.first_frame + lip.frames as i32);
        let n = blink.len().max(1) as f32;
        (peaks(&blink, 0.5).len(), brow.iter().sum::<f32>() / n, (head.iter().map(|v| v * v).sum::<f32>() / n).sqrt())
    };
    let (mo, mv) = (modifier(ours), modifier(vanilla));
    let mean = |v: &[f32]| if v.is_empty() { 0.0 } else { v.iter().sum::<f32>() / v.len() as f32 };
    Row {
        name,
        seconds,
        frame_diff: ours.frames as i32 - vanilla.frames as i32,
        first_diff: ours.first_frame - vanilla.first_frame,
        track_r: mean(&rs),
        group_r: mean(&group_rs),
        grid_r: pearson(&flat(&ours_cols), &flat(&van_cols)).unwrap_or(0.0),
        rmse: (sq / count.max(1) as f32).sqrt(),
        onset_hits,
        onset_total,
        onset_errors,
        blinks: (mo.0, mv.0),
        shifted: false,
        brow_mean: (mo.1, mv.1),
        head_rms: (mo.2, mv.2),
    }
}

/// Isolates a stage. `timing`: vanilla phoneme starts go through our coarticulation, so a mismatch is the curve
/// stage. `sequence`: only the vanilla order is kept and our aligner times it, so the gap to `timing` is the aligner.
/// Phoneme starts read back from a vanilla LIP (a bump's middle key sits at start - anticipation).
fn vanilla_starts(vanilla: &Lip) -> Vec<(f32, lipgen::phoneme::Phoneme)> {
    use lipgen::phoneme::Phoneme;
    let mut starts: Vec<(f32, Phoneme)> = (0..TRACKS)
        .flat_map(|c| {
            let col = column(vanilla, c, vanilla.first_frame, vanilla.first_frame + vanilla.frames as i32);
            let phoneme = Phoneme::from_index(c);
            peaks(&col, 0.02).into_iter().map(move |p| (((p as i32 + vanilla.first_frame) as f32) / 30.0 + phoneme.anticipation(), phoneme))
        })
        .collect();
    starts.sort_by(|a, b| a.0.total_cmp(&b.0));
    starts
}

fn sequence_words(starts: &[(f32, lipgen::phoneme::Phoneme)]) -> Vec<lipgen::g2p::Word> {
    use lipgen::phoneme::Phoneme;
    let mut words: Vec<lipgen::g2p::Word> = Vec::new();
    let mut pause = false;
    for &(_, phoneme) in starts {
        if matches!(phoneme, Phoneme::SIL | Phoneme::SHORTSIL) {
            pause = true;
        } else if pause || words.is_empty() {
            words.push(lipgen::g2p::Word::new(vec![phoneme], pause && !words.is_empty()));
            pause = false;
        } else {
            words.last_mut().unwrap().phonemes.push(phoneme);
        }
    }
    words
}

/// How far the vanilla LIP runs ahead of its audio, in ms: the median gap between each vanilla start and the
/// nearest start of the same phoneme in an alignment of the vanilla sequence to the audio.
fn lip_shift_ms(vanilla: &Lip, audio: &[f32]) -> f32 {
    use lipgen::phoneme::Phoneme;
    let starts = vanilla_starts(vanilla);
    let ours = lipgen::align::align(audio, &sequence_words(&starts));
    let mut diffs: Vec<f32> = starts
        .iter()
        .filter(|s| !matches!(s.1, Phoneme::SIL | Phoneme::SHORTSIL))
        .filter_map(|&(start, p)| ours.iter().filter(|o| o.phoneme == p).map(|o| o.start - start).min_by(|a, b| a.abs().total_cmp(&b.abs())))
        .collect();
    if diffs.is_empty() {
        return 0.0;
    }
    diffs.sort_by(f32::total_cmp);
    diffs[diffs.len() / 2] * 1000.0
}

fn baseline(generator: &Generator, vanilla: &Lip, samples: &[f32], rate: u32, sequence_only: bool) -> Lip {
    use lipgen::coart::Timed;
    let audio = audio_native::dsp::resample(samples, rate, lipgen::align::RATE);
    let duration = audio.len() as f32 / lipgen::align::RATE as f32;
    let starts = vanilla_starts(vanilla);
    if sequence_only {
        return generator.from_timeline(&audio, &lipgen::align::align(&audio, &sequence_words(&starts)));
    }
    let mut timeline: Vec<Timed> = Vec::new();
    for (i, &(start, phoneme)) in starts.iter().enumerate() {
        let end = starts.get(i + 1).map_or(duration, |n| n.0);
        timeline.push(Timed { phoneme, start: start.max(0.0), end: end.max(start) });
    }
    generator.from_timeline(&audio, &timeline)
}

fn decode_xwma(xwma_tool: &Path, audio: &[u8], scratch: &Path) -> Result<(Vec<f32>, u32), String> {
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

fn quantiles(mut values: Vec<f32>) -> String {
    if values.is_empty() {
        return "n/a".into();
    }
    values.sort_by(f32::total_cmp);
    let q = |p: f32| values[((values.len() - 1) as f32 * p).round() as usize];
    let mean = values.iter().sum::<f32>() / values.len() as f32;
    format!("mean {mean:7.3}  p10 {:7.3}  p25 {:7.3}  p50 {:7.3}  p75 {:7.3}  p90 {:7.3}", q(0.1), q(0.25), q(0.5), q(0.75), q(0.9))
}

fn main() {
    let env = |k: &str| std::env::var(k).ok();
    common::use_model_from_env();
    // A previous run's CSV fixes the in-sync/shifted split, which otherwise follows the aligner.
    let shifted_from: Option<HashMap<String, bool>> = env("MK_LIPGEN_SHIFTED").map(|path| {
        std::fs::read_to_string(path).unwrap().lines().skip(1).filter_map(|l| l.split_once(',').map(|(name, rest)| (name.to_string(), rest.ends_with(",1")))).collect()
    });
    let voice_dir = PathBuf::from(env("MK_LIPGEN_VOICE_DIR").expect("MK_LIPGEN_VOICE_DIR"));
    let xwma = PathBuf::from(env("MK_LIPGEN_XWMA").expect("MK_LIPGEN_XWMA"));
    let wanted: usize = env("MK_LIPGEN_N").and_then(|v| v.parse().ok()).unwrap_or(1000);
    let threads: usize = env("MK_LIPGEN_THREADS")
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| (std::thread::available_parallelism().map_or(2, |n| n.get()) / 2).max(1));
    let transcripts: HashMap<(u32, u32), String> = std::fs::read_to_string(env("MK_LIPGEN_TRANSCRIPTS").expect("MK_LIPGEN_TRANSCRIPTS"))
        .unwrap()
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let id = u32::from_str_radix(parts.next()?, 16).ok()?;
            let n: u32 = parts.next()?.parse().ok()?;
            let text = parts.next()?.trim();
            (!text.is_empty()).then(|| ((id & 0x00FF_FFFF, n), text.to_string()))
        })
        .collect();
    let mut generator = Generator::default();
    if let Some(path) = env("MK_LIPGEN_CMUDICT") {
        generator.lexicon.load_cmudict(&std::fs::read_to_string(path).unwrap());
    }
    let key_of = |path: &Path| -> Option<(u32, u32)> {
        let stem = path.file_stem()?.to_str()?;
        let (id, n) = stem.split_once('_')?;
        Some((u32::from_str_radix(id, 16).ok()? & 0x00FF_FFFF, n.parse().ok()?))
    };
    let mut candidates: Vec<PathBuf> = walkdir::WalkDir::new(&voice_dir)
        .into_iter()
        .filter_map(Result::ok)
        .map(|e| e.into_path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("fuz")) && key_of(p).is_some_and(|k| transcripts.contains_key(&k)))
        .filter(|p| p.parent().and_then(|d| d.file_name()).is_some_and(|v| common::held_out_voice(&v.to_string_lossy().to_lowercase())))
        .collect();
    candidates.sort();
    // Every k-th line over-samples so kind-8/9/TOM3 and audio-only skips still leave `wanted` lines.
    let stride = (candidates.len() / (wanted * 3 / 2).max(1)).max(1);
    let picked: Vec<PathBuf> = candidates.into_iter().step_by(stride).collect();
    eprintln!("{} candidate lines, {threads} threads", picked.len());
    let scratch = std::env::temp_dir().join(format!("lipgen_eval_{}", std::process::id()));
    std::fs::create_dir_all(&scratch).unwrap();
    let next = AtomicUsize::new(0);
    let rows = Mutex::new(Vec::new());
    let skipped = Mutex::new(HashMap::<String, usize>::new());
    let done = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                if done.load(Ordering::Relaxed) >= wanted {
                    break;
                }
                let Some(path) = picked.get(next.fetch_add(1, Ordering::Relaxed)) else { break };
                let skip = |why: &str| *skipped.lock().unwrap().entry(why.to_string()).or_default() += 1;
                let bytes = std::fs::read(path).unwrap();
                let Some(lip_bytes) = fuz_lip(&bytes).filter(|l| !l.is_empty()) else { skip("no lip"); continue };
                let Ok(vanilla) = Lip::parse(lip_bytes) else { skip("not kind 1/13 packed"); continue };
                if !vanilla.is_fo4_layout() {
                    skip("not 43-target");
                    continue;
                }
                let audio = &bytes[12 + lip_bytes.len()..];
                let Ok((samples, rate)) = decode_xwma(&xwma, audio, &scratch) else { skip("audio decode"); continue };
                let text = &transcripts[&key_of(path).unwrap()];
                let ours = if let Some(mode) = env("MK_LIPGEN_BASELINE") {
                    baseline(&generator, &vanilla, &samples, rate, mode == "sequence")
                } else {
                    generator.generate(&samples, rate, text)
                };
                let name = path.strip_prefix(&voice_dir).unwrap_or(path).display().to_string();
                if env("MK_LIPGEN_SEQ").is_some() {
                    let seq = |lip: &Lip| -> String {
                        let mut events: Vec<(i32, usize)> = (0..TRACKS)
                            .flat_map(|c| {
                                let col = column(lip, c, lip.first_frame, lip.first_frame + lip.frames as i32);
                                peaks(&col, 0.4).into_iter().map(move |p| (p as i32 + lip.first_frame, c))
                            })
                            .collect();
                        events.sort();
                        events.iter().map(|(f, c)| format!("{}@{f}", lipgen::phoneme::NAMES[*c])).collect::<Vec<_>>().join(" ")
                    };
                    eprintln!("{name} | {text}\n  van  {}\n  ours {}", seq(&vanilla), seq(&ours));
                }
                if env("MK_LIPGEN_DEBUG").is_some() {
                    let ch = vanilla.channels();
                    let last_active: Vec<usize> = (0..ch).filter(|&c| vanilla.frames > 0 && vanilla.weights[(vanilla.frames as usize - 1) * ch + c].abs() > 1e-4).collect();
                    let first_active: Vec<usize> = (0..ch).filter(|&c| vanilla.frames > 0 && vanilla.weights[c].abs() > 1e-4).collect();
                    eprintln!(
                        "{name} {:.3}s vanilla {}+{} ours {}+{} first {first_active:?} last {last_active:?} | {text}",
                        samples.len() as f32 / rate as f32, vanilla.first_frame, vanilla.frames, ours.first_frame, ours.frames
                    );
                }
                let mut row = compare(name, samples.len() as f32 / rate as f32, &ours, &vanilla);
                row.shifted = match shifted_from.as_ref().and_then(|m| m.get(&row.name)) {
                    Some(&shifted) => shifted,
                    None => lip_shift_ms(&vanilla, &audio_native::dsp::resample(&samples, rate, lipgen::align::RATE)).abs() >= 60.0,
                };
                rows.lock().unwrap().push(row);
                let n = done.fetch_add(1, Ordering::Relaxed) + 1;
                if n.is_multiple_of(100) {
                    eprintln!("{n} lines");
                }
            });
        }
    });
    let _ = std::fs::remove_dir_all(&scratch);
    let rows = rows.into_inner().unwrap();
    println!("lines evaluated: {}  skipped: {:?}", rows.len(), skipped.into_inner().unwrap());
    let col = |f: &dyn Fn(&Row) -> f32| quantiles(rows.iter().map(f).collect());
    println!("audio seconds                 {}", col(&|r| r.seconds));
    println!("phoneme-track correlation     {}", col(&|r| r.track_r));
    println!("mouth-group correlation       {}", col(&|r| r.group_r));
    println!("whole-grid correlation        {}", col(&|r| r.grid_r));
    println!("phoneme-track RMSE            {}", col(&|r| r.rmse));
    println!("frame count diff (ours-van)   {}", col(&|r| r.frame_diff as f32));
    let exact = rows.iter().filter(|r| r.frame_diff == 0).count();
    let within2 = rows.iter().filter(|r| r.frame_diff.abs() <= 2).count();
    let first_match = rows.iter().filter(|r| r.first_diff == 0).count();
    println!("frame count exact {exact}/{n}, within 2 frames {within2}/{n}, first frame equal {first_match}/{n}", n = rows.len());
    let errors: Vec<f32> = rows.iter().flat_map(|r| r.onset_errors.iter().copied()).collect();
    let (hits, total) = rows.iter().fold((0, 0), |(h, t), r| (h + r.onset_hits, t + r.onset_total));
    println!("onset error ms (same track)   {}", quantiles(errors));
    println!("onset hit rate <=100 ms       {:.3} ({hits}/{total})", hits as f32 / total.max(1) as f32);
    let per_sec = |f: &dyn Fn(&Row) -> usize| rows.iter().map(f).sum::<usize>() as f32 / rows.iter().map(|r| r.seconds).sum::<f32>();
    println!("blinks per second             ours {:.3}  vanilla {:.3}", per_sec(&|r| r.blinks.0), per_sec(&|r| r.blinks.1));
    println!("brow mean                     ours {}\n                              van  {}", col(&|r| r.brow_mean.0), col(&|r| r.brow_mean.1));
    println!("head pitch rms (rad)          ours {}\n                              van  {}", col(&|r| r.head_rms.0), col(&|r| r.head_rms.1));
    for (label, shifted) in [("in-sync", false), ("shifted", true)] {
        let group: Vec<&Row> = rows.iter().filter(|r| r.shifted == shifted).collect();
        let track: Vec<f32> = group.iter().map(|r| r.track_r).collect();
        let (hits, total) = group.iter().fold((0, 0), |(h, t), r| (h + r.onset_hits, t + r.onset_total));
        println!("{label:<8} lines {:4}  track r {}  onsets <=100 ms {:.3}", group.len(), quantiles(track), hits as f32 / total.max(1) as f32);
    }
    if let Some(csv) = env("MK_LIPGEN_CSV") {
        let mut out = String::from("line,seconds,frame_diff,first_diff,track_r,group_r,grid_r,rmse,onset_hits,onset_total,shifted\n");
        for r in &rows {
            out += &format!("{},{:.3},{},{},{:.4},{:.4},{:.4},{:.4},{},{},{}\n", r.name, r.seconds, r.frame_diff, r.first_diff, r.track_r, r.group_r, r.grid_r, r.rmse, r.onset_hits, r.onset_total, u8::from(r.shifted));
        }
        std::fs::write(csv, out).unwrap();
    }
}
