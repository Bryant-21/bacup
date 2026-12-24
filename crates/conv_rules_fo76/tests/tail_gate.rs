//! Gate: the quest-child tail through the driver with the FO76 hooks, against the FO76 dump's tail rows and
//! side state. Ignored by default because it reads the baseline dumps.
//!
//! `TRANSLATE_BASELINE_DUMPS` (default `../translate-baseline-dumps`), `TRANSLATE_GATE_THREADS` (default
//! `1,16`), `TRANSLATE_EXTRACTED` (default `extracted`), `TRANSLATE_FO4_DATA` (target masters, default the
//! Steam FO4 `Data`), `TRANSLATE_GATE_OUT` (report directory), `TRANSLATE_EXPLAIN=<tail i>,...`.
//!
//! `cargo test -p conv_rules_fo76 --release --test tail_gate -- --ignored --nocapture`

use std::path::{Path, PathBuf};

use conv_translate::maps::{map_step, target::target_step, PairMap};
use conv_translate::baseline::driver_gate::{add_masters, side};
use conv_translate::baseline::gate::{capture_world, load_source_strings};
use conv_translate::baseline::load::Capture;
use conv_translate::baseline::tail_gate::tail_gate;

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

#[test]
#[ignore]
fn tail_matches_the_baseline() {
    let root = PathBuf::from(env_or("TRANSLATE_BASELINE_DUMPS", concat!(env!("CARGO_MANIFEST_DIR"), "/../../../translate-baseline-dumps"))).join("fo76-fo4");
    let extracted = PathBuf::from(env_or("TRANSLATE_EXTRACTED", concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted")));
    let cap = Capture::open(&root.join("baseline")).unwrap();
    let strings = load_source_strings(&cap.run.source_plugin, &extracted.join(&cap.run.source_game).join("Strings"), "en");
    let side = side(&cap).unwrap();
    let threads: Vec<usize> = env_or("TRANSLATE_GATE_THREADS", "1,16").split(',').map(|t| t.trim().parse().unwrap()).collect();
    let mut texts: Vec<String> = Vec::new();
    for n in threads {
        let mut world = capture_world(&cap, &root.join("source").join(&cap.run.source_plugin), strings.clone()).unwrap();
        add_masters(&cap, &mut world, Path::new(&env_or("TRANSLATE_FO4_DATA", "C:/Games/Fallout 4/Data"))).unwrap();
        let mut hooks = conv_rules_fo76::translate::hooks(&world);
        hooks.map = Some(map_step(PairMap::for_pair("fo76", "fo4").unwrap()));
        hooks.target = vec![target_step()];
        let started = std::time::Instant::now();
        let text = tail_gate(&cap, &mut world, &side, &hooks, n).unwrap().text();
        println!("({:.0} s)\n{text}", started.elapsed().as_secs_f64());
        if let Ok(dir) = std::env::var("TRANSLATE_GATE_OUT") {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(Path::new(&dir).join(format!("tail-fo76-fo4-w{n}.txt")), &text).unwrap();
        }
        texts.push(text.lines().skip(1).collect::<Vec<_>>().join("\n"));
    }
    assert!(texts.windows(2).all(|w| w[0] == w[1]), "worker counts disagree");
}
