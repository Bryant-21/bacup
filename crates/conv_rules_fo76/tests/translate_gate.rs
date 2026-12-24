//! Gates against the FO76 dump; ignored by default because they read the baseline dumps.
//!
//! `TRANSLATE_BASELINE_DUMPS` (default `../translate-baseline-dumps`), `TRANSLATE_GATE_THREADS` (default
//! `1,16`), `TRANSLATE_EXTRACTED` (default `extracted`), `TRANSLATE_GATE_OUT` (report directory),
//! `TRANSLATE_SHOW` (enumeration indices to print instead of gating), `TRANSLATE_LANES` (default `a,b,c`),
//! `TRANSLATE_FO4_DATA` (target masters, default the Steam FO4 `Data`), `TRANSLATE_TAILS` (default
//! `main,tail`), `TRANSLATE_DROP_HOOKS` (hook names to leave out), `TRANSLATE_GATES` (default `pre,post`).
//!
//! `cargo test -p conv_rules_fo76 --release --test translate_gate -- --ignored --nocapture`

use std::path::{Path, PathBuf};

use conv_rules_fo76::translate::gate::{lanes_gate, Gate};
use conv_rules_fo76::translate::Lane;
use conv_translate::baseline::driver_gate::add_masters;
use conv_translate::baseline::gate::{capture_world, load_source_strings};
use conv_translate::baseline::load::Capture;

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

#[test]
#[ignore]
fn translate_hooks_match_the_baseline() {
    let root = PathBuf::from(env_or("TRANSLATE_BASELINE_DUMPS", concat!(env!("CARGO_MANIFEST_DIR"), "/../../../translate-baseline-dumps"))).join("fo76-fo4");
    let extracted = PathBuf::from(env_or("TRANSLATE_EXTRACTED", concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted")));
    let cap = Capture::open(&root.join("baseline")).unwrap();
    let strings = if cap.run.source_localized {
        load_source_strings(&cap.run.source_plugin, &extracted.join(&cap.run.source_game).join("Strings"), "en")
    } else {
        Default::default()
    };
    let mut world = capture_world(&cap, &root.join("source").join(&cap.run.source_plugin), strings).unwrap();
    add_masters(&cap, &mut world, Path::new(&env_or("TRANSLATE_FO4_DATA", "C:/Games/Fallout 4/Data"))).unwrap();
    let threads: Vec<usize> = env_or("TRANSLATE_GATE_THREADS", "1,16").split(',').map(|t| t.trim().parse().unwrap()).collect();
    let lanes: Vec<Lane> = env_or("TRANSLATE_LANES", "a,b,c")
        .split(',')
        .map(|l| match l.trim() {
            "a" => Lane::A,
            "b" => Lane::B,
            "c" => Lane::C,
            other => panic!("unknown lane {other}"),
        })
        .collect();
    let drop: Vec<String> = env_or("TRANSLATE_DROP_HOOKS", "").split(',').filter(|s| !s.is_empty()).map(str::to_string).collect();
    let gates: Vec<Gate> = env_or("TRANSLATE_GATES", "pre,post").split(',').map(|g| if g.trim() == "pre" { Gate::Pre } else { Gate::Post }).collect();
    let tag: String = lanes.iter().map(|l| format!("{l:?}").to_lowercase()).collect();
    for gate in gates {
        for tail in env_or("TRANSLATE_TAILS", "main,tail").split(',').map(|t| t.trim() == "tail") {
            let mut texts: Vec<String> = Vec::new();
            for &n in &threads {
                let started = std::time::Instant::now();
                let text = lanes_gate(&cap, &world, &lanes, &drop, gate, n, tail).unwrap().text();
                println!("({:.0} s)\n{text}", started.elapsed().as_secs_f64());
                if let Ok(dir) = std::env::var("TRANSLATE_GATE_OUT") {
                    std::fs::create_dir_all(&dir).unwrap();
                    std::fs::write(Path::new(&dir).join(format!("7{tag}{}-{gate:?}{}-w{n}.txt", if drop.is_empty() { "" } else { "-mut" }, if tail { "-tail" } else { "" })), &text).unwrap();
                }
                texts.push(text.lines().skip(1).collect::<Vec<_>>().join("\n"));
            }
            assert!(texts.windows(2).all(|w| w[0] == w[1]), "worker counts disagree for {gate:?} tail={tail}");
        }
    }
}
