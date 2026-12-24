//! Builds `data/vanilla_words.dict`: per word, the pronunciation the vanilla LIPs use.
//!
//! Each training-side line's G2P phonemes (surface form, word-tagged) are edit-distance aligned to the phonemes read
//! back from its vanilla LIP; each vanilla phoneme goes to the word of the G2P phoneme it aligned to (insertions to
//! the preceding one). Badly aligned lines are dropped. A word's most frequent pronunciation is kept when it has
//! enough votes and a clear majority, and written only when it differs from the G2P. The same vote per neighbour
//! context (`g2p::context_key`) is written as `word@LR` where it changes the pronunciation.
//!
//! Env: see `common`; `MK_LIPGEN_LEXICON_OUT` (default crates/lipgen/data/vanilla_words.dict).

mod common;

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use audio_native::lip::Lip;
use lipgen::phoneme::{NAMES, Phoneme};

const MIN_VOTES: usize = 2;
const MIN_SHARE: f32 = 0.4;
const VARIANT_VOTES: usize = 3;
const VARIANT_SHARE: f32 = 0.15;
const MAX_VARIANTS: usize = 3;
const MAX_LINE_COST: f32 = 0.45;

/// Vanilla phonemes per G2P word, or None when the line aligns too badly.
fn assign(g2p: &[(usize, Phoneme)], words: usize, vanilla: &[Phoneme]) -> Option<Vec<Vec<Phoneme>>> {
    const GAP: f32 = 0.8;
    let (n, m) = (g2p.len(), vanilla.len());
    let mut dp = vec![0.0f32; (n + 1) * (m + 1)];
    let at = |i: usize, j: usize| i * (m + 1) + j;
    for i in 0..=n {
        for j in 0..=m {
            dp[at(i, j)] = match (i, j) {
                (0, 0) => 0.0,
                (0, _) => dp[at(0, j - 1)] + GAP,
                (_, 0) => dp[at(i - 1, 0)] + GAP,
                _ => (dp[at(i - 1, j - 1)] + common::phone_cost(g2p[i - 1].1, vanilla[j - 1])).min(dp[at(i - 1, j)] + GAP).min(dp[at(i, j - 1)] + GAP),
            };
        }
    }
    if dp[at(n, m)] > MAX_LINE_COST * n.max(1) as f32 {
        return None;
    }
    // Backtrace; `owner[j]` = word of vanilla phoneme j (None for an insertion, resolved after).
    let mut owner: Vec<Option<usize>> = vec![None; m];
    let (mut i, mut j) = (n, m);
    while i > 0 || j > 0 {
        if i > 0 && j > 0 && dp[at(i, j)] == dp[at(i - 1, j - 1)] + common::phone_cost(g2p[i - 1].1, vanilla[j - 1]) {
            owner[j - 1] = Some(g2p[i - 1].0);
            i -= 1;
            j -= 1;
        } else if i > 0 && dp[at(i, j)] == dp[at(i - 1, j)] + GAP {
            i -= 1;
        } else {
            j -= 1;
        }
    }
    let mut out = vec![Vec::new(); words];
    let mut last = owner.iter().flatten().next().copied().unwrap_or(0);
    for (j, &o) in owner.iter().enumerate() {
        last = o.unwrap_or(last);
        out[last].push(vanilla[j]);
    }
    Some(out)
}

fn main() {
    let out_path = common::env("MK_LIPGEN_LEXICON_OUT").unwrap_or_else(|| concat!(env!("CARGO_MANIFEST_DIR"), "/data/vanilla_words.dict").to_string());
    let (train, _) = common::split(common::corpus());
    eprintln!("{} training-side lines", train.len());
    // The plain G2P (CMUdict + FO4 words + rules), without an earlier vanilla lexicon.
    // MK_LIPGEN_LEXICON_REPORT scores the shipped lexicon instead and lists where the vanilla LIPs disagree.
    let report = common::env("MK_LIPGEN_LEXICON_REPORT").is_some();
    let lexicon = if report { lipgen::g2p::Lexicon::default() } else { lipgen::g2p::Lexicon::without_vanilla_words() };
    let votes: Mutex<HashMap<String, HashMap<Vec<Phoneme>, usize>>> = Mutex::new(HashMap::new());
    let (next, used) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let (starred, starred_spoken) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let singles: Mutex<HashMap<(Phoneme, u32), usize>> = Mutex::new(HashMap::new());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let mut local: HashMap<String, HashMap<Vec<Phoneme>, usize>> = HashMap::new();
                while let Some(line) = train.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let Ok(bytes) = std::fs::read(&line.path) else { continue };
                    let Some(lip) = audio_native::lip::fuz_lip(&bytes).filter(|l| !l.is_empty()).and_then(|l| Lip::parse(l).ok()).filter(Lip::is_fo4_layout) else {
                        continue;
                    };
                    let end = (lip.first_frame + lip.frames as i32) as f32 / 30.0;
                    let vanilla: Vec<Phoneme> =
                        common::vanilla_timeline(&lip, end).iter().map(|t| t.phoneme).filter(|p| !matches!(p, Phoneme::SIL | Phoneme::SHORTSIL)).collect();
                    if report {
                        let flat = |t: &str| -> Vec<Phoneme> { lexicon.transcribe(t).iter().flat_map(|w| lipgen::align::surface(&w.phonemes)).collect() };
                        if line.text.contains('*') {
                            starred.fetch_add(1, Ordering::Relaxed);
                            if common::edit_cost(&flat(&line.text.replace('*', " ")), &vanilla) < common::edit_cost(&flat(&line.text), &vanilla) {
                                starred_spoken.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        if vanilla.len() == 1 {
                            *singles.lock().unwrap().entry((vanilla[0], lip.frames)).or_default() += 1;
                        }
                    }
                    let (mut names, mut pause_before, mut pause) = (Vec::new(), Vec::new(), true);
                    for token in lipgen::g2p::normalize(&line.text) {
                        if token == lipgen::g2p::PAUSE {
                            pause = true;
                        } else {
                            names.push(token);
                            pause_before.push(pause);
                            pause = false;
                        }
                    }
                    let prons: Vec<Vec<Phoneme>> = names.iter().map(|n| lipgen::align::surface(&lexicon.word(n))).collect();
                    let g2p: Vec<(usize, Phoneme)> = prons.iter().enumerate().flat_map(|(w, p)| p.iter().map(move |&x| (w, x))).collect();
                    let Some(per_word) = assign(&g2p, names.len(), &vanilla) else { continue };
                    used.fetch_add(1, Ordering::Relaxed);
                    for (w, phones) in per_word.into_iter().enumerate() {
                        if phones.is_empty() {
                            continue;
                        }
                        let prev = (w > 0 && !pause_before[w]).then(|| &prons[w - 1][..]);
                        let next = (w + 1 < names.len() && !pause_before[w + 1]).then(|| &prons[w + 1][..]);
                        let key = lipgen::g2p::context_key(&names[w], prev, next);
                        *local.entry(key).or_default().entry(phones.clone()).or_default() += 1;
                        *local.entry(names[w].clone()).or_default().entry(phones).or_default() += 1;
                    }
                }
                let mut votes = votes.lock().unwrap();
                for (word, prons) in local {
                    let entry = votes.entry(word).or_default();
                    for (pron, n) in prons {
                        *entry.entry(pron).or_default() += n;
                    }
                }
            });
        }
    });
    let votes = votes.into_inner().unwrap();
    if report {
        let name = |p: &[Phoneme]| p.iter().map(|p| NAMES[p.index()]).collect::<Vec<_>>().join(" ");
        let mut rows: Vec<(usize, usize, &String)> = votes
            .iter()
            .filter(|(w, _)| !w.contains('@'))
            .map(|(w, prons)| (prons.values().sum::<usize>(), prons.get(&lipgen::align::surface(&lexicon.word(w))).copied().unwrap_or(0), w))
            .collect();
        let (total, agree) = rows.iter().fold((0, 0), |(t, a), r| (t + r.0, a + r.1));
        println!("starred lines {}, aligning better with the directions spoken {}", starred.load(Ordering::Relaxed), starred_spoken.load(Ordering::Relaxed));
        let mut singles: Vec<_> = singles.into_inner().unwrap().into_iter().collect();
        singles.sort_by_key(|s| std::cmp::Reverse(s.1));
        println!("single-phoneme vanilla LIPs (phoneme, frames): {:?}", &singles[..singles.len().min(12)]);
        println!("word tokens {total}, agreeing with the lexicon {agree} ({:.3})", agree as f32 / total as f32);
        let rare: usize = rows.iter().filter(|r| r.0 < 2).map(|r| r.0 - r.1).sum();
        println!("disagreeing tokens on words seen once: {rare}");
        rows.sort_by_key(|r| std::cmp::Reverse(r.0 - r.1));
        for &(n, a, w) in rows.iter().take(40) {
            let mut prons: Vec<_> = votes[w].iter().collect();
            prons.sort_by_key(|p| std::cmp::Reverse(*p.1));
            let top: Vec<String> = prons.iter().take(3).map(|(p, c)| format!("{} x{c}", name(p))).collect();
            println!("{w:>12} {}/{n} disagree; ours {} | {}", n - a, name(&lipgen::align::surface(&lexicon.word(w))), top.join(" | "));
        }
        return;
    }
    let majority = |prons: &HashMap<Vec<Phoneme>, usize>| -> Option<Vec<Phoneme>> {
        let total: usize = prons.values().sum();
        let (best, &n) = prons.iter().max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))?;
        (n >= MIN_VOTES && n as f32 >= MIN_SHARE * total as f32).then(|| best.clone())
    };
    let mut lines: Vec<String> = Vec::new();
    let (mut kept, mut same, mut contexts, mut variants) = (0, 0, 0, 0);
    let mut chosen: HashMap<&str, Vec<Phoneme>> = HashMap::new();
    let spell = |p: &[Phoneme]| p.iter().map(|p| NAMES[p.index()]).collect::<Vec<_>>().join(" ");
    for (word, prons) in votes.iter().filter(|(w, _)| !w.contains('@')) {
        let g2p = lipgen::align::surface(&lexicon.word(word));
        let primary = majority(prons).unwrap_or_else(|| g2p.clone());
        let total: usize = prons.values().sum();
        let mut minority: Vec<(&Vec<Phoneme>, usize)> =
            prons.iter().filter(|(p, n)| **p != primary && **n >= VARIANT_VOTES && **n as f32 >= VARIANT_SHARE * total as f32).map(|(p, n)| (p, *n)).collect();
        minority.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        for (k, (pron, _)) in minority.iter().take(MAX_VARIANTS).enumerate() {
            variants += 1;
            lines.push(format!("{word}({}) {}", k + 2, spell(pron)));
        }
        let Some(best) = majority(prons) else {
            chosen.insert(word, g2p);
            continue;
        };
        kept += 1;
        if best == g2p {
            same += 1;
        } else {
            lines.push(format!("{word} {}", spell(&best)));
        }
        chosen.insert(word, best);
    }
    for (key, prons) in votes.iter().filter(|(w, _)| w.contains('@')) {
        let word = key.split('@').next().unwrap();
        if let Some(best) = majority(prons).filter(|b| chosen.get(word) != Some(b)) {
            contexts += 1;
            lines.push(format!("{key} {}", spell(&best)));
        }
    }
    lines.sort();
    let header = ";;; Pronunciations read back from the vanilla FO4 LIPs (training-side voice types only),\n;;; where they differ from CMUdict + fo4_words + letter-to-sound. Built by examples/build_lexicon.rs.\n";
    std::fs::write(&out_path, format!("{header}{}\n", lines.join("\n"))).unwrap();
    println!(
        "{} lines aligned, {} words seen, {kept} kept ({same} already matched the G2P), {contexts} context entries, {variants} variants, {} written to {out_path}",
        used.into_inner(),
        votes.len(),
        lines.len()
    );
}
