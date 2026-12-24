//! Chain gate against the Skyrim dump (not in the default run: it reads the baseline dumps).
//!
//! `TRANSLATE_BASELINE_DUMPS` (default `../translate-baseline-dumps`), `TRANSLATE_GATE_THREADS` (default
//! `1,16`), `TRANSLATE_EXTRACTED` (default `extracted`), `TRANSLATE_GATE_OUT` (report directory),
//! `TRANSLATE_FO4_DATA` (target masters, default the Steam FO4 `Data`), `TRANSLATE_DROP_HOOKS` (Skyrim slot steps to
//! leave out: `admit`, `pre_translate`, `bind_actor_values`, `post_translate` for the mutation check;
//! `widen-vtyp,widen-imad` for the baseline's coverage, where the widenings are otherwise labelled `delta:`).
//!
//! `cargo test -p conv_rules_skyrim --release --test translate_gate -- --ignored --nocapture`

use std::path::{Path, PathBuf};

use conv_rules_skyrim::translate::gate::{chain_gate, full_hooks};
use conv_translate::baseline::driver_gate::add_masters;
use conv_translate::baseline::gate::{capture_world, load_source_strings, recover_source_strings};
use conv_translate::baseline::load::Capture;

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

#[test]
#[ignore]
fn skyrim_chain_matches_the_baseline() {
    let root = PathBuf::from(env_or("TRANSLATE_BASELINE_DUMPS", concat!(env!("CARGO_MANIFEST_DIR"), "/../../../translate-baseline-dumps"))).join("skyrimse-fo4");
    let extracted = PathBuf::from(env_or("TRANSLATE_EXTRACTED", concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted")));
    let cap = Capture::open(&root.join("baseline")).unwrap();
    let strings = if cap.run.source_localized {
        load_source_strings(&cap.run.source_plugin, &extracted.join(&cap.run.source_game).join("Strings"), "en")
    } else {
        Default::default()
    };
    let mut world = capture_world(&cap, &root.join("source").join(&cap.run.source_plugin), strings).unwrap();
    // The merged Skyrim source was translated with the merge stage's string tables, which the capture
    // did not keep: recover them from the dump's own text sites (as the kernel gates do).
    if cap.run.source_localized && root.join("source/merge_report.json").is_file() {
        world.source_strings = recover_source_strings(&cap, &world).unwrap().0;
    }
    add_masters(&cap, &mut world, Path::new(&env_or("TRANSLATE_FO4_DATA", "C:/Games/Fallout 4/Data"))).unwrap();
    let drop: Vec<String> = env_or("TRANSLATE_DROP_HOOKS", "").split(',').filter(|s| !s.is_empty()).map(str::to_string).collect();
    let hooks = full_hooks(&world, &drop).unwrap();
    let mut texts = Vec::new();
    for n in env_or("TRANSLATE_GATE_THREADS", "1,16").split(',').map(|t| t.trim().parse::<usize>().unwrap()) {
        let started = std::time::Instant::now();
        let text = chain_gate(&cap, &mut world, &hooks, &drop, n).unwrap().text();
        println!("({:.0} s)\n{text}", started.elapsed().as_secs_f64());
        if let Ok(dir) = std::env::var("TRANSLATE_GATE_OUT") {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(Path::new(&dir).join(format!("9-chain{}-w{n}.txt", if drop.is_empty() { "" } else { "-mut" })), &text).unwrap();
        }
        texts.push(text.lines().skip(1).collect::<Vec<_>>().join("\n"));
    }
    assert!(texts.windows(2).all(|w| w[0] == w[1]), "worker counts disagree");
}

#[test]
#[ignore]
fn skyrim_seeding_matches_the_baseline() {
    let root = PathBuf::from(env_or("TRANSLATE_BASELINE_DUMPS", concat!(env!("CARGO_MANIFEST_DIR"), "/../../../translate-baseline-dumps"))).join("skyrimse-fo4");
    let cap = Capture::open(&root.join("baseline")).unwrap();
    let mut world = capture_world(&cap, &root.join("source").join(&cap.run.source_plugin), Default::default()).unwrap();
    add_masters(&cap, &mut world, Path::new(&env_or("TRANSLATE_FO4_DATA", "C:/Games/Fallout 4/Data"))).unwrap();
    let report = conv_rules_skyrim::translate::gate::seed_gate(&cap, &world, &root.join("taps/0002-after-phase_translate_v2/Skyrim.esm")).unwrap();
    println!("{}", report.text());
    assert_eq!(report.rows, report.equal);
}
